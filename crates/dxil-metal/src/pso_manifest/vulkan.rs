//! Portable PSO recipe for native `vulkan-metal` pipelines (`KIND_VULKAN`).
//!
//! Stored in the unified `pso/pso_manifest/records.p2m` alongside Direct3D,
//! SM 1–3, and OpenGL recipes so `ios-bundle` and `steam-convert` cross-compile
//! Vulkan shaders into `ShaderCache/` and prewarm them into local `MTL4Archive`s
//! with zero MoltenVK dependency.

use super::{BinReader, BinWriter};
use crate::{
    hash::KeyHasher,
    manifest::{ManifestEntry, ManifestKind},
    spirv_metal::vulkan as vk,
    vulkan_shader::program::ray as vk_ray,
    CompiledShader, ShaderPipeline, ShaderStage,
};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VulkanStageRef {
    pub spirv_hash: u128,
    pub entry: String,
    pub specialization: Vec<(u32, u32)>,
    pub optimize: bool,
    pub flip_y: bool,
    pub point_size: bool,
}

impl VulkanStageRef {
    pub fn options(&self) -> Result<vk::StageOptions, String> {
        vk::StageOptions::from_parts(
            self.entry.clone(),
            self.specialization.clone(),
            self.optimize,
            self.flip_y,
            self.point_size,
        )
        .map_err(|e| e.to_string())
    }

    pub fn entry(&self, stage: ShaderStage) -> Result<ManifestEntry, String> {
        ManifestEntry::portable(
            ManifestKind::Vulkan {
                entry: self.entry.clone(),
                specialization: self.specialization.clone(),
                optimize: self.optimize,
                flip_y: self.flip_y,
                point_size: self.point_size,
            },
            self.spirv_hash,
            stage,
        )
        .map_err(|e| e.to_string())
    }

    fn encode(&self, w: &mut BinWriter) {
        w.u128(self.spirv_hash)
            .str(&self.entry)
            .bool(self.optimize)
            .bool(self.flip_y)
            .bool(self.point_size)
            .u32(self.specialization.len() as u32);
        for &(id, bits) in &self.specialization {
            w.u32(id).u32(bits);
        }
    }

