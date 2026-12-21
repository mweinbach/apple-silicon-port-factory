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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum VulkanProgramKind {
    Geometry = 1,
    Tessellation = 2,
    RayTracing = 3,
    TessVertex = 4,
    TessEvalCompute = 5,
}

impl VulkanProgramKind {
    pub fn from_u8(v: u8) -> Result<Self, Error> {
        match v {
            1 => Ok(Self::Geometry),
            2 => Ok(Self::Tessellation),
            3 => Ok(Self::RayTracing),
            4 => Ok(Self::TessVertex),
            5 => Ok(Self::TessEvalCompute),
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
        }
    }

    pub fn artifact_stage(self) -> ShaderStage {
        match self {
            Self::Geometry | Self::RayTracing | Self::TessVertex | Self::TessEvalCompute => {
                ShaderStage::Compute
            }
            Self::Tessellation => ShaderStage::Vertex,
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

pub(crate) struct ProgramStageInput<'a> {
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
        VulkanProgramKind::Geometry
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
            let translated = match kind {
                VulkanProgramKind::Geometry => program::geometry::translate(&pstages),
                VulkanProgramKind::Tessellation => program::tessellation::translate(&pstages),
                VulkanProgramKind::TessEvalCompute => {
                    program::tessellation::translate_evaluation_compute(&pstages)
                }
                VulkanProgramKind::RayTracing => {
                    let g = ray_groups.ok_or_else(|| invalid("missing ray tracing groups"))?;
                    program::ray::translate_groups(&pstages, g)
                }
                VulkanProgramKind::TessVertex => unreachable!(),
            }
            .map_err(map_failure)?;
            let first_fn = translated
                .functions
                .first()
                .ok_or_else(|| invalid("linked Vulkan program has no entry functions"))?
                .name
                .clone();
            let info = match kind {
                VulkanProgramKind::Geometry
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
                VulkanProgramKind::TessVertex => unreachable!(),
            };
            (
                translated.msl,
                serde_json::to_string(&translated.functions).map_err(|e| invalid(e.to_string()))?,
                serde_json::to_string(&translated.interface).map_err(|e| invalid(e.to_string()))?,
                first_fn,
                info,
            )
        }
    };

    let metallib = tools.compile(&msl)?;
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
    let prepared = prepare(ShaderSource::Spirv(input.spirv), &shader_opts)?;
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

    let e_fv_ptr = emit_expr(&mut f, &mut blk, Expression::AccessIndex { base: e_params, index: 1 });
    let e_fv = emit_expr(&mut f, &mut blk, Expression::Load { pointer: e_fv_ptr });
    let e_vid_u = emit_expr(
        &mut f,
        &mut blk,
        Expression::Binary {
            op: BinaryOperator::Add,
            left: e_idx,
            right: e_fv,
        },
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
                Ok(if scalar.kind == ScalarKind::Sint {
                    emit_expr(
                        f,
                        blk,
                        Expression::As {
                            expr: e_vid_u,
                            kind: ScalarKind::Sint,
                            convert: Some(4),
                        },
                    )
                } else {
                    e_vid_u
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
    let e_zero_f = emit_expr(&mut f, &mut blk, Expression::Literal(Literal::F32(0.0)));
    let store_out = |slot: u32,
                     val: Handle<Expression>,
                     ty: Handle<Type>,
                     m: &naga::Module,
                     f: &mut Function,
                     blk: &mut Block|
     -> Result<(), Error> {
        let v4 = match m.types[ty].inner {
            TypeInner::Scalar(s) if s == Scalar::F32 => emit_expr(
                f,
                blk,
                Expression::Compose {
                    ty: t_vec4f,
                    components: vec![val, e_zero_f, e_zero_f, e_zero_f],
                },
            ),
            TypeInner::Vector { size, scalar } if scalar == Scalar::F32 => match size {
                VectorSize::Bi => emit_expr(
                    f,
                    blk,
                    Expression::Compose {
                        ty: t_vec4f,
                        components: vec![val, e_zero_f, e_zero_f],
                    },
                ),
                VectorSize::Tri => emit_expr(
                    f,
                    blk,
                    Expression::Compose {
                        ty: t_vec4f,
                        components: vec![val, e_zero_f],
                    },
                ),
                VectorSize::Quad => val,
            },
            _ => return Err(decline("tessellation vertex output must be 32-bit float scalar/vector")),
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
                Some(Binding::BuiltIn(
                    BuiltIn::PointSize | BuiltIn::ClipDistances | BuiltIn::CullDistance,
                ))
                | None => {}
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
    let (msl_src, names) = msl::write_string(&m, &vinfo, &writer, &msl::PipelineOptions::default())
        .map_err(|e| decline(format!("tessellation vertex MSL: {e}")))?;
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
    };
    Ok((msl_src, iface, exported))
}
