//! Linked Vulkan multi-stage program compilation, caching metadata, and
//! tessellation vertex-to-compute lowering for `vulkan-metal`.
//!
//! Wraps `crate::vulkan_shader::program::{geometry, tessellation, ray}` plus a
//! Naga-IR vertex-to-compute wrapper (`TessVertex`) so `VulkanRecipe::{Geometry,
//! Tessellation, RayTracing}` share `ShaderCache`, `precompiled.tsv`, and
//! `ios-bundle` offline cross-compilation alongside ordinary single stages.

use super::{
    decline, invalid, parse_specialization, Build, MAX_GENERAL_BUFFERS, MAX_SAMPLERS,
    MAX_SPIRV_BYTES, MAX_TEXTURES, PUSH_CONSTANT_BUFFER, SIZES_BUFFER, SPIRV_MAGIC_LE,
};
use crate::{
    hash::{hash128, KeyHasher},
    native::NativeBindings,
    spirv_metal::{
        prepare, BindingOptions, BindingPlan, BoundsCheckPolicy, MetalLimits, MetalSlot,
        MetalToolchain, ResourceAccess, ShaderOptions, ShaderSource, SpirvHeader,
    },
    vulkan_shader::{
        program::{self, ExecutionModel, Stage},
        Failure,
    },
    wire::{Reader, Writer},
    CompiledShader, Error, ShaderProducer, ShaderReflection, ShaderStage,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const TESS_VS_PARAMS_SLOT: u8 = 26;
pub const TESS_VS_IN_SLOT: u8 = 27;
pub const TESS_VS_OUT_SLOT: u8 = 28;
pub const TESS_EVAL_PARAMS_SLOT: usize = 1;
/// Reserved Metal buffer slot for lazily-compiled pipeline-statistics
/// instrumentation (`FRAGMENT_SHADER_INVOCATIONS`, mesh `CLIPPING_INVOCATIONS`
/// and `CLIPPING_PRIMITIVES`).
pub const STATS_BUFFER: u8 = 28;
/// Sentinel `TessVsInputField::location` denoting `BuiltIn::VertexIndex`.
pub const TESS_VS_VERTEX_INDEX_LOC: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum VulkanProgramKind {
    Geometry = 1,
    Tessellation = 2,
    RayTracing = 3,
    TessVertex = 4,
    TessEvalCompute = 5,
    FragmentStats = 6,
    GeometryStats = 7,
    MeshStats = 8,
}

impl VulkanProgramKind {
    pub fn from_u8(v: u8) -> Result<Self, Error> {
        match v {
            1 => Ok(Self::Geometry),
            2 => Ok(Self::Tessellation),
            3 => Ok(Self::RayTracing),
            4 => Ok(Self::TessVertex),
            5 => Ok(Self::TessEvalCompute),
            6 => Ok(Self::FragmentStats),
            7 => Ok(Self::GeometryStats),
            8 => Ok(Self::MeshStats),
            _ => Err(invalid(format!("unknown Vulkan program kind {v}"))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Geometry => "geometry",
            Self::Tessellation => "tessellation",
            Self::RayTracing => "ray_tracing",
            Self::TessVertex => "tess_vertex",
            Self::TessEvalCompute => "tess_eval_compute",
            Self::FragmentStats => "fragment_stats",
            Self::GeometryStats => "geometry_stats",
            Self::MeshStats => "mesh_stats",
        }
    }

    pub fn artifact_stage(self) -> ShaderStage {
        match self {
            Self::Geometry
            | Self::GeometryStats
            | Self::RayTracing
            | Self::TessVertex
            | Self::TessEvalCompute => ShaderStage::Compute,
            Self::Tessellation => ShaderStage::Vertex,
            Self::FragmentStats => ShaderStage::Fragment,
            Self::MeshStats => ShaderStage::Mesh,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramMetadata {
    pub build: Option<Build>,
    pub kind: VulkanProgramKind,
    pub request_hash: u128,
    pub functions_json: String,
    pub interface_json: String,
}

impl ProgramMetadata {
    pub(crate) fn encode(&self, w: &mut Writer) {
        w.bool(self.build.is_some());
        if let Some(b) = &self.build {
            w.str(&b.namespace)
                .str(&b.compiler)
                .u128(b.tools_hash)
                .str(&b.target)
                .u128(b.library_hash);
        }
        w.u8(self.kind as u8)
            .u128(self.request_hash)
            .str(&self.functions_json)
            .str(&self.interface_json);
    }

    pub(crate) fn decode(r: &mut Reader) -> Result<Self, Error> {
        let build = if r.bool()? {
            Some(Build {
                namespace: r.string()?,
                compiler: r.string()?,
                tools_hash: r.u128()?,
                target: r.string()?,
                library_hash: r.u128()?,
            })
        } else {
            None
        };
        let kind = VulkanProgramKind::from_u8(r.u8()?)?;
        let request_hash = r.u128()?;
        let functions_json = r.string()?;
        let interface_json = r.string()?;
        Ok(Self {
            build,
            kind,
            request_hash,
            functions_json,
            interface_json,
        })
    }
}

pub fn program_key(namespace: &str, kind: VulkanProgramKind, request_hash: u128) -> u128 {
    KeyHasher::new("port-factory/vulkan-program/v1")
        .bytes(namespace.as_bytes())
        .u32(u32::from(kind as u8))
        .u128(request_hash)
        .finish()
}

pub fn validate_program_artifact(shader: &CompiledShader) -> Result<&ProgramMetadata, Error> {
    let Some(NativeBindings::VulkanProgram(meta)) = &shader.native_bindings else {
        return Err(invalid("missing Vulkan program metadata"));
    };
    if shader.producer != ShaderProducer::Naga
        || shader.stage != meta.kind.artifact_stage()
        || shader.stage != shader.reflection.stage
        || shader.function_name.is_empty()
        || shader.function_name != shader.reflection.function_name
    {
        return Err(invalid("incompatible Vulkan program artifact"));
    }
    let b = meta
        .build
        .as_ref()
        .ok_or_else(|| invalid("missing Vulkan program build identity"))?;
    let policy = crate::CompilerPolicy::from_namespace(&b.namespace)
        .ok_or_else(|| invalid("unknown Vulkan program namespace"))?;
    if (policy == crate::CompilerPolicy::Native
        && b.namespace != crate::native::recorded_native_namespace(&b.compiler, b.tools_hash))
        || shader.key != program_key(&b.namespace, meta.kind, meta.request_hash)
        || hash128(&shader.metallib) != b.library_hash
    {
        return Err(invalid(
            "inconsistent Vulkan program library, build identity or request key",
        ));
    }
    crate::native::parse_target(&b.target)?.check_deployment(&shader.metallib)?;
    Ok(meta)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TessVsInputField {
    pub location: u32,
    pub word_offset: u32,
    pub lanes: u32,
    /// `0` = f32, `1` = i32, `2` = u32.
    pub scalar: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TessVsResource {
    pub set: u32,
    pub binding: u32,
    /// `1` = Buffer, `2` = Texture, `3` = Sampler, `4` = CombinedImageSampler.
    pub kind: u8,
    pub slot: u8,
    pub sampler_slot: Option<u8>,
    pub writable: bool,
    pub min_bytes: u32,
    pub size_index: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TessVertexInterface {
    pub inputs: Vec<TessVsInputField>,
    pub in_words: u32,
    pub out_slots: u32,
    pub resources: Vec<TessVsResource>,
    pub push_constant_size: Option<u32>,
    pub sizes_words: u32,
    pub max_buffer_slot: Option<u8>,
    #[serde(default)]
    pub has_clip_distance: bool,
    #[serde(default)]
    pub clip_distance_count: u8,
    #[serde(default)]
    pub cull_distance_count: u8,
    #[serde(default)]
    pub clip_slot_base: u32,
    #[serde(default)]
    pub cull_slot_base: u32,
}

/// How to draw the object and mesh functions of a `TessEvalCompute` program that was
/// compiled with its vertex stage. Control and evaluation resources keep the slots in
/// their stage layouts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TessMeshInterface {
    /// Vertex inputs, and resources at their final object stage slots.
    pub vertex: TessVertexInterface,
    pub object_function: String,
    pub mesh_function: String,
    pub object_threads: u32,
    pub mesh_threads: u32,
    pub max_mesh_groups: u32,
    pub payload_bytes: u32,
}

/// The mesh pipeline of a `TessEvalCompute` program, when it has one.
pub fn tess_mesh_interface(meta: &ProgramMetadata) -> Result<Option<TessMeshInterface>, Error> {
    let value: serde_json::Value = serde_json::from_str(&meta.interface_json)
        .map_err(|e| invalid(format!("program interface: {e}")))?;
    match value.get("mesh") {
        None => Ok(None),
        Some(m) => serde_json::from_value(m.clone())
            .map(Some)
            .map_err(|e| invalid(format!("tessellation mesh interface: {e}"))),
    }
}

/// Turn the generated vertex kernel into a function that an object function calls with
/// thread memory inputs and threadgroup memory outputs.
fn embed_vertex(
    msl: &str,
    name: &str,
    input_words: u32,
) -> Result<program::tessellation::VertexStage, Error> {
    use program::tessellation::{VertexArgument as A, VertexStage};
    let bad = || decline("unexpected vertex kernel signature");
    let (qualifier, open, close, _) = find_entry_signature(msl, "kernel ", name)?;
    let start = msl[..qualifier].rfind('\n').map_or(0, |i| i + 1);
    let mut arguments = Vec::new();
    let mut plain = Vec::new();
    for line in msl[open + 1..close].split("\n, ") {
        let (decl, attribute) = line.trim().split_once(" [[").ok_or_else(bad)?;
        let (ty, arg) = decl.rsplit_once(' ').ok_or_else(bad)?;
        let attribute = attribute.strip_suffix("]]").ok_or_else(bad)?;
        let array = || {
            let ty = ty.strip_prefix("device ").ok_or_else(bad)?;
            Ok::<_, Error>(ty.trim_end_matches('&').trim_end_matches(" const").to_owned())
        };
        let (argument, decl) = match arg {
            "gid" => (A::Index, decl.to_owned()),
            "pf_tvs_params" => (
                A::Parameters,
                decl.replacen("constant PfTessVsParams&", "thread PfTessVsParams const&", 1),
            ),
            "pf_tvs_in" => (A::Input(array()?), decl.replacen("device ", "thread ", 1)),
            "pf_tvs_out" => (A::Output(array()?), decl.replacen("device ", "threadgroup ", 1)),
            _ => {
                let (space, slot) = attribute
                    .strip_suffix(')')
                    .and_then(|a| a.split_once('('))
                    .ok_or_else(bad)?;
                let space = ["buffer", "texture", "sampler"]
                    .into_iter()
                    .find(|s| *s == space)
                    .ok_or_else(bad)?;
                // Types declared by the kernel's own source move into its namespace.
                let ty = ty
                    .split(' ')
                    .map(|word| {
                        let base = word.trim_end_matches('&');
                        if msl.contains(&format!("struct {base} {{"))
                            || msl.contains(&format!(" {base}["))
                        {
                            format!("pfVertex::{word}")
                        } else {
                            word.to_owned()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                (
                    A::Resource {
                        ty,
                        name: arg.to_owned(),
                        space,
                        slot: slot.parse().map_err(|_| bad())?,
                    },
                    decl.to_owned(),
                )
            }
        };
        arguments.push(argument);
        plain.push(decl);
    }
    let source: String = [
        &msl[..start],
        &format!("inline void {name}(\n    {}\n)", plain.join(",\n    ")),
        &msl[close + 1..],
    ]
    .concat()
    .lines()
    .filter(|l| !l.starts_with("#include") && !l.starts_with("// language"))
    .flat_map(|l| [l, "\n"])
    .collect();
    Ok(VertexStage {
        source,
        name: name.to_owned(),
        arguments,
        input_words,
    })
}

fn translate_tess_mesh(
    vertex: &ProgramStageInput<'_>,
    pair: &[Stage<'_>],
    tools: &MetalToolchain,
) -> Result<(program::Translation, TessMeshInterface, Vec<u8>), Error> {
    let (msl, mut iface, name) = compile_tess_vertex_msl(vertex)?;
    let stage = embed_vertex(&msl, &name, iface.in_words)?;
    let (t, s) = program::tessellation::translate_pipeline(pair, &stage, u32::from(SIZES_BUFFER))
        .map_err(map_failure)?;
    let shift = |slot: u8, space: usize| {
        u8::try_from(u32::from(slot) + s.vertex_base[space]).map_err(|_| decline("object slot"))
    };
    for r in &mut iface.resources {
        match r.kind {
            1 => r.slot = shift(r.slot, 0)?,
            3 => r.slot = shift(r.slot, 2)?,
            _ => {
                r.slot = shift(r.slot, 1)?;
                r.sampler_slot = r.sampler_slot.map(|n| shift(n, 2)).transpose()?;
            }
        }
    }
    iface.max_buffer_slot = iface.max_buffer_slot.map(|n| shift(n, 0)).transpose()?;
    // Metal's compiler has the last word on what an object or mesh function may use.
    let library = tools.compile(&t.msl)?;
    let interface = TessMeshInterface {
        vertex: iface,
        object_function: s.object.name,
        mesh_function: s.mesh.name,
        object_threads: s.object_threads,
        mesh_threads: s.meshlets.threads,
        max_mesh_groups: s.meshlets.per_patch,
        payload_bytes: s.payload_bytes,
    };
    Ok((t, interface, library))
}

fn read_words(bytes: &[u8]) -> Result<Vec<u32>, Error> {
    if bytes.len() < 20 || bytes.len() > MAX_SPIRV_BYTES || !bytes.len().is_multiple_of(4) {
        return Err(invalid("invalid SPIR-V byte length"));
    }
    let header = SpirvHeader::parse(bytes).ok_or_else(|| invalid("malformed SPIR-V header"))?;
    if header.big_endian {
        return Err(decline("big-endian SPIR-V is unsupported"));
    }
    let words: Vec<u32> = bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    if words.first() != Some(&SPIRV_MAGIC_LE) {
        return Err(invalid("missing SPIR-V magic"));
    }
    Ok(words)
}

fn map_failure(e: Failure) -> Error {
    match e {
        Failure::Invalid(s) => invalid(s),
        Failure::Unsupported(s) | Failure::Compiler(s) => decline(s),
    }
}

#[derive(Clone, Copy)]
pub struct ProgramStageInput<'a> {
    pub spirv: &'a [u8],
    pub model: u32,
    pub entry: &'a str,
    pub specialization: &'a [(u32, u32)],
}

pub(crate) fn compile_program_in_namespace(
    namespace: &str,
    kind: VulkanProgramKind,
    request_hash: u128,
    stages: &[ProgramStageInput<'_>],
    ray_groups: Option<&program::ray::Groups>,
    ray_max_depth: Option<u32>,
    tools: &MetalToolchain,
) -> Result<CompiledShader, Error> {
    if crate::cache::source_compilation_disabled() {
        return Err(decline(
            "source compilation disabled during strict playback",
        ));
    }
    let target = tools
        .target()
        .ok_or_else(|| invalid("an explicit Metal deployment target is required"))?;
    let platform = match target.platform {
        crate::spirv_metal::ApplePlatform::MacOS => "macos",
        crate::spirv_metal::ApplePlatform::Ios => "ios",
        crate::spirv_metal::ApplePlatform::IosSimulator => "ios-simulator",
    };

    let mut precompiled = None;
    let (msl, functions_json, interface_json, entry_name, info) = match kind {
        VulkanProgramKind::TessVertex => {
            let s = stages
                .first()
                .ok_or_else(|| invalid("tessellation vertex requires 1 stage"))?;
            let (msl, iface, fn_name) = compile_tess_vertex_msl(s)?;
            let fns = vec![program::Function {
                name: fn_name.clone(),
                kind: program::FunctionKind::Kernel,
            }];
            (
                msl,
                serde_json::to_string(&fns).map_err(|e| invalid(e.to_string()))?,
                serde_json::to_string(&iface).map_err(|e| invalid(e.to_string()))?,
                fn_name,
                crate::StageInfo::Compute {
                    threadgroup_size: [64, 1, 1],
                },
            )
        }
        VulkanProgramKind::FragmentStats => {
            let s = stages
                .first()
                .ok_or_else(|| invalid("fragment stats requires 1 stage"))?;
            let opts = super::StageOptions::from_parts(
                s.entry.to_owned(),
                s.specialization.to_vec(),
                true,
                false,
                false,
            )?;
            let tr = super::translate(s.spirv, ShaderStage::Fragment, &opts, tools.msl_options())?;
            if tr.metadata.max_buffer_slot.is_some_and(|m| m >= STATS_BUFFER) {
                return Err(decline(
                    "fragment shader uses slot 28; cannot attach fragment-invocation counter",
                ));
            }
            let fn_name = tr.shader.output.reflection.function_name.clone();
            let allow_early = !tr.metadata.resources.iter().any(|r| r.writable);
            let msl = inject_frag_stats_msl(tr.shader.msl_source(), &fn_name, allow_early)?;
            let fns = vec![program::Function {
                name: fn_name.clone(),
                kind: program::FunctionKind::Fragment,
            }];
            (
                msl,
                serde_json::to_string(&fns).map_err(|e| invalid(e.to_string()))?,
                "{}".to_owned(),
                fn_name,
                tr.shader.output.reflection.info,
            )
        }
        VulkanProgramKind::MeshStats => {
            let s = stages
                .first()
                .ok_or_else(|| invalid("mesh stats requires 1 stage"))?;
            let words = read_words(s.spirv)?;
            let translated = program::mesh::translate_vulkan_stage(
                Stage {
                    words: &words,
                    model: Some(ExecutionModel::MeshEXT),
                    entry: s.entry,
                    specialization: s.specialization,
                },
                PUSH_CONSTANT_BUFFER,
                SIZES_BUFFER,
                1024,
            )
            .map_err(map_failure)?;
            for r in &translated.plan.resources {
                if let MetalSlot::Buffer(idx) = r.slot {
                    if idx >= STATS_BUFFER {
                        return Err(decline(
                            "mesh shader uses slot 28; cannot attach mesh pipeline-stats counter",
                        ));
                    }
                }
            }
            let arity = match translated.topology.unwrap_or(program::mesh::Topology::Triangles) {
                program::mesh::Topology::Points => 1,
                program::mesh::Topology::Lines => 2,
                program::mesh::Topology::Triangles => 3,
            };
            let msl = inject_mesh_stats_msl(
                &translated.msl,
                &translated.function_name,
                arity,
                translated.max_vertices,
            )?;
            let fns = vec![program::Function {
                name: translated.function_name.clone(),
                kind: program::FunctionKind::Mesh,
            }];
            let info = crate::StageInfo::Mesh {
                max_vertex_output_count: translated.max_vertices,
                max_primitive_output_count: translated.max_primitives,
                primitive_topology: arity - 1,
                max_payload_size_in_bytes: translated.payload_bytes,
                threadgroup_size: translated.threads,
            };
            (
                msl,
                serde_json::to_string(&fns).map_err(|e| invalid(e.to_string()))?,
                "{}".to_owned(),
                translated.function_name,
                info,
            )
        }
        VulkanProgramKind::Geometry
        | VulkanProgramKind::GeometryStats
        | VulkanProgramKind::Tessellation
        | VulkanProgramKind::TessEvalCompute
        | VulkanProgramKind::RayTracing => {
            let decoded: Vec<Vec<u32>> = stages
                .iter()
                .map(|s| read_words(s.spirv))
                .collect::<Result<_, _>>()?;
            let mut pstages = Vec::with_capacity(stages.len());
            for (s, words) in stages.iter().zip(&decoded) {
                let model = ExecutionModel::from_u32(s.model)
                    .ok_or_else(|| decline(format!("unknown SPIR-V execution model {}", s.model)))?;
                pstages.push(Stage {
                    words,
                    model: Some(model),
                    entry: s.entry,
                    specialization: s.specialization,
                });
            }
            let mut tess_mesh: Option<TessMeshInterface> = None;
            let mut translated = match kind {
                VulkanProgramKind::Geometry => {
                    // Metal's compiler decides whether the declared output fits a mesh.
                    match program::geometry::translate(&pstages) {
                        Ok(t) if t.functions.iter().any(|f| f.kind == program::FunctionKind::Mesh) => {
                            match tools.compile(&t.msl) {
                                Ok(lib) => {
                                    precompiled = Some(lib);
                                    Ok(t)
                                }
                                Err(e) => {
                                    log::info!(target: "shaders", "geometry program without a mesh stage: {e}");
                                    program::geometry::translate_compute(&pstages)
                                }
                            }
                        }
                        other => other,
                    }
                }
                VulkanProgramKind::GeometryStats => {
                    program::geometry::translate_compute(&pstages)
                }
                VulkanProgramKind::Tessellation => program::tessellation::translate(&pstages),
                VulkanProgramKind::TessEvalCompute => {
                    // An optional leading vertex stage adds the mesh pipeline.
                    let first = usize::from(pstages[0].model == Some(ExecutionModel::Vertex));
                    let mesh = (first == 1)
                        .then(|| translate_tess_mesh(&stages[0], &pstages[1..], tools))
                        .and_then(|r| {
                            r.map_err(|e| {
                                log::info!(target: "shaders", "tessellation without a mesh pipeline: {e}");
                            })
                            .ok()
                        });
                    match mesh {
                        Some((t, interface, lib)) => {
                            tess_mesh = Some(interface);
                            precompiled = Some(lib);
                            Ok(t)
                        }
                        None => program::tessellation::translate_evaluation_compute(&pstages[first..]),
                    }
                }
                VulkanProgramKind::RayTracing => {
                    let g = ray_groups.ok_or_else(|| invalid("missing ray tracing groups"))?;
                    match ray_max_depth {
                        Some(d) => program::ray::translate_groups_with_depth(&pstages, g, d),
                        None => program::ray::translate_groups(&pstages, g),
                    }
                }
                VulkanProgramKind::TessVertex
                | VulkanProgramKind::FragmentStats
                | VulkanProgramKind::MeshStats => unreachable!(),
            }
            .map_err(map_failure)?;
            if kind == VulkanProgramKind::GeometryStats {
                let iface = program::geometry::Interface::read(
                    &translated.interface,
                    &translated.functions,
                )
                .map_err(map_failure)?;
                if iface.bindings.iter().any(|b| b.slot >= u32::from(STATS_BUFFER)) {
                    return Err(decline(
                        "geometry program uses slot 28; cannot attach fragment-invocation counter",
                    ));
                }
                let allow_early = !iface.bindings.iter().any(|b| {
                    b.resource.is_writable()
                        && b.views
                            .iter()
                            .any(|v| v.stage == program::geometry::Source::Fragment)
                }) && !iface.textures.iter().any(|t| {
                    t.access.is_writable()
                        && t.stages.contains(&program::geometry::Source::Fragment)
                });
                if let Some(fs_fn) = translated
                    .functions
                    .iter()
                    .find(|f| f.kind == program::FunctionKind::Fragment)
                {
                    translated.msl =
                        inject_frag_stats_msl(&translated.msl, &fs_fn.name, allow_early)?;
                }
            }
            let first_fn = translated
                .functions
                .first()
                .ok_or_else(|| invalid("linked Vulkan program has no entry functions"))?
                .name
                .clone();
            let info = match kind {
                VulkanProgramKind::Geometry
                | VulkanProgramKind::GeometryStats
                | VulkanProgramKind::RayTracing
                | VulkanProgramKind::TessEvalCompute => crate::StageInfo::Compute {
                    threadgroup_size: if kind == VulkanProgramKind::TessEvalCompute {
                        [64, 1, 1]
                    } else {
                        [1, 1, 1]
                    },
                },
                VulkanProgramKind::Tessellation => crate::StageInfo::Vertex {
                    instance_id_index: -1,
                    vertex_id_index: -1,
                    vertex_output_size_in_bytes: 0,
                    needs_draw_params: false,
                    inputs: Vec::new(),
                },
                VulkanProgramKind::TessVertex
                | VulkanProgramKind::FragmentStats
                | VulkanProgramKind::MeshStats => unreachable!(),
            };
            let mut interface = translated.interface;
            if let Some(mesh) = tess_mesh {
                interface = serde_json::json!({ "evaluation": interface, "mesh": mesh });
            }
            (
                translated.msl,
                serde_json::to_string(&translated.functions).map_err(|e| invalid(e.to_string()))?,
                serde_json::to_string(&interface).map_err(|e| invalid(e.to_string()))?,
                first_fn,
                info,
            )
        }
    };

    let metallib = match precompiled {
        Some(lib) => lib,
        None => tools.compile(&msl)?,
    };
    let key = program_key(namespace, kind, request_hash);
    let stage = kind.artifact_stage();
    let meta = ProgramMetadata {
        build: Some(Build {
            namespace: namespace.into(),
            compiler: env!("PORT_SHADER_BUILD").into(),
            tools_hash: tools.fingerprint(),
            target: format!("{platform}-{}.{}", target.min_os.0, target.min_os.1),
            library_hash: hash128(&metallib),
        }),
        kind,
        request_hash,
        functions_json,
        interface_json,
    };
    let reflection = ShaderReflection {
        stage,
        function_name: entry_name.clone(),
        resources: Vec::new(),
        needs_function_constants: false,
        function_constants: Vec::new(),
        info,
        json: format!(
            r#"{{"vulkan_program":"{}","request_hash":"{request_hash:032x}"}}"#,
            kind.as_str()
        ),
    };
    let shader = CompiledShader {
        producer: ShaderProducer::Naga,
        native_bindings: Some(NativeBindings::VulkanProgram(Box::new(meta))),
        metallib,
        function_name: entry_name,
        stage,
        reflection,
        key,
    };
    validate_program_artifact(&shader)?;
    Ok(shader)
}

fn find_matching_delim(s: &str, open_idx: usize, open: u8, close: u8) -> Option<usize> {
    let b = s.as_bytes();
    if b.get(open_idx) != Some(&open) {
        return None;
    }
    let mut depth = 0i32;
    let mut i = open_idx;
    while i < b.len() {
        if b[i] == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i += 2;
            continue;
        }
        if b[i] == open {
            depth += 1;
        } else if b[i] == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn find_entry_signature(
    msl: &str,
    qualifier: &str,
    fn_name: &str,
) -> Result<(usize, usize, usize, usize), Error> {
    let short = fn_name.rsplit("::").next().unwrap_or(fn_name);
    let needle = format!("{short}(");
    let mut search = 0usize;
    while let Some(rel) = msl[search..].find(&needle) {
        let name_pos = search + rel;
        let prev_ok = name_pos == 0
            || !msl.as_bytes()[name_pos - 1].is_ascii_alphanumeric()
                && msl.as_bytes()[name_pos - 1] != b'_';
        if prev_ok {
            let floor = name_pos.saturating_sub(512);
            let hdr_start = msl[floor..name_pos]
                .rfind(|c| matches!(c, ';' | '{' | '}'))
                .map_or(floor, |i| floor + i + 1);
            let prefix = &msl[hdr_start..name_pos];
            if let Some(q_rel) = prefix.rfind(qualifier) {
                let q_pos = hdr_start + q_rel;
                let open_paren = name_pos + short.len();
                let close_paren = find_matching_delim(msl, open_paren, b'(', b')')
                    .ok_or_else(|| decline("unterminated MSL entry parameter list"))?;
                let after = msl[close_paren + 1..].trim_start();
                if after.starts_with('{') {
                    let open_brace = close_paren + 1 + (msl[close_paren + 1..].len() - after.len());
                    return Ok((q_pos, open_paren, close_paren, open_brace));
                }
            }
        }
        search = name_pos + 1;
    }
    Err(decline(format!(
        "could not locate MSL {qualifier} entry point '{fn_name}' for pipeline statistics"
    )))
}

fn inject_frag_stats_msl(msl: &str, fn_name: &str, allow_early: bool) -> Result<String, Error> {
    let (q_pos, open_paren, close_paren, open_brace) =
        find_entry_signature(msl, "fragment ", fn_name)?;
    let _close_brace = find_matching_delim(msl, open_brace, b'{', b'}')
        .ok_or_else(|| decline("unterminated MSL fragment body"))?;
    let floor = q_pos.saturating_sub(512);
    let hdr_start = msl[floor..q_pos]
        .rfind(|c| matches!(c, ';' | '{' | '}'))
        .map_or(floor, |i| floor + i + 1);
    let header_slice = &msl[hdr_start..open_brace];
    let add_early = allow_early
        && !msl.contains("[[depth(")
        && !msl.contains("discard_fragment(")
        && !header_slice.contains("early_fragment_tests");
    let params_empty = msl[open_paren + 1..close_paren].trim().is_empty();
    let param_insert = if params_empty {
        format!("device metal::atomic_uint* pf_frag_stats [[buffer({STATS_BUFFER})]]")
    } else {
        format!(", device metal::atomic_uint* pf_frag_stats [[buffer({STATS_BUFFER})]]")
    };
    // Keep all SIMD-group ops in uniform control flow and elect the first *non-helper*
    // lane: on Apple Silicon, `simd_is_first()` can pick a helper thread whose atomic
    // memory write is silently dropped.
    let prologue = "\n    if (pf_frag_stats != nullptr) { uint pf_live = uint(!metal::simd_is_helper_thread()); uint pf_fs_n = metal::simd_sum(pf_live); uint pf_fs_rank = metal::simd_prefix_exclusive_sum(pf_live); if (pf_live != 0u && pf_fs_rank == 0u) { uint pf_fs_prev = metal::atomic_fetch_add_explicit(&pf_frag_stats[0], pf_fs_n, metal::memory_order_relaxed); if (pf_fs_prev > 0xFFFFFFFFu - pf_fs_n) { metal::atomic_fetch_add_explicit(&pf_frag_stats[1], 1u, metal::memory_order_relaxed); } } }\n";
    let mut out = String::with_capacity(msl.len() + 512);
    out.push_str(&msl[..q_pos]);
    if add_early {
        out.push_str("[[early_fragment_tests]] ");
    }
    out.push_str(&msl[q_pos..close_paren]);
    out.push_str(&param_insert);
    out.push_str(&msl[close_paren..open_brace + 1]);
    out.push_str(prologue);
    out.push_str(&msl[open_brace + 1..]);
    Ok(out)
}

const MESH_STATS_HELPERS: &str = r#"
struct PfMeshStatsParams {
    ulong clip_inv_addr;
    ulong clip_prim_addr;
    uint depth_clamp;
    uint _pad;
};
static inline void pf_mesh_atomic_add64(ulong addr, uint v) {
    if (addr == 0ul || v == 0u) return;
    device metal::atomic_uint* c = reinterpret_cast<device metal::atomic_uint*>(addr);
    uint prev = metal::atomic_fetch_add_explicit(&c[0], v, metal::memory_order_relaxed);
    if (prev > 0xFFFFFFFFu - v) {
        metal::atomic_fetch_add_explicit(&c[1], 1u, metal::memory_order_relaxed);
    }
}
static inline float pf_mesh_clip_eval(metal::float4 p, uint plane) {
    switch (plane) {
        case 0u: return p.w + p.x;
        case 1u: return p.w - p.x;
        case 2u: return p.w + p.y;
        case 3u: return p.w - p.y;
        case 4u: return p.z;
        default: return p.w - p.z;
    }
}
static inline uint pf_mesh_clip_prim(thread const metal::float4* v, uint arity, bool depth_clamp) {
    uint planes = depth_clamp ? 4u : 6u;
    if (arity == 1u) {
        for (uint pl = 0u; pl < planes; ++pl) {
            if (pf_mesh_clip_eval(v[0], pl) < 0.0f) return 0u;
        }
        return 1u;
    }
    if (arity == 2u) {
        float t0 = 0.0f, t1 = 1.0f;
        for (uint pl = 0u; pl < planes; ++pl) {
            float d0 = pf_mesh_clip_eval(v[0], pl);
            float d1 = pf_mesh_clip_eval(v[1], pl);
            if (d0 < 0.0f && d1 < 0.0f) return 0u;
            if (d0 >= 0.0f && d1 >= 0.0f) continue;
            float t = d0 / (d0 - d1);
            if (d0 < 0.0f) t0 = metal::max(t0, t); else t1 = metal::min(t1, t);
            if (t0 > t1) return 0u;
        }
        return 1u;
    }
    metal::float4 poly[12];
    metal::float4 tmp[12];
    uint n = 3u;
    poly[0] = v[0]; poly[1] = v[1]; poly[2] = v[2];
    for (uint pl = 0u; pl < planes; ++pl) {
        uint out_n = 0u;
        for (uint i = 0u; i < n; ++i) {
            metal::float4 a = poly[i];
            metal::float4 b = poly[(i + 1u == n) ? 0u : (i + 1u)];
            float da = pf_mesh_clip_eval(a, pl);
            float db = pf_mesh_clip_eval(b, pl);
            bool ia = da >= 0.0f, ib = db >= 0.0f;
            if (ia && ib) {
                if (out_n < 12u) tmp[out_n++] = b;
            } else if (ia && !ib) {
                if (da > 0.0f && out_n < 12u) tmp[out_n++] = a + (b - a) * (da / (da - db));
            } else if (!ia && ib) {
                if (db > 0.0f && out_n < 12u) tmp[out_n++] = a + (b - a) * (da / (da - db));
                if (out_n < 12u) tmp[out_n++] = b;
            }
        }
        n = out_n;
        if (n < 3u) return 0u;
        for (uint i = 0u; i < n; ++i) poly[i] = tmp[i];
    }
    return n - 2u;
}
"#;

fn inject_mesh_stats_msl(
    msl: &str,
    fn_name: &str,
    arity: u32,
    max_vertices: u32,
) -> Result<String, Error> {
    let (_q_pos, open_paren, close_paren, open_brace) =
        find_entry_signature(msl, "[[mesh]]", fn_name)?;
    let close_brace = find_matching_delim(msl, open_brace, b'{', b'}')
        .ok_or_else(|| decline("unterminated MSL mesh body"))?;
    let body = &msl[open_brace + 1..close_brace];
    if msl[..open_brace].contains("[[clip_distance]]") {
        return Err(decline(
            "mesh stats: ClipDistance output is not supported",
        ));
    }

    // Recover `<out_pos_field>` from `[[position]]` struct member and its `<in_arr>` / `<src_pos>`.
    let pos_attr = msl[..open_brace]
        .find("[[position]]")
        .ok_or_else(|| decline("mesh stats: missing [[position]] output field"))?;
    let out_pos_field = msl[..pos_attr]
        .split_whitespace()
        .last()
        .ok_or_else(|| decline("mesh stats: malformed [[position]] member"))?
        .trim_end_matches(';');
    let assign_needle = format!(".{out_pos_field} = ");
    let assign_pos = body
        .find(&assign_needle)
        .ok_or_else(|| decline("mesh stats: missing vertex position copy in mesh wrapper"))?;
    let rhs_start = assign_pos + assign_needle.len();
    let rhs_end = body[rhs_start..]
        .find(';')
        .ok_or_else(|| decline("mesh stats: unterminated position assignment"))?
        + rhs_start;
    let rhs = body[rhs_start..rhs_end].trim();
    let bracket_open = rhs
        .rfind('[')
        .ok_or_else(|| decline("mesh stats: unexpected position RHS"))?;
    let bracket_close = rhs[bracket_open..]
        .find(']')
        .ok_or_else(|| decline("mesh stats: unexpected position RHS bracket"))?
        + bracket_open;
    let v_arr_prefix = &rhs[..bracket_open];
    let v_field_suffix = &rhs[bracket_close + 1..];

    let set_prim_pos = body
        .find(".set_primitive(")
        .ok_or_else(|| decline("mesh stats: missing set_primitive call"))?;
    let set_prim_line_start = body[..set_prim_pos].rfind('\n').map_or(0, |i| i + 1);
    let mut idx_exprs: Vec<String> = Vec::with_capacity(arity as usize);
    for line in body[..set_prim_line_start].lines().rev() {
        if let Some(si) = line.find(".set_index(") {
            if let Some(comma) = line[si..].find(',') {
                let after = line[si + comma + 1..].trim();
                if let Some(expr) = after.strip_suffix(");") {
                    idx_exprs.push(expr.trim().to_owned());
                    if idx_exprs.len() == arity as usize {
                        break;
                    }
                }
            }
        }
    }
    idx_exprs.reverse();
    if idx_exprs.len() != arity as usize {
        return Err(decline("mesh stats: missing set_index calls in mesh wrapper"));
    }

    let set_pc_pos = body
        .find(".set_primitive_count(")
        .ok_or_else(|| decline("mesh stats: missing set_primitive_count call"))?;
    let pc_line_start = body[..set_pc_pos].rfind('\n').map_or(0, |i| i + 1);
    let pc_if_start = body[..pc_line_start.saturating_sub(1)]
        .rfind("if (")
        .ok_or_else(|| decline("mesh stats: missing lane-0 guard around set_primitive_count"))?;
    let pc_arg_start = set_pc_pos + ".set_primitive_count(".len();
    let pc_arg_end = body[pc_arg_start..]
        .find(");")
        .ok_or_else(|| decline("mesh stats: unterminated set_primitive_count"))?
        + pc_arg_start;
    let pc_expr = body[pc_arg_start..pc_arg_end].trim();

    let clamp_max = max_vertices.saturating_sub(1);
    let mut clip_stmt = String::from(
        "        if (pf_mstats.clip_prim_addr != 0ul) { metal::float4 pf_mp[3];",
    );
    for (k, expr) in idx_exprs.iter().enumerate() {
        clip_stmt.push_str(&format!(
            " pf_mp[{k}] = {v_arr_prefix}[metal::min(uint({expr}), {clamp_max}u)]{v_field_suffix};"
        ));
    }
    clip_stmt.push_str(&format!(
        " pf_local_cp += pf_mesh_clip_prim(pf_mp, {arity}u, pf_mstats.depth_clamp != 0u); }}\n"
    ));
    let reduce_stmt = "    if (pf_mstats.clip_prim_addr != 0ul) { uint pf_sg = metal::simd_sum(pf_local_cp); if (pf_sg != 0u && metal::simd_is_first()) pf_mesh_atomic_add64(pf_mstats.clip_prim_addr, pf_sg); }\n";
    let ci_stmt = format!(
        "        if (pf_mstats.clip_inv_addr != 0ul) {{ pf_mesh_atomic_add64(pf_mstats.clip_inv_addr, uint({pc_expr})); }}\n"
    );

    let mut new_body = String::with_capacity(body.len() + 1024);
    new_body.push_str("\n    uint pf_local_cp = 0u;\n");
    new_body.push_str(&body[..set_prim_line_start]);
    new_body.push_str(&clip_stmt);
    new_body.push_str(&body[set_prim_line_start..pc_if_start]);
    new_body.push_str(reduce_stmt);
    new_body.push_str(&body[pc_if_start..pc_line_start]);
    new_body.push_str(&ci_stmt);
    new_body.push_str(&body[pc_line_start..]);

    let params_empty = msl[open_paren + 1..close_paren].trim().is_empty();
    let param_insert = if params_empty {
        format!("constant PfMeshStatsParams& pf_mstats [[buffer({STATS_BUFFER})]]")
    } else {
        format!(", constant PfMeshStatsParams& pf_mstats [[buffer({STATS_BUFFER})]]")
    };
    let helper_anchor = msl
        .find("#include <simd/simd.h>")
        .map(|i| i + "#include <simd/simd.h>".len())
        .unwrap_or(0);
    let mut out = String::with_capacity(msl.len() + MESH_STATS_HELPERS.len() + 1024);
    out.push_str(&msl[..helper_anchor]);
    out.push_str(MESH_STATS_HELPERS);
    out.push_str(&msl[helper_anchor..close_paren]);
    out.push_str(&param_insert);
    out.push_str(&msl[close_paren..open_brace + 1]);
    out.push_str(&new_body);
    out.push_str(&msl[close_brace..]);
    Ok(out)
}

const INTERNAL_GROUP: u32 = 0x7FFF_FFFE;

/// Lower a Vulkan SPIR-V vertex shader into a `[64, 1, 1]` Metal 4 compute
/// kernel that reads unpacked vertex attributes from slot 27 (`array<u32>`),
/// runs the original vertex body (preserving UBOs, SSBOs, push constants at
/// slot 30, textures, and samplers), and stores `Position` (slot 0) and
/// `Location(n)` (slot `n + 1`) as `vec4<f32>` into slot 28.
fn compile_tess_vertex_msl(
    input: &ProgramStageInput<'_>,
) -> Result<(String, TessVertexInterface, String), Error> {
    use naga::{
        back::msl, valid::*, AddressSpace, BinaryOperator, Binding, Block, BuiltIn, Expression,
        Function, FunctionArgument, GlobalVariable, Handle, Literal, LocalVariable, Scalar,
        ScalarKind, Span, Statement, StorageAccess, StructMember, Type, TypeInner, VectorSize,
    };
    let span = Span::UNDEFINED;
    let words = read_words(input.spirv)?;
    let constants = parse_specialization(&words, input.specialization)?;
    let shader_opts = ShaderOptions {
        entry_point: Some(input.entry.to_owned()),
        stage: Some(ShaderStage::Vertex),
        constants,
        bindings: BindingOptions {
            push_constant_buffer: PUSH_CONSTANT_BUFFER,
            sizes_buffer: SIZES_BUFFER,
            ..Default::default()
        },
        limits: MetalLimits {
            buffers: 31,
            textures: MAX_TEXTURES,
            samplers: MAX_SAMPLERS,
            threads_per_group: 1024,
        },
        bounds: BoundsCheckPolicy::ReadZeroSkipWrite,
        optimize: false,
        flip_spirv_y: false,
        point_size: false,
        ..Default::default()
    };
    let adapted = super::prepass::adapt(&words, input.entry)?;
    if adapted.rtz_half {
        return Err(decline("toward-zero half conversion in a pre-rasterization program"));
    }
    let spirv: Vec<u8> = adapted.words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let prepared = prepare(ShaderSource::Spirv(&spirv), &shader_opts)?;
    if prepared.has_extensions() {
        return Err(decline(
            "tessellation vertex shader requires unsupported SPIR-V extension lowering",
        ));
    }
    let mut m = prepared.module().clone();
    if m.entry_points.len() != 1 || m.entry_points[0].stage != naga::ShaderStage::Vertex {
        return Err(invalid("expected a single vertex entry point"));
    }
    let ep = m.entry_points.remove(0);

    // Strip bindings from struct types used as vertex input/output so the body
    // helper validates cleanly as a non-entry Naga function.
    let strip_struct_bindings = |m: &mut naga::Module, ty: Handle<Type>| {
        if let TypeInner::Struct { members, .. } = &m.types[ty].inner {
            if members.iter().any(|mem| mem.binding.is_some()) {
                let mut cloned = m.types[ty].clone();
                if let TypeInner::Struct { ref mut members, .. } = cloned.inner {
                    for mem in members.iter_mut() {
                        mem.binding = None;
                    }
                }
                m.types.replace(ty, cloned);
            }
        }
    };

    let orig_args: Vec<(Option<Binding>, Handle<Type>)> = ep
        .function
        .arguments
        .iter()
        .map(|a| (a.binding.clone(), a.ty))
        .collect();
    let orig_res = ep
        .function
        .result
        .as_ref()
        .map(|r| (r.binding.clone(), r.ty));

    // Record struct member bindings before stripping them.
    let struct_members_of = |m: &naga::Module, ty: Handle<Type>| -> Option<Vec<(Option<Binding>, Handle<Type>)>> {
        if let TypeInner::Struct { members, .. } = &m.types[ty].inner {
            Some(members.iter().map(|mem| (mem.binding.clone(), mem.ty)).collect())
        } else {
            None
        }
    };
    let arg_structs: Vec<Option<Vec<(Option<Binding>, Handle<Type>)>>> = orig_args
        .iter()
        .map(|(_, ty)| struct_members_of(&m, *ty))
        .collect();
    let res_struct = orig_res.as_ref().and_then(|(_, ty)| struct_members_of(&m, *ty));

    let mut body = ep.function;
    body.name = Some("pf_tess_vs_body".into());
    for a in &mut body.arguments {
        a.binding = None;
        strip_struct_bindings(&mut m, a.ty);
    }
    if let Some(ref mut r) = body.result {
        r.binding = None;
        strip_struct_bindings(&mut m, r.ty);
    }
    let body_handle = m.functions.append(body, span);

    // Helper types.
    let t_u32 = m.types.insert(
        Type {
            name: None,
            inner: TypeInner::Scalar(Scalar::U32),
        },
        span,
    );
    let t_i32 = m.types.insert(
        Type {
            name: None,
            inner: TypeInner::Scalar(Scalar::I32),
        },
        span,
    );
    let t_f32 = m.types.insert(
        Type {
            name: None,
            inner: TypeInner::Scalar(Scalar::F32),
        },
        span,
    );
    let t_vec3u = m.types.insert(
        Type {
            name: None,
            inner: TypeInner::Vector {
                size: VectorSize::Tri,
                scalar: Scalar::U32,
            },
        },
        span,
    );
    let t_vec4f = m.types.insert(
        Type {
            name: None,
            inner: TypeInner::Vector {
                size: VectorSize::Quad,
                scalar: Scalar::F32,
            },
        },
        span,
    );
    let t_params = m.types.insert(
        Type {
            name: Some("PfTessVsParams".into()),
            inner: TypeInner::Struct {
                members: vec![
                    StructMember { name: Some("count".into()), ty: t_u32, binding: None, offset: 0 },
                    StructMember { name: Some("first_vertex".into()), ty: t_u32, binding: None, offset: 4 },
                    StructMember { name: Some("instance_id".into()), ty: t_u32, binding: None, offset: 8 },
                    StructMember { name: Some("in_stride".into()), ty: t_u32, binding: None, offset: 12 },
                    StructMember { name: Some("out_stride".into()), ty: t_u32, binding: None, offset: 16 },
                ],
                span: 20,
            },
        },
        span,
    );
    let t_in_arr = m.types.insert(
        Type {
            name: None,
            inner: TypeInner::Array {
                base: t_u32,
                size: naga::ArraySize::Dynamic,
                stride: 4,
            },
        },
        span,
    );
    let t_out_arr = m.types.insert(
        Type {
            name: None,
            inner: TypeInner::Array {
                base: t_vec4f,
                size: naga::ArraySize::Dynamic,
                stride: 16,
            },
        },
        span,
    );
    let g_params = m.global_variables.append(
        GlobalVariable {
            name: Some("pf_tvs_params".into()),
            space: AddressSpace::Uniform,
            binding: Some(naga::ResourceBinding {
                group: INTERNAL_GROUP,
                binding: 0,
            }),
            ty: t_params,
            init: None,
            memory_decorations: naga::MemoryDecorations::empty(),
        },
        span,
    );
    let g_in = m.global_variables.append(
        GlobalVariable {
            name: Some("pf_tvs_in".into()),
            space: AddressSpace::Storage {
                access: StorageAccess::LOAD,
            },
            binding: Some(naga::ResourceBinding {
                group: INTERNAL_GROUP,
                binding: 1,
            }),
            ty: t_in_arr,
            init: None,
            memory_decorations: naga::MemoryDecorations::empty(),
        },
        span,
    );
    let g_out = m.global_variables.append(
        GlobalVariable {
            name: Some("pf_tvs_out".into()),
            space: AddressSpace::Storage {
                access: StorageAccess::LOAD | StorageAccess::STORE,
            },
            binding: Some(naga::ResourceBinding {
                group: INTERNAL_GROUP,
                binding: 2,
            }),
            ty: t_out_arr,
            init: None,
            memory_decorations: naga::MemoryDecorations::empty(),
        },
        span,
    );

    let mut f = Function {
        name: Some("pf_tess_vs".into()),
        arguments: vec![FunctionArgument {
            name: Some("gid".into()),
            ty: t_vec3u,
            binding: Some(Binding::BuiltIn(BuiltIn::GlobalInvocationId)),
        }],
        result: None,
        local_variables: naga::Arena::new(),
        expressions: naga::Arena::new(),
        named_expressions: Default::default(),
        body: Block::new(),
        diagnostic_filter_leaf: None,
    };

    let emit_expr = |f: &mut Function, blk: &mut Block, e: Expression| -> Handle<Expression> {
        let needs_emit = !matches!(
            e,
            Expression::Literal(_)
                | Expression::FunctionArgument(_)
                | Expression::GlobalVariable(_)
                | Expression::LocalVariable(_)
        );
        let h = f.expressions.append(e, span);
        if needs_emit {
            blk.push(Statement::Emit(naga::Range::new_from_bounds(h, h)), span);
        }
        h
    };

    let mut blk = Block::new();
    let e_gid = emit_expr(&mut f, &mut blk, Expression::FunctionArgument(0));
    let e_idx = emit_expr(&mut f, &mut blk, Expression::AccessIndex { base: e_gid, index: 0 });
    let e_params = emit_expr(&mut f, &mut blk, Expression::GlobalVariable(g_params));
    let e_count_ptr = emit_expr(&mut f, &mut blk, Expression::AccessIndex { base: e_params, index: 0 });
    let e_count = emit_expr(&mut f, &mut blk, Expression::Load { pointer: e_count_ptr });
    let e_oob = emit_expr(
        &mut f,
        &mut blk,
        Expression::Binary {
            op: BinaryOperator::GreaterEqual,
            left: e_idx,
            right: e_count,
        },
    );
    let mut ret_blk = Block::new();
    ret_blk.push(Statement::Return { value: None }, span);
    blk.push(
        Statement::If {
            condition: e_oob,
            accept: ret_blk,
            reject: Block::new(),
        },
        span,
    );

    let e_iid_ptr = emit_expr(&mut f, &mut blk, Expression::AccessIndex { base: e_params, index: 2 });
    let e_iid_u = emit_expr(&mut f, &mut blk, Expression::Load { pointer: e_iid_ptr });
    let e_istr_ptr = emit_expr(&mut f, &mut blk, Expression::AccessIndex { base: e_params, index: 3 });
    let e_istr = emit_expr(&mut f, &mut blk, Expression::Load { pointer: e_istr_ptr });
    let e_ostr_ptr = emit_expr(&mut f, &mut blk, Expression::AccessIndex { base: e_params, index: 4 });
    let e_ostr = emit_expr(&mut f, &mut blk, Expression::Load { pointer: e_ostr_ptr });
    let e_in = emit_expr(&mut f, &mut blk, Expression::GlobalVariable(g_in));
    let e_out = emit_expr(&mut f, &mut blk, Expression::GlobalVariable(g_out));
    let e_in_base = emit_expr(
        &mut f,
        &mut blk,
        Expression::Binary {
            op: BinaryOperator::Multiply,
            left: e_idx,
            right: e_istr,
        },
    );
    let e_out_base = emit_expr(
        &mut f,
        &mut blk,
        Expression::Binary {
            op: BinaryOperator::Multiply,
            left: e_idx,
            right: e_ostr,
        },
    );

    let mut inputs: Vec<TessVsInputField> = Vec::new();
    let mut next_word = 0u32;

    let mut load_leaf = |binding: &Option<Binding>,
                         ty: Handle<Type>,
                         m: &naga::Module,
                         f: &mut Function,
                         blk: &mut Block|
     -> Result<Handle<Expression>, Error> {
        let b = binding
            .as_ref()
            .ok_or_else(|| decline("tessellation vertex input missing binding"))?;
        let (scalar, lanes) = match m.types[ty].inner {
            TypeInner::Scalar(s) => (s, 1u32),
            TypeInner::Vector { size, scalar } => (scalar, size as u32),
            _ => return Err(decline("unsupported tessellation vertex input type")),
        };
        if scalar.width != 4 {
            return Err(decline("tessellation vertex input requires 32-bit scalar"));
        }
        match b {
            Binding::BuiltIn(BuiltIn::VertexIndex) => {
                if lanes != 1 {
                    return Err(invalid("VertexIndex must be scalar"));
                }
                let word_offset = next_word;
                next_word += 1;
                inputs.push(TessVsInputField {
                    location: TESS_VS_VERTEX_INDEX_LOC,
                    word_offset,
                    lanes: 1,
                    scalar: if scalar.kind == ScalarKind::Sint { 1 } else { 2 },
                });
                let e_off = emit_expr(f, blk, Expression::Literal(Literal::U32(word_offset)));
                let e_pos = emit_expr(
                    f,
                    blk,
                    Expression::Binary {
                        op: BinaryOperator::Add,
                        left: e_in_base,
                        right: e_off,
                    },
                );
                let e_ptr = emit_expr(
                    f,
                    blk,
                    Expression::Access {
                        base: e_in,
                        index: e_pos,
                    },
                );
                let e_raw = emit_expr(f, blk, Expression::Load { pointer: e_ptr });
                Ok(if scalar.kind == ScalarKind::Sint {
                    emit_expr(
                        f,
                        blk,
                        Expression::As {
                            expr: e_raw,
                            kind: ScalarKind::Sint,
                            convert: None,
                        },
                    )
                } else {
                    e_raw
                })
            }
            Binding::BuiltIn(BuiltIn::InstanceIndex) => {
                if lanes != 1 {
                    return Err(invalid("InstanceIndex must be scalar"));
                }
                Ok(if scalar.kind == ScalarKind::Sint {
                    emit_expr(
                        f,
                        blk,
                        Expression::As {
                            expr: e_iid_u,
                            kind: ScalarKind::Sint,
                            convert: Some(4),
                        },
                    )
                } else {
                    e_iid_u
                })
            }
            Binding::Location { location, .. } => {
                let sc_code = match scalar.kind {
                    ScalarKind::Float => 0u32,
                    ScalarKind::Sint => 1u32,
                    ScalarKind::Uint => 2u32,
                    _ => return Err(decline("unsupported tessellation vertex scalar kind")),
                };
                let word_offset = next_word;
                next_word += lanes;
                inputs.push(TessVsInputField {
                    location: *location,
                    word_offset,
                    lanes,
                    scalar: sc_code,
                });
                let mut comps = Vec::with_capacity(lanes as usize);
                for lane in 0..lanes {
                    let e_off = emit_expr(f, blk, Expression::Literal(Literal::U32(word_offset + lane)));
                    let e_pos = emit_expr(
                        f,
                        blk,
                        Expression::Binary {
                            op: BinaryOperator::Add,
                            left: e_in_base,
                            right: e_off,
                        },
                    );
                    let e_ptr = emit_expr(
                        f,
                        blk,
                        Expression::Access {
                            base: e_in,
                            index: e_pos,
                        },
                    );
                    let e_raw = emit_expr(f, blk, Expression::Load { pointer: e_ptr });
                    let e_val = match scalar.kind {
                        ScalarKind::Uint => e_raw,
                        ScalarKind::Float => emit_expr(
                            f,
                            blk,
                            Expression::As {
                                expr: e_raw,
                                kind: ScalarKind::Float,
                                convert: None,
                            },
                        ),
                        ScalarKind::Sint => emit_expr(
                            f,
                            blk,
                            Expression::As {
                                expr: e_raw,
                                kind: ScalarKind::Sint,
                                convert: None,
                            },
                        ),
                        _ => unreachable!(),
                    };
                    comps.push(e_val);
                }
                if lanes == 1 {
                    Ok(comps[0])
                } else {
                    Ok(emit_expr(
                        f,
                        blk,
                        Expression::Compose {
                            ty,
                            components: comps,
                        },
                    ))
                }
            }
            other => Err(decline(format!("unsupported tessellation vertex builtin {other:?}"))),
        }
    };

    let _ = (t_i32, t_f32);
    let mut call_args = Vec::with_capacity(orig_args.len());
    for (idx, (binding, ty)) in orig_args.iter().enumerate() {
        if let Some(ref members) = arg_structs[idx] {
            let mut vals = Vec::with_capacity(members.len());
            for (mb, mty) in members {
                vals.push(load_leaf(mb, *mty, &m, &mut f, &mut blk)?);
            }
            let e_s = emit_expr(
                &mut f,
                &mut blk,
                Expression::Compose {
                    ty: *ty,
                    components: vals,
                },
            );
            call_args.push(e_s);
        } else {
            call_args.push(load_leaf(binding, *ty, &m, &mut f, &mut blk)?);
        }
    }

    let call_res = orig_res.as_ref().map(|_| f.expressions.append(Expression::CallResult(body_handle), span));
    blk.push(
        Statement::Call {
            function: body_handle,
            arguments: call_args,
            result: call_res,
        },
        span,
    );

    let mut out_slots = 1u32;
    let mut clip_out: Option<(Handle<Expression>, u32)> = None;
    let mut cull_out: Option<(Handle<Expression>, u32)> = None;
    let e_zero_f = emit_expr(&mut f, &mut blk, Expression::Literal(Literal::F32(0.0)));
    let store_out = |slot: u32,
                     val: Handle<Expression>,
                     ty: Handle<Type>,
                     m: &naga::Module,
                     f: &mut Function,
                     blk: &mut Block|
     -> Result<(), Error> {
        let to_f32 = |v: Handle<Expression>, s: Scalar, f: &mut Function, blk: &mut Block| -> Result<Handle<Expression>, Error> {
            match s {
                Scalar::F32 => Ok(v),
                Scalar::I32 | Scalar::U32 => Ok(emit_expr(
                    f,
                    blk,
                    Expression::As {
                        expr: v,
                        kind: ScalarKind::Float,
                        convert: None,
                    },
                )),
                _ => Err(decline("tessellation vertex output must be 32-bit scalar/vector")),
            }
        };
        let v4 = match m.types[ty].inner {
            TypeInner::Scalar(s) => {
                let vf = to_f32(val, s, f, blk)?;
                emit_expr(
                    f,
                    blk,
                    Expression::Compose {
                        ty: t_vec4f,
                        components: vec![vf, e_zero_f, e_zero_f, e_zero_f],
                    },
                )
            }
            TypeInner::Vector { size, scalar } => {
                let vf = to_f32(val, scalar, f, blk)?;
                match size {
                    VectorSize::Bi => emit_expr(
                        f,
                        blk,
                        Expression::Compose {
                            ty: t_vec4f,
                            components: vec![vf, e_zero_f, e_zero_f],
                        },
                    ),
                    VectorSize::Tri => emit_expr(
                        f,
                        blk,
                        Expression::Compose {
                            ty: t_vec4f,
                            components: vec![vf, e_zero_f],
                        },
                    ),
                    VectorSize::Quad => vf,
                }
            }
            _ => return Err(decline("tessellation vertex output must be 32-bit scalar/vector")),
        };
        let e_soff = emit_expr(f, blk, Expression::Literal(Literal::U32(slot)));
        let e_in_bounds = emit_expr(
            f,
            blk,
            Expression::Binary {
                op: BinaryOperator::Less,
                left: e_soff,
                right: e_ostr,
            },
        );
        let mut sblk = Block::new();
        let e_pos = emit_expr(
            f,
            &mut sblk,
            Expression::Binary {
                op: BinaryOperator::Add,
                left: e_out_base,
                right: e_soff,
            },
        );
        let e_ptr = emit_expr(
            f,
            &mut sblk,
            Expression::Access {
                base: e_out,
                index: e_pos,
            },
        );
        sblk.push(Statement::Store { pointer: e_ptr, value: v4 }, span);
        blk.push(
            Statement::If {
                condition: e_in_bounds,
                accept: sblk,
                reject: Block::new(),
            },
            span,
        );
        Ok(())
    };

    if let (Some(res_val), Some((ref res_binding, res_ty))) = (call_res, orig_res) {
        let lv = f.local_variables.append(
            LocalVariable {
                name: Some("pf_tvs_ret".into()),
                ty: res_ty,
                init: None,
            },
            span,
        );
        let e_lv = emit_expr(&mut f, &mut blk, Expression::LocalVariable(lv));
        blk.push(Statement::Store { pointer: e_lv, value: res_val }, span);
        let mut emit_binding = |b: &Option<Binding>,
                                val: Handle<Expression>,
                                ty: Handle<Type>,
                                f: &mut Function,
                                blk: &mut Block|
         -> Result<(), Error> {
            match b {
                Some(Binding::BuiltIn(BuiltIn::Position { .. })) => {
                    store_out(0, val, ty, &m, f, blk)?;
                }
                Some(Binding::Location { location, .. }) if *location < 32 => {
                    let slot = *location + 1;
                    out_slots = out_slots.max(slot + 1);
                    store_out(slot, val, ty, &m, f, blk)?;
                }
                Some(Binding::BuiltIn(BuiltIn::ClipDistances)) => {
                    let n = match m.types[ty].inner {
                        TypeInner::Array {
                            base,
                            size: naga::ArraySize::Constant(n),
                            ..
                        } if m.types[base].inner == TypeInner::Scalar(Scalar::F32)
                            && n.get() <= 8 =>
                        {
                            n.get()
                        }
                        _ => {
                            return Err(decline(
                                "ClipDistance output must be float[1..=8] for clip statistics",
                            ))
                        }
                    };
                    clip_out = Some((val, n));
                }
                Some(Binding::BuiltIn(BuiltIn::CullDistance)) => {
                    let n = match m.types[ty].inner {
                        TypeInner::Array {
                            base,
                            size: naga::ArraySize::Constant(n),
                            ..
                        } if m.types[base].inner == TypeInner::Scalar(Scalar::F32)
                            && n.get() <= 8 =>
                        {
                            n.get()
                        }
                        _ => {
                            return Err(decline(
                                "CullDistance output must be float[1..=8] for clip statistics",
                            ))
                        }
                    };
                    cull_out = Some((val, n));
                }
                Some(Binding::BuiltIn(BuiltIn::PointSize)) | None => {}
                Some(other) => {
                    return Err(decline(format!(
                        "unsupported tessellation vertex output builtin {other:?}"
                    )));
                }
            }
            Ok(())
        };
        if let Some(ref members) = res_struct {
            for (mi, (mb, mty)) in members.iter().enumerate() {
                let e_mp = emit_expr(
                    &mut f,
                    &mut blk,
                    Expression::AccessIndex {
                        base: e_lv,
                        index: mi as u32,
                    },
                );
                let e_mv = emit_expr(&mut f, &mut blk, Expression::Load { pointer: e_mp });
                emit_binding(mb, e_mv, *mty, &mut f, &mut blk)?;
            }
        } else {
            let e_mv = emit_expr(&mut f, &mut blk, Expression::Load { pointer: e_lv });
            emit_binding(res_binding, e_mv, res_ty, &mut f, &mut blk)?;
        }
    }

    let mut pack_dist = |entry: Option<(Handle<Expression>, u32)>| -> Result<(u32, u8), Error> {
        let Some((arr_val, count)) = entry else {
            return Ok((0, 0));
        };
        let base_slot = out_slots;
        let groups = count.div_ceil(4);
        for g in 0..groups {
            let mut comps = Vec::with_capacity(4);
            for lane in 0..4 {
                let idx = g * 4 + lane;
                if idx < count {
                    comps.push(emit_expr(
                        &mut f,
                        &mut blk,
                        Expression::AccessIndex {
                            base: arr_val,
                            index: idx,
                        },
                    ));
                } else {
                    comps.push(e_zero_f);
                }
            }
            let v4 = emit_expr(
                &mut f,
                &mut blk,
                Expression::Compose {
                    ty: t_vec4f,
                    components: comps,
                },
            );
            store_out(base_slot + g, v4, t_vec4f, &m, &mut f, &mut blk)?;
        }
        out_slots += groups;
        Ok((base_slot, count as u8))
    };
    let (clip_slot_base, clip_distance_count) = pack_dist(clip_out)?;
    let (cull_slot_base, cull_distance_count) = pack_dist(cull_out)?;

    f.body = blk;
    let fn_name = "pf_tess_vs".to_owned();
    m.entry_points.push(naga::EntryPoint {
        name: fn_name.clone(),
        stage: naga::ShaderStage::Compute,
        early_depth_test: None,
        workgroup_size: [64, 1, 1],
        workgroup_size_overrides: None,
        function: f,
        mesh_info: None,
        task_payload: None,
        incoming_ray_payload: None,
    });

    let vinfo = Validator::new(ValidationFlags::all(), msl::supported_capabilities())
        .validate_resolved_overrides(&m)
        .map_err(|e| decline(format!("tessellation vertex compute validation: {e:?}")))?;
    let uses = vinfo.get_entry_point(0);
    let plan = BindingPlan::for_entry(&m, uses, &shader_opts.bindings, shader_opts.limits, false)?;
    let mut naga_res = plan.naga_resources();
    let mut used_bufs = BTreeSet::new();
    let mut merged: BTreeMap<(u32, u32), TessVsResource> = BTreeMap::new();
    let mut max_buffer_slot: Option<u8> = None;
    for r in &plan.resources {
        if r.source.space == INTERNAL_GROUP {
            continue;
        }
        let key = (r.source.space, r.source.slot);
        let writable = r.access.intersects(ResourceAccess::WRITE | ResourceAccess::ATOMIC);
        let min_bytes = u32::try_from(r.source.size_bytes)
            .map_err(|_| decline("tessellation vertex resource block exceeds 4 GiB"))?;
        match r.slot {
            MetalSlot::Buffer(idx) => {
                if idx >= TESS_VS_PARAMS_SLOT {
                    return Err(decline("tessellation vertex shader exceeds 26 buffer slots"));
                }
                used_bufs.insert(idx);
                max_buffer_slot = Some(max_buffer_slot.map_or(idx, |m| m.max(idx)));
                merged.insert(
                    key,
                    TessVsResource {
                        set: key.0,
                        binding: key.1,
                        kind: 1,
                        slot: idx,
                        sampler_slot: None,
                        writable,
                        min_bytes,
                        size_index: r.runtime_array.map(|a| a.size_index),
                    },
                );
            }
            MetalSlot::Texture(idx) => {
                if let Some(ex) = merged.get_mut(&key) {
                    if r.combined && ex.kind == 3 {
                        ex.sampler_slot = Some(ex.slot);
                        ex.slot = idx;
                        ex.kind = 4;
                        continue;
                    }
                    return Err(decline("conflicting tessellation vertex texture binding"));
                }
                merged.insert(
                    key,
                    TessVsResource {
                        set: key.0,
                        binding: key.1,
                        kind: 2,
                        slot: idx,
                        sampler_slot: None,
                        writable,
                        min_bytes: 0,
                        size_index: None,
                    },
                );
            }
            MetalSlot::Sampler(idx) => {
                if let Some(ex) = merged.get_mut(&key) {
                    if r.combined && ex.kind == 2 {
                        ex.sampler_slot = Some(idx);
                        ex.kind = 4;
                        continue;
                    }
                    return Err(decline("conflicting tessellation vertex sampler binding"));
                }
                merged.insert(
                    key,
                    TessVsResource {
                        set: key.0,
                        binding: key.1,
                        kind: 3,
                        slot: idx,
                        sampler_slot: None,
                        writable: false,
                        min_bytes: 0,
                        size_index: None,
                    },
                );
            }
        }
    }
    let _ = (MAX_GENERAL_BUFFERS, used_bufs);
    for (b, slot) in [
        (0u32, TESS_VS_PARAMS_SLOT),
        (1u32, TESS_VS_IN_SLOT),
        (2u32, TESS_VS_OUT_SLOT),
    ] {
        naga_res.resources.insert(
            naga::ResourceBinding {
                group: INTERNAL_GROUP,
                binding: b,
            },
            msl::BindTarget {
                buffer: Some(slot),
                ..Default::default()
            },
        );
    }
    let writer = msl::Options {
        lang_version: (4, 0).into(),
        per_entry_point_map: [(fn_name.clone(), naga_res)].into(),
        bounds_check_policies: naga::proc::BoundsCheckPolicies {
            index: naga::proc::BoundsCheckPolicy::Unchecked,
            buffer: naga::proc::BoundsCheckPolicy::Unchecked,
            image_load: naga::proc::BoundsCheckPolicy::ReadZeroSkipWrite,
            binding_array: naga::proc::BoundsCheckPolicy::Unchecked,
        },
        fake_missing_bindings: false,
        zero_initialize_workgroup_memory: false,
        ..Default::default()
    };
    let (mut msl_src, names) =
        msl::write_string(&m, &vinfo, &writer, &msl::PipelineOptions::default())
            .map_err(|e| decline(format!("tessellation vertex MSL: {e}")))?;
    adapted.finish(&mut msl_src)?;
    let exported = names
        .entry_point_names
        .into_iter()
        .next()
        .ok_or_else(|| decline("missing tessellation vertex MSL export"))?
        .map_err(|e| decline(format!("tessellation vertex MSL export: {e}")))?;
    let iface = TessVertexInterface {
        inputs,
        in_words: next_word.max(1),
        out_slots,
        resources: merged.into_values().collect(),
        push_constant_size: plan.push_constants.map(|p| p.size),
        sizes_words: plan.sizes_word_count,
        max_buffer_slot,
        has_clip_distance: clip_distance_count > 0 || cull_distance_count > 0,
        clip_distance_count,
        cull_distance_count,
        clip_slot_base,
        cull_slot_base,
    };
    Ok((msl_src, iface, exported))
}