    fn decode(r: &mut BinReader<'_>) -> Result<Self, String> {
        let spirv_hash = r.u128()?;
        let entry = r.string()?;
        let optimize = r.bool()?;
        let flip_y = r.bool()?;
        let point_size = r.bool()?;
        let count = r.u32()? as usize;
        if count > vk::MAX_SPEC_CONSTANTS {
            return Err("pso manifest: too many Vulkan specialization constants".into());
        }
        let mut specialization = Vec::with_capacity(count);
        for _ in 0..count {
            specialization.push((r.u32()?, r.u32()?));
        }
        let s = Self {
            spirv_hash,
            entry,
            specialization,
            optimize,
            flip_y,
            point_size,
        };
        s.options()?;
        Ok(s)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VulkanVertexBinding {
    pub binding: u32,
    pub stride: u32,
    pub per_instance: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VulkanVertexAttr {
    pub location: u32,
    pub binding: u32,
    pub format: u32,
    pub offset: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VulkanBlendAttachment {
    pub enable: bool,
    pub src_color: u32,
    pub dst_color: u32,
    pub color_op: u32,
    pub src_alpha: u32,
    pub dst_alpha: u32,
    pub alpha_op: u32,
    pub write_mask: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VulkanRayGroup {
    /// `0` = GENERAL, `1` = TRIANGLES_HIT_GROUP, `2` = PROCEDURAL_HIT_GROUP.
    pub ty: u32,
    pub general: u32,
    pub closest_hit: u32,
    pub any_hit: u32,
    pub intersection: u32,
}

/// One raygen-rooted execution plan matching `dxil-metal`'s `program::ray::translate_groups`.
pub struct RayPassPlan {
    pub raygen_group: u32,
    /// Indices into `VulkanRecipe::RayTracing::stages` (compacted, raygen at index 0).
    pub stage_indices: Vec<usize>,
    pub groups: vk_ray::Groups,
    /// Fixed SBT record slots in `program::ray` order `[raygen, miss..., hit..., callable...]`:
    /// `(region_kind: 0=rgen, 1=miss, 2=hit, 3=callable, slot_in_region)`.
    pub record_slots: Vec<(u8, u32)>,
}

const SHADER_UNUSED: u32 = !0u32;
const EM_VERTEX: u32 = 0;
const EM_TESS_CONTROL: u32 = 1;
const EM_TESS_EVAL: u32 = 2;
const EM_GEOMETRY: u32 = 3;
const EM_FRAGMENT: u32 = 4;
const EM_MESH: u32 = 5365;
const EM_RAYGEN: u32 = 5313;
const EM_MISS: u32 = 5317;
const EM_CALLABLE: u32 = 5318;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VulkanRecipe {
    Compute {
        compute: VulkanStageRef,
    },
    Graphics {
        vertex: VulkanStageRef,
        fragment: Option<VulkanStageRef>,
        /// `1` = Point, `2` = Line, `3` = Triangle (`MTLPrimitiveTopologyClass`).
        topology_class: u8,
        sample_count: u8,
        color_formats: Vec<u32>,
        blend: Vec<VulkanBlendAttachment>,
        depth_format: u32,
        stencil_format: u32,
        vertex_bindings: Vec<VulkanVertexBinding>,
        vertex_attrs: Vec<VulkanVertexAttr>,
        alpha_to_coverage: bool,
        rasterizer_discard: bool,
    },
    Mesh {
        task: Option<VulkanStageRef>,
        mesh: VulkanStageRef,
        fragment: Option<VulkanStageRef>,
        sample_count: u8,
        color_formats: Vec<u32>,
        blend: Vec<VulkanBlendAttachment>,
        depth_format: u32,
        stencil_format: u32,
        alpha_to_coverage: bool,
        rasterizer_discard: bool,
    },
    Geometry {
        vertex: VulkanStageRef,
        geometry: VulkanStageRef,
        fragment: Option<VulkanStageRef>,
        topology_class: u8,
        sample_count: u8,
        color_formats: Vec<u32>,
        blend: Vec<VulkanBlendAttachment>,
        depth_format: u32,
        stencil_format: u32,
        vertex_bindings: Vec<VulkanVertexBinding>,
        vertex_attrs: Vec<VulkanVertexAttr>,
        alpha_to_coverage: bool,
        rasterizer_discard: bool,
    },
    Tessellation {
        vertex: VulkanStageRef,
        control: VulkanStageRef,
        evaluation: VulkanStageRef,
        fragment: Option<VulkanStageRef>,
        patch_control_points: u32,
        sample_count: u8,
        color_formats: Vec<u32>,
        blend: Vec<VulkanBlendAttachment>,
        depth_format: u32,
        stencil_format: u32,
        vertex_bindings: Vec<VulkanVertexBinding>,
        vertex_attrs: Vec<VulkanVertexAttr>,
        alpha_to_coverage: bool,
        rasterizer_discard: bool,
    },
    TessellationGeometry {
        vertex: VulkanStageRef,
        control: VulkanStageRef,
        evaluation: VulkanStageRef,
        geometry: VulkanStageRef,
        fragment: Option<VulkanStageRef>,
        patch_control_points: u32,
        sample_count: u8,
        color_formats: Vec<u32>,
        blend: Vec<VulkanBlendAttachment>,
        depth_format: u32,
        stencil_format: u32,
        vertex_bindings: Vec<VulkanVertexBinding>,
        vertex_attrs: Vec<VulkanVertexAttr>,
        alpha_to_coverage: bool,
        rasterizer_discard: bool,
    },
    RayTracing {
        /// `(spirv::ExecutionModel as u32, VulkanStageRef)`.
        stages: Vec<(u32, VulkanStageRef)>,
        groups: Vec<VulkanRayGroup>,
        max_recursion_depth: u32,
    },
}

fn hash_stage_ref(h: &mut KeyHasher, model: u32, s: &VulkanStageRef) {
    h.u32(model)
        .u128(s.spirv_hash)
        .bytes(s.entry.as_bytes())
        .u32(s.specialization.len() as u32);
    for &(id, bits) in &s.specialization {
        h.u32(id).u32(bits);
    }
}

/// `PORT_VULKAN_SEALED_STATS`: build the instrumented statistics programs into sealed
/// bundles, and report `pipelineStatisticsQuery` when playing one back. Set it in the game
/// manifest so that both the build and the player see it.
pub fn sealed_statistics() -> bool {
    std::env::var("PORT_VULKAN_SEALED_STATS").is_ok_and(|v| {
        !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "no" | "off"
        )
    })
}

/// A program that counts what Metal has no statistics counter for. The renderer compiles
/// one when a query first needs it. A sealed bundle must already contain it.
#[derive(Clone, Copy, Debug)]
pub enum VulkanStatistics<'a> {
    Fragment(&'a VulkanStageRef),
    Mesh(&'a VulkanStageRef),
    /// The vertex stage as a compute kernel, for clipping statistics.
    Vertex(&'a VulkanStageRef),
    Geometry {
        vertex: Option<&'a VulkanStageRef>,
        geometry: &'a VulkanStageRef,
        fragment: &'a VulkanStageRef,
    },
}

impl<'a> VulkanStatistics<'a> {
    fn stages(&self) -> Vec<(u32, &'a VulkanStageRef)> {
        match *self {
            Self::Fragment(s) => vec![(EM_FRAGMENT, s)],
            Self::Mesh(s) => vec![(EM_MESH, s)],
            Self::Vertex(s) => vec![(EM_VERTEX, s)],
            Self::Geometry {
                vertex,
                geometry,
                fragment,
            } => vertex
                .map(|v| (EM_VERTEX, v))
                .into_iter()
                .chain([(EM_GEOMETRY, geometry), (EM_FRAGMENT, fragment)])
                .collect(),
        }
    }

    pub fn kind(&self) -> vk::VulkanProgramKind {
        match self {
            Self::Fragment(_) => vk::VulkanProgramKind::FragmentStats,
            Self::Mesh(_) => vk::VulkanProgramKind::MeshStats,
            Self::Vertex(_) => vk::VulkanProgramKind::TessVertex,
            Self::Geometry { .. } => vk::VulkanProgramKind::GeometryStats,
        }
    }

    fn request_hash(&self) -> u128 {
        if let Self::Vertex(v) = self {
            return VulkanRecipe::tess_vs_request_hash(v);
        }
        let mut h = KeyHasher::new("port-factory/vk-statistics/v1");
        for (model, s) in self.stages() {
            hash_stage_ref(&mut h, model, s);
        }
        h.finish()
    }

    pub fn artifact_key(&self, namespace: &str) -> u128 {
        vk::program_key(namespace, self.kind(), self.request_hash())
    }

    pub fn validate(&self, shader: &CompiledShader) -> Result<(), String> {
        let m = vk::validate_program_artifact(shader).map_err(|e| e.to_string())?;
        if m.kind != self.kind() || m.request_hash != self.request_hash() {
            return Err("Vulkan statistics artifact mismatch".into());
        }
        Ok(())
    }

    pub fn compile(
        &self,
        pipe: &ShaderPipeline,
        mut read: impl FnMut(u128) -> Result<Vec<u8>, String>,
    ) -> Result<Arc<CompiledShader>, String> {
        let stages = self.stages();
        let blobs: Vec<Vec<u8>> = stages
            .iter()
            .map(|(_, s)| read(s.spirv_hash))
            .collect::<Result<_, _>>()?;
        let inputs: Vec<_> = stages
            .iter()
            .zip(&blobs)
            .map(|(&(model, s), spirv)| vk::ProgramStageInput {
                spirv,
                model,
                entry: &s.entry,
                specialization: &s.specialization,
            })
            .collect();
        pipe.compile_vulkan_program(self.kind(), self.request_hash(), &inputs, None)
            .map_err(|e| e.to_string())
    }
}

fn model_to_stage(model: u32) -> ShaderStage {
    match model {
        EM_VERTEX => ShaderStage::Vertex,
        EM_TESS_CONTROL => ShaderStage::Hull,
        EM_TESS_EVAL => ShaderStage::Domain,
        EM_GEOMETRY => ShaderStage::Geometry,
        EM_FRAGMENT => ShaderStage::Fragment,
        5313 => ShaderStage::RayGeneration,
        5314 => ShaderStage::Intersection,
        5315 => ShaderStage::AnyHit,
        5316 => ShaderStage::ClosestHit,
        5317 => ShaderStage::Miss,
        5318 => ShaderStage::Callable,
        _ => ShaderStage::Invalid,
    }
}

impl VulkanRecipe {
    pub fn is_compute(&self) -> bool {
        matches!(self, Self::Compute { .. } | Self::RayTracing { .. })
    }

    pub fn is_linked_program(&self) -> bool {
        matches!(
            self,
            Self::Geometry { .. }
                | Self::Tessellation { .. }
                | Self::TessellationGeometry { .. }
                | Self::RayTracing { .. }
        )
    }

    pub fn ray_passes(&self) -> Result<Vec<RayPassPlan>, String> {
        let Self::RayTracing { stages, groups, .. } = self else {
            return Err("not a RayTracing VulkanRecipe".into());
        };
        let mut rgen_groups: Vec<(u32, usize)> = Vec::new();
        let mut miss_groups: Vec<(u32, usize)> = Vec::new();
        let mut call_groups: Vec<(u32, usize)> = Vec::new();
        let mut hit_groups: Vec<(u32, VulkanRayGroup)> = Vec::new();
        for (gi, g) in groups.iter().enumerate() {
            match g.ty {
                0 => {
                    let si = g.general as usize;
                    let (model, _) = stages
                        .get(si)
                        .ok_or_else(|| format!("ray group {gi} general stage out of bounds"))?;
                    match *model {
                        EM_RAYGEN => rgen_groups.push((gi as u32, si)),
                        EM_MISS => miss_groups.push((miss_groups.len() as u32, si)),
                        EM_CALLABLE => call_groups.push((call_groups.len() as u32, si)),
                        other => {
                            return Err(format!("ray group {gi} unexpected general model {other}"))
                        }
                    }
                }
                1 | 2 => hit_groups.push((hit_groups.len() as u32, *g)),
                other => return Err(format!("unknown ray group type {other}")),
            }
        }
        if rgen_groups.is_empty() {
            return Err("ray tracing pipeline has no ray generation group".into());
        }
        let mut plans = Vec::with_capacity(rgen_groups.len());
        for (rg_idx, rg_stage) in rgen_groups {
            let mut remap: BTreeMap<usize, usize> = BTreeMap::new();
            let mut compact: Vec<usize> = vec![rg_stage];
            remap.insert(rg_stage, 0);
            let mut intern = |si: usize| -> Result<usize, String> {
                if si >= stages.len() {
                    return Err(format!("ray stage index {si} out of bounds"));
                }
                if let Some(&ni) = remap.get(&si) {
                    return Ok(ni);
                }
                let ni = compact.len();
                compact.push(si);
                remap.insert(si, ni);
                Ok(ni)
            };
            let mut out_groups = vk_ray::Groups::default();
            let mut record_slots = vec![(0u8, 0u32)];
            for &(slot, si) in &miss_groups {
                out_groups.miss.push(intern(si)?);
                record_slots.push((1, slot));
            }
            for &(slot, g) in &hit_groups {
                let closest = (g.closest_hit != SHADER_UNUSED)
                    .then(|| intern(g.closest_hit as usize))
                    .transpose()?;
                let any = (g.any_hit != SHADER_UNUSED)
                    .then(|| intern(g.any_hit as usize))
                    .transpose()?;
                let intersection = (g.intersection != SHADER_UNUSED)
                    .then(|| intern(g.intersection as usize))
                    .transpose()?;
                out_groups.hit.push(vk_ray::HitGroup {
                    closest,
                    any,
                    intersection,
                });
                record_slots.push((2, slot));
            }
            for &(slot, si) in &call_groups {
                out_groups.callable.push(intern(si)?);
                record_slots.push((3, slot));
            }
            plans.push(RayPassPlan {
                raygen_group: rg_idx,
                stage_indices: compact,
                groups: out_groups,
                record_slots,
            });
        }
        Ok(plans)
    }

    pub fn stage_refs(&self) -> Vec<(ShaderStage, &VulkanStageRef)> {
        match self {
            Self::Compute { compute } => vec![(ShaderStage::Compute, compute)],
            Self::Graphics {
                vertex, fragment, ..
            } => {
                let mut v = vec![(ShaderStage::Vertex, vertex)];
                if let Some(f) = fragment {
                    v.push((ShaderStage::Fragment, f));
                }
                v
            }
            Self::Mesh {
                task,
                mesh,
                fragment,
                ..
            } => {
                let mut v = Vec::new();
                if let Some(t) = task {
                    v.push((ShaderStage::Amplification, t));
                }
                v.push((ShaderStage::Mesh, mesh));
                if let Some(f) = fragment {
                    v.push((ShaderStage::Fragment, f));
                }
                v
            }
            Self::Geometry {
                vertex,
                geometry,
                fragment,
                ..
            } => {
                let mut v = vec![
                    (ShaderStage::Vertex, vertex),
                    (ShaderStage::Geometry, geometry),
                ];
                if let Some(f) = fragment {
                    v.push((ShaderStage::Fragment, f));
                }
                v
            }
            Self::Tessellation {
                vertex,
                control,
                evaluation,
                fragment,
                ..
            } => {
                let mut v = vec![
                    (ShaderStage::Vertex, vertex),
                    (ShaderStage::Hull, control),
                    (ShaderStage::Domain, evaluation),
                ];
                if let Some(f) = fragment {
                    v.push((ShaderStage::Fragment, f));
                }
                v
            }
            Self::TessellationGeometry {
                vertex,
                control,
                evaluation,
                geometry,
                fragment,
                ..
            } => {
                let mut v = vec![
                    (ShaderStage::Vertex, vertex),
                    (ShaderStage::Hull, control),
                    (ShaderStage::Domain, evaluation),
                    (ShaderStage::Geometry, geometry),
                ];
                if let Some(f) = fragment {
                    v.push((ShaderStage::Fragment, f));
                }
                v
            }
            Self::RayTracing { stages, .. } => stages
                .iter()
                .map(|(m, s)| (model_to_stage(*m), s))
                .collect(),
        }
    }

    pub fn entries(&self) -> Vec<ManifestEntry> {
        match self {
            Self::Compute { .. } | Self::Graphics { .. } | Self::Mesh { .. } => self
                .stage_refs()
                .into_iter()
                .filter_map(|(st, r)| r.entry(st).ok())
                .collect(),
            Self::Tessellation { fragment, .. } => fragment
                .as_ref()
                .and_then(|f| f.entry(ShaderStage::Fragment).ok())
                .into_iter()
                .collect(),
            Self::Geometry { .. } | Self::TessellationGeometry { .. } | Self::RayTracing { .. } => {
                Vec::new()
            }
        }
    }

    fn geom_request_hash(
        vertex: &VulkanStageRef,
        geometry: &VulkanStageRef,
        fragment: Option<&VulkanStageRef>,
    ) -> u128 {
        let mut h = KeyHasher::new("port-factory/vk-geom/v1");
        hash_stage_ref(&mut h, EM_VERTEX, vertex);
        hash_stage_ref(&mut h, EM_GEOMETRY, geometry);
        if let Some(f) = fragment {
            h.u32(1);
            hash_stage_ref(&mut h, EM_FRAGMENT, f);
        } else {
            h.u32(0);
        }
        h.finish()
    }

    fn tess_vs_request_hash(vertex: &VulkanStageRef) -> u128 {
        let mut h = KeyHasher::new("port-factory/vk-tess-vs/v2");
        hash_stage_ref(&mut h, EM_VERTEX, vertex);
        h.finish()
    }

    fn tess_pair_request_hash(control: &VulkanStageRef, evaluation: &VulkanStageRef) -> u128 {
        let mut h = KeyHasher::new("port-factory/vk-tess/v1");
        hash_stage_ref(&mut h, EM_TESS_CONTROL, control);
        hash_stage_ref(&mut h, EM_TESS_EVAL, evaluation);
        h.finish()
    }

    /// Including the vertex stage requests its object and mesh functions as well.
    fn tess_eval_cs_request_hash(
        vertex: Option<&VulkanStageRef>,
        control: &VulkanStageRef,
        evaluation: &VulkanStageRef,
    ) -> u128 {
        let mut h = KeyHasher::new("port-factory/vk-tess-eval-cs/v3");
        h.u32(u32::from(vertex.is_some()));
        if let Some(v) = vertex {
            hash_stage_ref(&mut h, EM_VERTEX, v);
        }
        hash_stage_ref(&mut h, EM_TESS_CONTROL, control);
        hash_stage_ref(&mut h, EM_TESS_EVAL, evaluation);
        h.finish()
    }

    fn geom_only_request_hash(
        geometry: &VulkanStageRef,
        fragment: Option<&VulkanStageRef>,
    ) -> u128 {
        let mut h = KeyHasher::new("port-factory/vk-geom-only/v1");
        hash_stage_ref(&mut h, EM_GEOMETRY, geometry);
        if let Some(f) = fragment {
            h.u32(1);
            hash_stage_ref(&mut h, EM_FRAGMENT, f);
        } else {
            h.u32(0);
        }
        h.finish()
    }

    fn ray_pass_request_hash(
        stages: &[(u32, VulkanStageRef)],
        pass: &RayPassPlan,
        max_depth: u32,
    ) -> u128 {
        let mut h = KeyHasher::new("port-factory/vk-ray/v2");
        h.u32(pass.stage_indices.len() as u32);
        for &si in &pass.stage_indices {
            let (m, s) = &stages[si];
            hash_stage_ref(&mut h, *m, s);
        }
        h.u32(pass.groups.miss.len() as u32);
        for &i in &pass.groups.miss {
            h.u32(i as u32);
        }
        h.u32(pass.groups.hit.len() as u32);
        for g in &pass.groups.hit {
            h.u32(g.closest.map_or(SHADER_UNUSED, |v| v as u32));
            h.u32(g.any.map_or(SHADER_UNUSED, |v| v as u32));
            h.u32(g.intersection.map_or(SHADER_UNUSED, |v| v as u32));
        }
        h.u32(pass.groups.callable.len() as u32);
        for &i in &pass.groups.callable {
            h.u32(i as u32);
        }
        h.u32(max_depth);
        h.finish()
    }

    /// True when a sealed bundle needs more than this recipe's separate stages: a linked
    /// program, or its statistics programs when the bundle includes those.
    pub fn needs_program_replay(&self, statistics: bool) -> bool {
        self.is_linked_program() || (statistics && !self.statistics().is_empty())
    }

    /// Every statistics program a draw with this pipeline can need.
    pub fn statistics(&self) -> Vec<VulkanStatistics<'_>> {
        use VulkanStatistics as S;
        match self {
            Self::Compute { .. } | Self::RayTracing { .. } => vec![],
            Self::Graphics {
                vertex, fragment, ..
            } => std::iter::once(S::Vertex(vertex))
                .chain(fragment.as_ref().map(S::Fragment))
                .collect(),
            Self::Mesh { mesh, fragment, .. } => std::iter::once(S::Mesh(mesh))
                .chain(fragment.as_ref().map(S::Fragment))
                .collect(),
            Self::Tessellation { fragment, .. } => fragment.iter().map(S::Fragment).collect(),
            Self::Geometry {
                vertex,
                geometry,
                fragment,
                ..
            } => fragment
                .iter()
                .map(|fragment| S::Geometry {
                    vertex: Some(vertex),
                    geometry,
                    fragment,
                })
                .collect(),
            Self::TessellationGeometry {
                geometry, fragment, ..
            } => fragment
                .iter()
                .map(|fragment| S::Geometry {
                    vertex: None,
                    geometry,
                    fragment,
                })
                .collect(),
        }
    }

    /// [`Self::compile`] for a sealed bundle. With [`sealed_statistics`] this also builds
    /// the statistics programs. Shaders that cannot be instrumented are reported, and
    /// their pipelines then fail only a draw inside such a query.
    pub fn compile_for_bundle(
        &self,
        pipe: &ShaderPipeline,
        mut read: impl FnMut(u128) -> Result<Vec<u8>, String>,
    ) -> Result<Vec<Arc<CompiledShader>>, String> {
        let stages = self.compile(pipe, &mut read)?;
        if sealed_statistics() && !crate::cache::source_compilation_disabled() {
            for s in self.statistics() {
                if let Err(e) = s.compile(pipe, &mut read) {
                    log::warn!(target: "shaders", "no {} program for this bundle: {e}", s.kind().as_str());
                }
            }
        }
        Ok(stages)
    }

    pub fn artifact_keys(&self, namespace: &str) -> Result<Vec<u128>, String> {
        match self {
            Self::Compute { .. } | Self::Graphics { .. } | Self::Mesh { .. } => self
                .stage_refs()
                .into_iter()
                .map(|(st, sref)| {
                    let opts = sref.options()?;
                    Ok(vk::request_key(namespace, sref.spirv_hash, st, &opts))
                })
                .collect(),
            Self::Geometry {
                vertex,
                geometry,
                fragment,
                ..
            } => Ok(vec![vk::program_key(
                namespace,
                vk::VulkanProgramKind::Geometry,
                Self::geom_request_hash(vertex, geometry, fragment.as_ref()),
            )]),
            Self::Tessellation {
                vertex,
                control,
                evaluation,
                fragment,
                ..
            } => {
                let mut keys = vec![
                    vk::program_key(
                        namespace,
                        vk::VulkanProgramKind::TessVertex,
                        Self::tess_vs_request_hash(vertex),
                    ),
                    vk::program_key(
                        namespace,
                        vk::VulkanProgramKind::Tessellation,
                        Self::tess_pair_request_hash(control, evaluation),
                    ),
                    vk::program_key(
                        namespace,
                        vk::VulkanProgramKind::TessEvalCompute,
                        Self::tess_eval_cs_request_hash(Some(vertex), control, evaluation),
                    ),
                ];
                if let Some(f) = fragment {
                    let opts = f.options()?;
                    keys.push(vk::request_key(
                        namespace,
                        f.spirv_hash,
                        ShaderStage::Fragment,
                        &opts,
                    ));
                }
                Ok(keys)
            }
            Self::TessellationGeometry {
                vertex,
                control,
                evaluation,
                geometry,
                fragment,
                ..
            } => Ok(vec![
                vk::program_key(
                    namespace,
                    vk::VulkanProgramKind::TessVertex,
                    Self::tess_vs_request_hash(vertex),
                ),
                vk::program_key(
                    namespace,
                    vk::VulkanProgramKind::Tessellation,
                    Self::tess_pair_request_hash(control, evaluation),
                ),
                vk::program_key(
                    namespace,
                    vk::VulkanProgramKind::TessEvalCompute,
                    Self::tess_eval_cs_request_hash(None, control, evaluation),
                ),
                vk::program_key(
                    namespace,
                    vk::VulkanProgramKind::Geometry,
                    Self::geom_only_request_hash(geometry, fragment.as_ref()),
                ),
            ]),
            Self::RayTracing {
                stages,
                max_recursion_depth,
                ..
            } => {
                let passes = self.ray_passes()?;
                Ok(passes
                    .iter()
                    .map(|p| {
                        vk::program_key(
                            namespace,
                            vk::VulkanProgramKind::RayTracing,
                            Self::ray_pass_request_hash(stages, p, *max_recursion_depth),
                        )
                    })
                    .collect())
            }
        }
    }

    pub fn validate_prepared(&self, stages: &[&CompiledShader]) -> Result<(), String> {
        let check_prog = |shader: &CompiledShader, kind: vk::VulkanProgramKind, req: u128| {
            let m = vk::validate_program_artifact(shader).map_err(|e| e.to_string())?;
            if m.kind != kind || m.request_hash != req {
                return Err(format!("Vulkan program {} artifact mismatch", kind.as_str()));
            }
            Ok(())
        };
        let check_single = |shader: &CompiledShader, expected: ShaderStage, sref: &VulkanStageRef| {
            let meta = vk::validate_artifact(shader).map_err(|e| e.to_string())?;
            let opts = sref.options()?;
            if shader.stage != expected
                || meta.original_hash != sref.spirv_hash
                || meta.entry != opts.entry
                || meta.flags != opts.flags()
                || meta.specialization != opts.specialization
            {
                return Err(format!(
                    "Vulkan recipe {expected:?} stage disagrees with compiled artifact"
                ));
            }
            Ok(())
        };
        match self {
            Self::Compute { .. } | Self::Graphics { .. } | Self::Mesh { .. } => {
                let refs = self.stage_refs();
                if refs.len() != stages.len() {
                    return Err("Vulkan recipe stage count mismatch".into());
                }
                for ((expected_stage, sref), shader) in refs.into_iter().zip(stages) {
                    check_single(shader, expected_stage, sref)?;
                }
                Ok(())
            }
            Self::Geometry {
                vertex,
                geometry,
                fragment,
                ..
            } => {
                if stages.len() != 1 {
                    return Err("Vulkan geometry recipe expects 1 program artifact".into());
                }
                check_prog(
                    stages[0],
                    vk::VulkanProgramKind::Geometry,
                    Self::geom_request_hash(vertex, geometry, fragment.as_ref()),
                )
            }
            Self::Tessellation {
                vertex,
                control,
                evaluation,
                fragment,
                ..
            } => {
                let want = 3 + usize::from(fragment.is_some());
                if stages.len() != want {
                    return Err("Vulkan tessellation recipe artifact count mismatch".into());
                }
                check_prog(
                    stages[0],
                    vk::VulkanProgramKind::TessVertex,
                    Self::tess_vs_request_hash(vertex),
                )?;
                check_prog(
                    stages[1],
                    vk::VulkanProgramKind::Tessellation,
                    Self::tess_pair_request_hash(control, evaluation),
                )?;
                check_prog(
                    stages[2],
                    vk::VulkanProgramKind::TessEvalCompute,
                    Self::tess_eval_cs_request_hash(Some(vertex), control, evaluation),
                )?;
                if let Some(f) = fragment {
                    check_single(stages[3], ShaderStage::Fragment, f)?;
                }
                Ok(())
            }
            Self::TessellationGeometry {
                vertex,
                control,
                evaluation,
                geometry,
                fragment,
                ..
            } => {
                if stages.len() != 4 {
                    return Err(
                        "Vulkan tessellation+geometry recipe expects 4 program artifacts".into(),
                    );
                }
                check_prog(
                    stages[0],
                    vk::VulkanProgramKind::TessVertex,
                    Self::tess_vs_request_hash(vertex),
                )?;
                check_prog(
                    stages[1],
                    vk::VulkanProgramKind::Tessellation,
                    Self::tess_pair_request_hash(control, evaluation),
                )?;
                check_prog(
                    stages[2],
                    vk::VulkanProgramKind::TessEvalCompute,
                    Self::tess_eval_cs_request_hash(None, control, evaluation),
                )?;
                check_prog(
                    stages[3],
                    vk::VulkanProgramKind::Geometry,
                    Self::geom_only_request_hash(geometry, fragment.as_ref()),
                )
            }
            Self::RayTracing {
                stages: st,
                max_recursion_depth,
                ..
            } => {
                let passes = self.ray_passes()?;
                if stages.len() != passes.len() {
                    return Err("Vulkan ray tracing recipe artifact count mismatch".into());
                }
                for (shader, pass) in stages.iter().zip(&passes) {
                    check_prog(
                        shader,
                        vk::VulkanProgramKind::RayTracing,
                        Self::ray_pass_request_hash(st, pass, *max_recursion_depth),
                    )?;
                }
                Ok(())
            }
        }
    }

    pub fn compile(
        &self,
        pipe: &ShaderPipeline,
        mut read: impl FnMut(u128) -> Result<Vec<u8>, String>,
    ) -> Result<Vec<Arc<CompiledShader>>, String> {
        let mut out = Vec::new();
        match self {
            Self::Compute { .. } | Self::Graphics { .. } | Self::Mesh { .. } => {
                for (stage, sref) in self.stage_refs() {
                    let bytes = read(sref.spirv_hash)?;
                    let opts = sref.options()?;
                    out.push(
                        pipe.compile_vulkan(&bytes, stage, &opts)
                            .map_err(|e| e.to_string())?,
                    );
                }
            }
            Self::Geometry {
                vertex,
                geometry,
                fragment,
                ..
            } => {
                let vb = read(vertex.spirv_hash)?;
                let gb = read(geometry.spirv_hash)?;
                let fb = fragment.as_ref().map(|f| read(f.spirv_hash)).transpose()?;
                let mut inputs = vec![
                    vk::ProgramStageInput {
                        spirv: &vb,
                        model: EM_VERTEX,
                        entry: &vertex.entry,
                        specialization: &vertex.specialization,
                    },
                    vk::ProgramStageInput {
                        spirv: &gb,
                        model: EM_GEOMETRY,
                        entry: &geometry.entry,
                        specialization: &geometry.specialization,
                    },
                ];
                if let (Some(f), Some(ref b)) = (fragment.as_ref(), &fb) {
                    inputs.push(vk::ProgramStageInput {
                        spirv: b,
                        model: EM_FRAGMENT,
                        entry: &f.entry,
                        specialization: &f.specialization,
                    });
                }
                let req = Self::geom_request_hash(vertex, geometry, fragment.as_ref());
                out.push(
                    pipe.compile_vulkan_program(
                        vk::VulkanProgramKind::Geometry,
                        req,
                        &inputs,
                        None,
                    )
                    .map_err(|e| e.to_string())?,
                );
            }
            Self::Tessellation {
                vertex,
                control,
                evaluation,
                fragment,
                ..
            } => {
                let vb = read(vertex.spirv_hash)?;
                let cb = read(control.spirv_hash)?;
                let eb = read(evaluation.spirv_hash)?;
                out.push(
                    pipe.compile_vulkan_program(
                        vk::VulkanProgramKind::TessVertex,
                        Self::tess_vs_request_hash(vertex),
                        &[vk::ProgramStageInput {
                            spirv: &vb,
                            model: EM_VERTEX,
                            entry: &vertex.entry,
                            specialization: &vertex.specialization,
                        }],
                        None,
                    )
                    .map_err(|e| e.to_string())?,
                );
                let pair = [
                    vk::ProgramStageInput {
                        spirv: &cb,
                        model: EM_TESS_CONTROL,
                        entry: &control.entry,
                        specialization: &control.specialization,
                    },
                    vk::ProgramStageInput {
                        spirv: &eb,
                        model: EM_TESS_EVAL,
                        entry: &evaluation.entry,
                        specialization: &evaluation.specialization,
                    },
                ];
                let with_vertex = [
                    vk::ProgramStageInput {
                        spirv: &vb,
                        model: EM_VERTEX,
                        entry: &vertex.entry,
                        specialization: &vertex.specialization,
                    },
                    pair[0],
                    pair[1],
                ];
                out.push(
                    pipe.compile_vulkan_program(
                        vk::VulkanProgramKind::Tessellation,
                        Self::tess_pair_request_hash(control, evaluation),
                        &pair,
                        None,
                    )
                    .map_err(|e| e.to_string())?,
                );
                out.push(
                    pipe.compile_vulkan_program(
                        vk::VulkanProgramKind::TessEvalCompute,
                        Self::tess_eval_cs_request_hash(Some(vertex), control, evaluation),
                        &with_vertex,
                        None,
                    )
                    .map_err(|e| e.to_string())?,
                );
                if let Some(f) = fragment {
                    let fb = read(f.spirv_hash)?;
                    let opts = f.options()?;
                    out.push(
                        pipe.compile_vulkan(&fb, ShaderStage::Fragment, &opts)
                            .map_err(|e| e.to_string())?,
                    );
                }
            }
            Self::TessellationGeometry {
                vertex,
                control,
                evaluation,
                geometry,
                fragment,
                ..
            } => {
                let vb = read(vertex.spirv_hash)?;
                let cb = read(control.spirv_hash)?;
                let eb = read(evaluation.spirv_hash)?;
                let gb = read(geometry.spirv_hash)?;
                let fb = fragment.as_ref().map(|f| read(f.spirv_hash)).transpose()?;
                out.push(
                    pipe.compile_vulkan_program(
                        vk::VulkanProgramKind::TessVertex,
                        Self::tess_vs_request_hash(vertex),
                        &[vk::ProgramStageInput {
                            spirv: &vb,
                            model: EM_VERTEX,
                            entry: &vertex.entry,
                            specialization: &vertex.specialization,
                        }],
                        None,
                    )
                    .map_err(|e| e.to_string())?,
                );
                let pair = [
                    vk::ProgramStageInput {
                        spirv: &cb,
                        model: EM_TESS_CONTROL,
                        entry: &control.entry,
                        specialization: &control.specialization,
                    },
                    vk::ProgramStageInput {
                        spirv: &eb,
                        model: EM_TESS_EVAL,
                        entry: &evaluation.entry,
                        specialization: &evaluation.specialization,
                    },
                ];
                out.push(
                    pipe.compile_vulkan_program(
                        vk::VulkanProgramKind::Tessellation,
                        Self::tess_pair_request_hash(control, evaluation),
                        &pair,
                        None,
                    )
                    .map_err(|e| e.to_string())?,
                );
                out.push(
                    pipe.compile_vulkan_program(
                        vk::VulkanProgramKind::TessEvalCompute,
                        Self::tess_eval_cs_request_hash(None, control, evaluation),
                        &pair,
                        None,
                    )
                    .map_err(|e| e.to_string())?,
                );
                let mut g_inputs = vec![vk::ProgramStageInput {
                    spirv: &gb,
                    model: EM_GEOMETRY,
                    entry: &geometry.entry,
                    specialization: &geometry.specialization,
                }];
                if let (Some(f), Some(ref b)) = (fragment.as_ref(), &fb) {
                    g_inputs.push(vk::ProgramStageInput {
                        spirv: b,
                        model: EM_FRAGMENT,
                        entry: &f.entry,
                        specialization: &f.specialization,
                    });
                }
                out.push(
                    pipe.compile_vulkan_program(
                        vk::VulkanProgramKind::Geometry,
                        Self::geom_only_request_hash(geometry, fragment.as_ref()),
                        &g_inputs,
                        None,
                    )
                    .map_err(|e| e.to_string())?,
                );
            }
            Self::RayTracing {
                stages,
                max_recursion_depth,
                ..
            } => {
                let passes = self.ray_passes()?;
                let blobs: Vec<Vec<u8>> = stages
                    .iter()
                    .map(|(_, s)| read(s.spirv_hash))
                    .collect::<Result<_, _>>()?;
                for pass in &passes {
                    let inputs: Vec<vk::ProgramStageInput<'_>> = pass
                        .stage_indices
                        .iter()
                        .map(|&si| {
                            let (m, s) = &stages[si];
                            vk::ProgramStageInput {
                                spirv: &blobs[si],
                                model: *m,
                                entry: &s.entry,
                                specialization: &s.specialization,
                            }
                        })
                        .collect();
                    let req = Self::ray_pass_request_hash(stages, pass, *max_recursion_depth);
                    out.push(
                        pipe.compile_vulkan_ray_program(
                            req,
                            &inputs,
                            &pass.groups,
                            *max_recursion_depth,
                        )
                        .map_err(|e| e.to_string())?,
                    );
                }
            }
        }
        self.validate_prepared(&out.iter().map(AsRef::as_ref).collect::<Vec<_>>())?;
        Ok(out)
    }

    pub(super) fn encode(&self, w: &mut BinWriter) {
        w.u8(1); // recipe ABI version
        match self {
            Self::Compute { compute } => {
                w.u8(1);
                compute.encode(w);
            }
            Self::Graphics {
                vertex,
                fragment,
                topology_class,
                sample_count,
                color_formats,
                blend,
                depth_format,
                stencil_format,
                vertex_bindings,
                vertex_attrs,
                alpha_to_coverage,
                rasterizer_discard,
            } => {
                w.u8(2);
                vertex.encode(w);
                w.bool(fragment.is_some());
                if let Some(f) = fragment {
                    f.encode(w);
                }
                w.u8(*topology_class)
                    .u8(*sample_count)
                    .u32_slice(color_formats)
                    .u32(blend.len() as u32);
                for b in blend {
                    w.bool(b.enable)
                        .u32(b.src_color)
                        .u32(b.dst_color)
                        .u32(b.color_op)
                        .u32(b.src_alpha)
                        .u32(b.dst_alpha)
                        .u32(b.alpha_op)
                        .u8(b.write_mask);
                }
                w.u32(*depth_format)
                    .u32(*stencil_format)
                    .u32(vertex_bindings.len() as u32);
                for vb in vertex_bindings {
                    w.u32(vb.binding).u32(vb.stride).bool(vb.per_instance);
                }
                w.u32(vertex_attrs.len() as u32);
                for va in vertex_attrs {
                    w.u32(va.location)
                        .u32(va.binding)
                        .u32(va.format)
                        .u32(va.offset);
                }
                w.bool(*alpha_to_coverage).bool(*rasterizer_discard);
            }
            Self::Mesh {
                task,
                mesh,
                fragment,
                sample_count,
                color_formats,
                blend,
                depth_format,
                stencil_format,
                alpha_to_coverage,
                rasterizer_discard,
            } => {
                w.u8(3);
                w.bool(task.is_some());
                if let Some(t) = task {
                    t.encode(w);
                }
                mesh.encode(w);
                w.bool(fragment.is_some());
                if let Some(f) = fragment {
                    f.encode(w);
                }
                w.u8(*sample_count)
                    .u32_slice(color_formats)
                    .u32(blend.len() as u32);
                for b in blend {
                    w.bool(b.enable)
                        .u32(b.src_color)
                        .u32(b.dst_color)
                        .u32(b.color_op)
                        .u32(b.src_alpha)
                        .u32(b.dst_alpha)
                        .u32(b.alpha_op)
                        .u8(b.write_mask);
                }
                w.u32(*depth_format)
                    .u32(*stencil_format)
                    .bool(*alpha_to_coverage)
                    .bool(*rasterizer_discard);
            }
            Self::Geometry {
                vertex,
                geometry,
                fragment,
                topology_class,
                sample_count,
                color_formats,
                blend,
                depth_format,
                stencil_format,
                vertex_bindings,
                vertex_attrs,
                alpha_to_coverage,
                rasterizer_discard,
            } => {
                w.u8(4);
                vertex.encode(w);
                geometry.encode(w);
                w.bool(fragment.is_some());
                if let Some(f) = fragment {
                    f.encode(w);
                }
                w.u8(*topology_class)
                    .u8(*sample_count)
                    .u32_slice(color_formats)
                    .u32(blend.len() as u32);
                for b in blend {
                    w.bool(b.enable)
                        .u32(b.src_color)
                        .u32(b.dst_color)
                        .u32(b.color_op)
                        .u32(b.src_alpha)
                        .u32(b.dst_alpha)
                        .u32(b.alpha_op)
                        .u8(b.write_mask);
                }
                w.u32(*depth_format)
                    .u32(*stencil_format)
                    .u32(vertex_bindings.len() as u32);
                for vb in vertex_bindings {
                    w.u32(vb.binding).u32(vb.stride).bool(vb.per_instance);
                }
                w.u32(vertex_attrs.len() as u32);
                for va in vertex_attrs {
                    w.u32(va.location)
                        .u32(va.binding)
                        .u32(va.format)
                        .u32(va.offset);
                }
                w.bool(*alpha_to_coverage).bool(*rasterizer_discard);
            }
            Self::Tessellation {
                vertex,
                control,
                evaluation,
                fragment,
                patch_control_points,
                sample_count,
                color_formats,
                blend,
                depth_format,
                stencil_format,
                vertex_bindings,
                vertex_attrs,
                alpha_to_coverage,
                rasterizer_discard,
            } => {
                w.u8(5);
                vertex.encode(w);
                control.encode(w);
                evaluation.encode(w);
                w.bool(fragment.is_some());
                if let Some(f) = fragment {
                    f.encode(w);
                }
                w.u32(*patch_control_points)
                    .u8(*sample_count)
                    .u32_slice(color_formats)
                    .u32(blend.len() as u32);
                for b in blend {
                    w.bool(b.enable)
                        .u32(b.src_color)
                        .u32(b.dst_color)
                        .u32(b.color_op)
                        .u32(b.src_alpha)
                        .u32(b.dst_alpha)
                        .u32(b.alpha_op)
                        .u8(b.write_mask);
                }
                w.u32(*depth_format)
                    .u32(*stencil_format)
                    .u32(vertex_bindings.len() as u32);
                for vb in vertex_bindings {
                    w.u32(vb.binding).u32(vb.stride).bool(vb.per_instance);
                }
                w.u32(vertex_attrs.len() as u32);
                for va in vertex_attrs {
                    w.u32(va.location)
                        .u32(va.binding)
                        .u32(va.format)
                        .u32(va.offset);
                }
                w.bool(*alpha_to_coverage).bool(*rasterizer_discard);
            }
            Self::RayTracing {
                stages,
                groups,
                max_recursion_depth,
            } => {
                w.u8(6).u32(stages.len() as u32);
                for (m, s) in stages {
                    w.u32(*m);
                    s.encode(w);
                }
                w.u32(groups.len() as u32);
                for g in groups {
                    w.u32(g.ty)
                        .u32(g.general)
                        .u32(g.closest_hit)
                        .u32(g.any_hit)
                        .u32(g.intersection);
                }
                w.u32(*max_recursion_depth);
            }
            Self::TessellationGeometry {
                vertex,
                control,
                evaluation,
                geometry,
                fragment,
                patch_control_points,
                sample_count,
                color_formats,
                blend,
                depth_format,
                stencil_format,
                vertex_bindings,
                vertex_attrs,
                alpha_to_coverage,
                rasterizer_discard,
            } => {
                w.u8(7);
                vertex.encode(w);
                control.encode(w);
                evaluation.encode(w);
                geometry.encode(w);
                w.bool(fragment.is_some());
                if let Some(f) = fragment {
                    f.encode(w);
                }
                w.u32(*patch_control_points)
                    .u8(*sample_count)
                    .u32_slice(color_formats)
                    .u32(blend.len() as u32);
                for b in blend {
                    w.bool(b.enable)
                        .u32(b.src_color)
                        .u32(b.dst_color)
                        .u32(b.color_op)
                        .u32(b.src_alpha)
                        .u32(b.dst_alpha)
                        .u32(b.alpha_op)
                        .u8(b.write_mask);
                }
                w.u32(*depth_format)
                    .u32(*stencil_format)
                    .u32(vertex_bindings.len() as u32);
                for vb in vertex_bindings {
                    w.u32(vb.binding).u32(vb.stride).bool(vb.per_instance);
                }
                w.u32(vertex_attrs.len() as u32);
                for va in vertex_attrs {
                    w.u32(va.location)
                        .u32(va.binding)
                        .u32(va.format)
                        .u32(va.offset);
                }
                w.bool(*alpha_to_coverage).bool(*rasterizer_discard);
            }
        }
    }

    pub(super) fn decode(r: &mut BinReader<'_>) -> Result<Self, String> {
        let ver = r.u8()?;
        if ver != 1 {
            return Err(format!("pso manifest: unsupported Vulkan recipe version {ver}"));
        }
        match r.u8()? {
            1 => Ok(Self::Compute {
                compute: VulkanStageRef::decode(r)?,
            }),
            2 => {
                let vertex = VulkanStageRef::decode(r)?;
                let fragment = if r.bool()? {
                    Some(VulkanStageRef::decode(r)?)
                } else {
                    None
                };
                let topology_class = r.u8()?;
                let sample_count = r.u8()?;
                let color_formats = r.u32_vec(8)?;
                let blend_len = r.u32()? as usize;
                if blend_len > 8 {
                    return Err("pso manifest: too many Vulkan blend attachments".into());
                }
                let mut blend = Vec::with_capacity(blend_len);
                for _ in 0..blend_len {
                    blend.push(VulkanBlendAttachment {
                        enable: r.bool()?,
                        src_color: r.u32()?,
                        dst_color: r.u32()?,
                        color_op: r.u32()?,
                        src_alpha: r.u32()?,
                        dst_alpha: r.u32()?,
                        alpha_op: r.u32()?,
                        write_mask: r.u8()?,
                    });
                }
                let depth_format = r.u32()?;
                let stencil_format = r.u32()?;
                let vb_len = r.u32()? as usize;
                if vb_len > 32 {
                    return Err("pso manifest: too many Vulkan vertex bindings".into());
                }
                let mut vertex_bindings = Vec::with_capacity(vb_len);
                for _ in 0..vb_len {
                    vertex_bindings.push(VulkanVertexBinding {
                        binding: r.u32()?,
                        stride: r.u32()?,
                        per_instance: r.bool()?,
                    });
                }
                let va_len = r.u32()? as usize;
                if va_len > 32 {
                    return Err("pso manifest: too many Vulkan vertex attributes".into());
                }
                let mut vertex_attrs = Vec::with_capacity(va_len);
                for _ in 0..va_len {
                    vertex_attrs.push(VulkanVertexAttr {
                        location: r.u32()?,
                        binding: r.u32()?,
                        format: r.u32()?,
                        offset: r.u32()?,
                    });
                }
                let alpha_to_coverage = r.bool()?;
                let rasterizer_discard = r.bool()?;
                Ok(Self::Graphics {
                    vertex,
                    fragment,
                    topology_class,
                    sample_count,
                    color_formats,
                    blend,
                    depth_format,
                    stencil_format,
                    vertex_bindings,
                    vertex_attrs,
                    alpha_to_coverage,
                    rasterizer_discard,
                })
            }
            3 => {
                let task = if r.bool()? {
                    Some(VulkanStageRef::decode(r)?)
                } else {
                    None
                };
                let mesh = VulkanStageRef::decode(r)?;
                let fragment = if r.bool()? {
                    Some(VulkanStageRef::decode(r)?)
                } else {
                    None
                };
                let sample_count = r.u8()?;
                let color_formats = r.u32_vec(8)?;
                let blend_len = r.u32()? as usize;
                if blend_len > 8 {
                    return Err("pso manifest: too many Vulkan blend attachments".into());
                }
                let mut blend = Vec::with_capacity(blend_len);
                for _ in 0..blend_len {
                    blend.push(VulkanBlendAttachment {
                        enable: r.bool()?,
                        src_color: r.u32()?,
                        dst_color: r.u32()?,
                        color_op: r.u32()?,
                        src_alpha: r.u32()?,
                        dst_alpha: r.u32()?,
                        alpha_op: r.u32()?,
                        write_mask: r.u8()?,
                    });
                }
                let depth_format = r.u32()?;
                let stencil_format = r.u32()?;
                let alpha_to_coverage = r.bool()?;
                let rasterizer_discard = r.bool()?;
                Ok(Self::Mesh {
                    task,
                    mesh,
                    fragment,
                    sample_count,
                    color_formats,
                    blend,
                    depth_format,
                    stencil_format,
                    alpha_to_coverage,
                    rasterizer_discard,
                })
            }
            4 => {
                let vertex = VulkanStageRef::decode(r)?;
                let geometry = VulkanStageRef::decode(r)?;
                let fragment = if r.bool()? {
                    Some(VulkanStageRef::decode(r)?)
                } else {
                    None
                };
                let topology_class = r.u8()?;
                let sample_count = r.u8()?;
                let color_formats = r.u32_vec(8)?;
                let blend_len = r.u32()? as usize;
                if blend_len > 8 {
                    return Err("pso manifest: too many Vulkan blend attachments".into());
                }
                let mut blend = Vec::with_capacity(blend_len);
                for _ in 0..blend_len {
                    blend.push(VulkanBlendAttachment {
                        enable: r.bool()?,
                        src_color: r.u32()?,
                        dst_color: r.u32()?,
                        color_op: r.u32()?,
                        src_alpha: r.u32()?,
                        dst_alpha: r.u32()?,
                        alpha_op: r.u32()?,
                        write_mask: r.u8()?,
                    });
                }
                let depth_format = r.u32()?;
                let stencil_format = r.u32()?;
                let vb_len = r.u32()? as usize;
                if vb_len > 32 {
                    return Err("pso manifest: too many Vulkan vertex bindings".into());
                }
                let mut vertex_bindings = Vec::with_capacity(vb_len);
                for _ in 0..vb_len {
                    vertex_bindings.push(VulkanVertexBinding {
                        binding: r.u32()?,
                        stride: r.u32()?,
                        per_instance: r.bool()?,
                    });
                }
                let va_len = r.u32()? as usize;
                if va_len > 32 {
                    return Err("pso manifest: too many Vulkan vertex attributes".into());
                }
                let mut vertex_attrs = Vec::with_capacity(va_len);
                for _ in 0..va_len {
                    vertex_attrs.push(VulkanVertexAttr {
                        location: r.u32()?,
                        binding: r.u32()?,
                        format: r.u32()?,
                        offset: r.u32()?,
                    });
                }
                let alpha_to_coverage = r.bool()?;
                let rasterizer_discard = r.bool()?;
                Ok(Self::Geometry {
                    vertex,
                    geometry,
                    fragment,
                    topology_class,
                    sample_count,
                    color_formats,
                    blend,
                    depth_format,
                    stencil_format,
                    vertex_bindings,
                    vertex_attrs,
                    alpha_to_coverage,
                    rasterizer_discard,
                })
            }
            5 => {
                let vertex = VulkanStageRef::decode(r)?;
                let control = VulkanStageRef::decode(r)?;
                let evaluation = VulkanStageRef::decode(r)?;
                let fragment = if r.bool()? {
                    Some(VulkanStageRef::decode(r)?)
                } else {
                    None
                };
                let patch_control_points = r.u32()?;
                let sample_count = r.u8()?;
                let color_formats = r.u32_vec(8)?;
                let blend_len = r.u32()? as usize;
                if blend_len > 8 {
                    return Err("pso manifest: too many Vulkan blend attachments".into());
                }
                let mut blend = Vec::with_capacity(blend_len);
                for _ in 0..blend_len {
                    blend.push(VulkanBlendAttachment {
                        enable: r.bool()?,
                        src_color: r.u32()?,
                        dst_color: r.u32()?,
                        color_op: r.u32()?,
                        src_alpha: r.u32()?,
                        dst_alpha: r.u32()?,
                        alpha_op: r.u32()?,
                        write_mask: r.u8()?,
                    });
                }
                let depth_format = r.u32()?;
                let stencil_format = r.u32()?;
                let vb_len = r.u32()? as usize;
                if vb_len > 32 {
                    return Err("pso manifest: too many Vulkan vertex bindings".into());
                }
                let mut vertex_bindings = Vec::with_capacity(vb_len);
                for _ in 0..vb_len {
                    vertex_bindings.push(VulkanVertexBinding {
                        binding: r.u32()?,
                        stride: r.u32()?,
                        per_instance: r.bool()?,
                    });
                }
                let va_len = r.u32()? as usize;
                if va_len > 32 {
                    return Err("pso manifest: too many Vulkan vertex attributes".into());
                }
                let mut vertex_attrs = Vec::with_capacity(va_len);
                for _ in 0..va_len {
                    vertex_attrs.push(VulkanVertexAttr {
                        location: r.u32()?,
                        binding: r.u32()?,
                        format: r.u32()?,
                        offset: r.u32()?,
                    });
                }
                let alpha_to_coverage = r.bool()?;
                let rasterizer_discard = r.bool()?;
                Ok(Self::Tessellation {
                    vertex,
                    control,
                    evaluation,
                    fragment,
                    patch_control_points,
                    sample_count,
                    color_formats,
                    blend,
                    depth_format,
                    stencil_format,
                    vertex_bindings,
                    vertex_attrs,
                    alpha_to_coverage,
                    rasterizer_discard,
                })
            }
            6 => {
                let st_len = r.u32()? as usize;
                if st_len > 64 {
                    return Err("pso manifest: too many Vulkan ray tracing stages".into());
                }
                let mut stages = Vec::with_capacity(st_len);
                for _ in 0..st_len {
                    let m = r.u32()?;
                    stages.push((m, VulkanStageRef::decode(r)?));
                }
                let gr_len = r.u32()? as usize;
                if gr_len > 256 {
                    return Err("pso manifest: too many Vulkan ray tracing groups".into());
                }
                let mut groups = Vec::with_capacity(gr_len);
                for _ in 0..gr_len {
                    groups.push(VulkanRayGroup {
                        ty: r.u32()?,
                        general: r.u32()?,
                        closest_hit: r.u32()?,
                        any_hit: r.u32()?,
                        intersection: r.u32()?,
                    });
                }
                let max_recursion_depth = r.u32()?;
                Ok(Self::RayTracing {
                    stages,
                    groups,
                    max_recursion_depth,
                })
            }
            7 => {
                let vertex = VulkanStageRef::decode(r)?;
                let control = VulkanStageRef::decode(r)?;
                let evaluation = VulkanStageRef::decode(r)?;
                let geometry = VulkanStageRef::decode(r)?;
                let fragment = if r.bool()? {
                    Some(VulkanStageRef::decode(r)?)
                } else {
                    None
                };
                let patch_control_points = r.u32()?;
                let sample_count = r.u8()?;
                let color_formats = r.u32_vec(8)?;
                let blend_len = r.u32()? as usize;
                if blend_len > 8 {
                    return Err("pso manifest: too many Vulkan blend attachments".into());
                }
                let mut blend = Vec::with_capacity(blend_len);
                for _ in 0..blend_len {
                    blend.push(VulkanBlendAttachment {
                        enable: r.bool()?,
                        src_color: r.u32()?,
                        dst_color: r.u32()?,
                        color_op: r.u32()?,
                        src_alpha: r.u32()?,
                        dst_alpha: r.u32()?,
                        alpha_op: r.u32()?,
                        write_mask: r.u8()?,
                    });
                }
                let depth_format = r.u32()?;
                let stencil_format = r.u32()?;
                let vb_len = r.u32()? as usize;
                if vb_len > 32 {
                    return Err("pso manifest: too many Vulkan vertex bindings".into());
                }
                let mut vertex_bindings = Vec::with_capacity(vb_len);
                for _ in 0..vb_len {
                    vertex_bindings.push(VulkanVertexBinding {
                        binding: r.u32()?,
                        stride: r.u32()?,
                        per_instance: r.bool()?,
                    });
                }
                let va_len = r.u32()? as usize;
                if va_len > 32 {
                    return Err("pso manifest: too many Vulkan vertex attributes".into());
                }
                let mut vertex_attrs = Vec::with_capacity(va_len);
                for _ in 0..va_len {
                    vertex_attrs.push(VulkanVertexAttr {
                        location: r.u32()?,
                        binding: r.u32()?,
                        format: r.u32()?,
                        offset: r.u32()?,
                    });
                }
                let alpha_to_coverage = r.bool()?;
                let rasterizer_discard = r.bool()?;
                Ok(Self::TessellationGeometry {
                    vertex,
                    control,
                    evaluation,
                    geometry,
                    fragment,
                    patch_control_points,
                    sample_count,
                    color_formats,
                    blend,
                    depth_format,
                    stencil_format,
                    vertex_bindings,
                    vertex_attrs,
                    alpha_to_coverage,
                    rasterizer_discard,
                })
            }
            tag => Err(format!("pso manifest: unknown Vulkan recipe kind {tag}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pso_manifest::{decode_recipe, encode_recipe, PsoRecipe, KIND_VULKAN};

    fn wgsl(source: &str) -> Vec<u8> {
        let m = naga::front::wgsl::parse_str(source).unwrap();
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&m)
        .unwrap();
        naga::back::spv::write_vec(&m, &info, &Default::default(), None)
            .unwrap()
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect()
    }

    #[test]
    #[ignore = "requires Xcode Metal tools"]
    fn sealed_reader_finds_every_statistics_program() {
        let vs = wgsl("@vertex fn main(@location(0) p: vec4f) -> @builtin(position) vec4f { return p; }");
        let fs = wgsl("@fragment fn main() -> @location(0) vec4f { return vec4f(1.0); }");
        let stage = |spirv: &[u8], flip_y| VulkanStageRef {
            spirv_hash: crate::hash::hash128(spirv),
            entry: "main".into(),
            specialization: vec![],
            optimize: true,
            flip_y,
            point_size: false,
        };
        let recipe = VulkanRecipe::Graphics {
            vertex: stage(&vs, true),
            fragment: Some(stage(&fs, false)),
            topology_class: 3,
            sample_count: 1,
            color_formats: vec![37],
            blend: vec![],
            depth_format: 0,
            stencil_format: 0,
            vertex_bindings: vec![],
            vertex_attrs: vec![],
            alpha_to_coverage: false,
            rasterizer_discard: false,
        };
        assert!(!recipe.needs_program_replay(false) && recipe.needs_program_replay(true));
        let read = |h| {
            [&vs, &fs]
                .into_iter()
                .find(|b| crate::hash::hash128(b) == h)
                .cloned()
                .ok_or_else(|| "missing blob".to_owned())
        };
        let dir = std::env::temp_dir().join(format!("pf-vk-stats-{}", std::process::id()));
        let config = || crate::CacheConfig {
            disk_dir: Some(dir.clone()),
            ..crate::CacheConfig::memory_only()
        };
        let build = ShaderPipeline::with_backend(config(), crate::BackendKind::InProcess).unwrap();
        let built: Vec<_> = recipe
            .statistics()
            .iter()
            .map(|s| s.compile(&build, read).unwrap())
            .collect();
        assert_eq!(built.len(), 2);
        let reader = ShaderPipeline::with_backend(config(), crate::BackendKind::CacheOnly).unwrap();
        for (s, shader) in recipe.statistics().iter().zip(&built) {
            let found = s.compile(&reader, read).unwrap();
            s.validate(&found).unwrap();
            assert_eq!(found.metallib, shader.metallib);
            assert_eq!(found.key, s.artifact_key(reader.converter_fingerprint()));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vulkan_recipes_roundtrip_and_reject_truncation() {
        let cs = VulkanStageRef {
            spirv_hash: 0x11,
            entry: "main_cs".into(),
            specialization: vec![(0, 7), (3, 0x3f80_0000)],
            optimize: true,
            flip_y: false,
            point_size: false,
        };
        let vs = VulkanStageRef {
            spirv_hash: 0x22,
            entry: "vs".into(),
            specialization: vec![],
            optimize: true,
            flip_y: true,
            point_size: false,
        };
        let fs = VulkanStageRef {
            spirv_hash: 0x33,
            entry: "fs".into(),
            specialization: vec![],
            optimize: false,
            flip_y: false,
            point_size: false,
        };
        for (state, expected_hashes) in [
            (VulkanRecipe::Compute { compute: cs }, vec![0x11]),
            (
                VulkanRecipe::Graphics {
                    vertex: vs,
                    fragment: Some(fs),
                    topology_class: 3,
                    sample_count: 1,
                    color_formats: vec![44],
                    blend: vec![VulkanBlendAttachment {
                        enable: true,
                        src_color: 6,
                        dst_color: 7,
                        color_op: 0,
                        src_alpha: 1,
                        dst_alpha: 0,
                        alpha_op: 0,
                        write_mask: 0xF,
                    }],
                    depth_format: 126,
                    stencil_format: 0,
                    vertex_bindings: vec![VulkanVertexBinding {
                        binding: 0,
                        stride: 16,
                        per_instance: false,
                    }],
                    vertex_attrs: vec![VulkanVertexAttr {
                        location: 0,
                        binding: 0,
                        format: 109,
                        offset: 0,
                    }],
                    alpha_to_coverage: false,
                    rasterizer_discard: false,
                },
                vec![0x22, 0x33],
            ),
            (
                VulkanRecipe::Mesh {
                    task: Some(VulkanStageRef {
                        spirv_hash: 0x44,
                        entry: "ts".into(),
                        specialization: vec![],
                        optimize: true,
                        flip_y: false,
                        point_size: false,
                    }),
                    mesh: VulkanStageRef {
                        spirv_hash: 0x55,
                        entry: "ms".into(),
                        specialization: vec![],
                        optimize: true,
                        flip_y: false,
                        point_size: false,
                    },
                    fragment: Some(VulkanStageRef {
                        spirv_hash: 0x66,
                        entry: "fs".into(),
                        specialization: vec![],
                        optimize: true,
                        flip_y: false,
                        point_size: false,
                    }),
                    sample_count: 1,
                    color_formats: vec![37],
                    blend: vec![],
                    depth_format: 0,
                    stencil_format: 0,
                    alpha_to_coverage: false,
                    rasterizer_discard: false,
                },
                vec![0x44, 0x55, 0x66],
            ),
            (
                VulkanRecipe::Geometry {
                    vertex: VulkanStageRef {
                        spirv_hash: 0x71,
                        entry: "vs".into(),
                        specialization: vec![],
                        optimize: true,
                        flip_y: false,
                        point_size: false,
                    },
                    geometry: VulkanStageRef {
                        spirv_hash: 0x72,
                        entry: "gs".into(),
                        specialization: vec![(1, 7)],
                        optimize: true,
                        flip_y: false,
                        point_size: false,
                    },
                    fragment: Some(VulkanStageRef {
                        spirv_hash: 0x73,
                        entry: "fs".into(),
                        specialization: vec![],
                        optimize: true,
                        flip_y: false,
                        point_size: false,
                    }),
                    topology_class: 3,
                    sample_count: 1,
                    color_formats: vec![37],
                    blend: vec![],
                    depth_format: 0,
                    stencil_format: 0,
                    vertex_bindings: vec![VulkanVertexBinding {
                        binding: 0,
                        stride: 16,
                        per_instance: false,
                    }],
                    vertex_attrs: vec![VulkanVertexAttr {
                        location: 0,
                        binding: 0,
                        format: 109,
                        offset: 0,
                    }],
                    alpha_to_coverage: false,
                    rasterizer_discard: false,
                },
                vec![0x71, 0x72, 0x73],
            ),
            (
                VulkanRecipe::Tessellation {
                    vertex: VulkanStageRef {
                        spirv_hash: 0x81,
                        entry: "vs".into(),
                        specialization: vec![],
                        optimize: true,
                        flip_y: false,
                        point_size: false,
                    },
                    control: VulkanStageRef {
                        spirv_hash: 0x82,
                        entry: "tcs".into(),
                        specialization: vec![],
                        optimize: true,
                        flip_y: false,
                        point_size: false,
                    },
                    evaluation: VulkanStageRef {
                        spirv_hash: 0x83,
                        entry: "tes".into(),
                        specialization: vec![],
                        optimize: true,
                        flip_y: false,
                        point_size: false,
                    },
                    fragment: Some(VulkanStageRef {
                        spirv_hash: 0x84,
                        entry: "fs".into(),
                        specialization: vec![],
                        optimize: true,
                        flip_y: false,
                        point_size: false,
                    }),
                    patch_control_points: 3,
                    sample_count: 1,
                    color_formats: vec![37],
                    blend: vec![],
                    depth_format: 126,
                    stencil_format: 0,
                    vertex_bindings: vec![],
                    vertex_attrs: vec![],
                    alpha_to_coverage: false,
                    rasterizer_discard: false,
                },
                vec![0x81, 0x82, 0x83, 0x84],
            ),
            (
                VulkanRecipe::RayTracing {
                    stages: vec![
                        (
                            EM_RAYGEN,
                            VulkanStageRef {
                                spirv_hash: 0x91,
                                entry: "rgen".into(),
                                specialization: vec![],
                                optimize: true,
                                flip_y: false,
                                point_size: false,
                            },
                        ),
                        (
                            EM_MISS,
                            VulkanStageRef {
                                spirv_hash: 0x92,
                                entry: "miss".into(),
                                specialization: vec![],
                                optimize: true,
                                flip_y: false,
                                point_size: false,
                            },
                        ),
                        (
                            5316,
                            VulkanStageRef {
                                spirv_hash: 0x93,
                                entry: "chit".into(),
                                specialization: vec![],
                                optimize: true,
                                flip_y: false,
                                point_size: false,
                            },
                        ),
                    ],
                    groups: vec![
                        VulkanRayGroup {
                            ty: 0,
                            general: 0,
                            closest_hit: SHADER_UNUSED,
                            any_hit: SHADER_UNUSED,
                            intersection: SHADER_UNUSED,
                        },
                        VulkanRayGroup {
                            ty: 0,
                            general: 1,
                            closest_hit: SHADER_UNUSED,
                            any_hit: SHADER_UNUSED,
                            intersection: SHADER_UNUSED,
                        },
                        VulkanRayGroup {
                            ty: 1,
                            general: SHADER_UNUSED,
                            closest_hit: 2,
                            any_hit: SHADER_UNUSED,
                            intersection: SHADER_UNUSED,
                        },
                    ],
                    max_recursion_depth: 1,
                },
                vec![0x91, 0x92, 0x93],
            ),
            (
                VulkanRecipe::TessellationGeometry {
                    vertex: VulkanStageRef {
                        spirv_hash: 0xa1,
                        entry: "vs".into(),
                        specialization: vec![],
                        optimize: true,
                        flip_y: false,
                        point_size: false,
                    },
                    control: VulkanStageRef {
                        spirv_hash: 0xa2,
                        entry: "tcs".into(),
                        specialization: vec![],
                        optimize: true,
                        flip_y: false,
                        point_size: false,
                    },
                    evaluation: VulkanStageRef {
                        spirv_hash: 0xa3,
                        entry: "tes".into(),
                        specialization: vec![],
                        optimize: true,
                        flip_y: false,
                        point_size: false,
                    },
                    geometry: VulkanStageRef {
                        spirv_hash: 0xa4,
                        entry: "gs".into(),
                        specialization: vec![],
                        optimize: true,
                        flip_y: false,
                        point_size: false,
                    },
                    fragment: Some(VulkanStageRef {
                        spirv_hash: 0xa5,
                        entry: "fs".into(),
                        specialization: vec![],
                        optimize: true,
                        flip_y: false,
                        point_size: false,
                    }),
                    patch_control_points: 4,
                    sample_count: 1,
                    color_formats: vec![37],
                    blend: vec![],
                    depth_format: 0,
                    stencil_format: 0,
                    vertex_bindings: vec![],
                    vertex_attrs: vec![],
                    alpha_to_coverage: false,
                    rasterizer_discard: false,
                },
                vec![0xa1, 0xa2, 0xa3, 0xa4, 0xa5],
            ),
        ] {
            let recipe = PsoRecipe::Vulkan {
                state: Box::new(state),
            };
            let mut hashes = vec![];
            recipe.visit_blob_hashes(|h| hashes.push(h));
            assert_eq!(hashes, expected_hashes);
            let bytes = encode_recipe(&recipe);
            assert_eq!(bytes[1], KIND_VULKAN);
            assert_eq!(decode_recipe(&bytes).unwrap().recipe, recipe);
            for i in 0..bytes.len() {
                assert!(decode_recipe(&bytes[..i]).is_err());
            }
        }
    }
}
