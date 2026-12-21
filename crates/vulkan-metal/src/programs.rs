//! Linked Vulkan multi-stage pipeline objects (geometry, tessellation, and
//! `VK_KHR_ray_tracing_pipeline`) built from `dxil-metal`'s `VulkanProgram`
//! artifacts and executed on Metal 4 (plus Metal 3 `MTLRenderCommandEncoder`
//! for fixed-function hardware patch tessellation).

use crate::format::*;
use crate::pipeline::{GraphicsRasterState, VkShaderModuleObj};
use dxil_metal::hash::{hash128, KeyHasher};
use dxil_metal::pso_cache::{ComputePipeline, Library, PipelineCache, RenderPipeline};
use dxil_metal::pso_manifest::{
    encode_recipe, PsoRecipe, VulkanBlendAttachment, VulkanRecipe, VulkanStageRef,
    VulkanVertexAttr, VulkanVertexBinding,
};
use dxil_metal::spirv_metal::vulkan::{
    self as vk_shader, ProgramStageInput, ResourceBinding, ResourceKind, StageMetadata,
    TessVertexInterface, VulkanProgramKind,
};
use dxil_metal::vulkan_shader::program::{geometry, ray, tessellation, Function, FunctionKind};
use dxil_metal::{CompiledShader, ShaderPipeline};
use metal_core::{pipeline as mc_pipe, Device};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MeshStatsParams {
    pub clip_inv_addr: u64,
    pub clip_prim_addr: u64,
    pub depth_clamp: u32,
    pub _pad: u32,
}

#[derive(Clone)]
pub struct StageSrc {
    pub module: Arc<VkShaderModuleObj>,
    pub sref: VulkanStageRef,
}

#[derive(Clone)]
pub struct RenderTargetCfg {
    pub sample_count: u8,
    pub color_formats: Vec<u32>,
    pub blend: Vec<VulkanBlendAttachment>,
    pub depth_format: u32,
    pub stencil_format: u32,
    pub alpha_to_coverage: bool,
    pub rasterizer_discard: bool,
}

fn hash_stage_ref(h: &mut KeyHasher, s: &VulkanStageRef) {
    h.u128(s.spirv_hash)
        .u32(s.entry.len() as u32)
        .bytes(s.entry.as_bytes())
        .u32(s.specialization.len() as u32);
    for &(id, val) in &s.specialization {
        h.u32(id).u32(val);
    }
    h.u32(u32::from(s.optimize) | (u32::from(s.flip_y) << 1) | (u32::from(s.point_size) << 2));
}

fn stage_input(src: &StageSrc, model: u32) -> ProgramStageInput<'_> {
    ProgramStageInput {
        spirv: &src.module.spirv,
        model,
        entry: &src.sref.entry,
        specialization: &src.sref.specialization,
    }
}

pub fn compile_fragment_stats(src: &StageSrc) -> Result<Arc<CompiledShader>, String> {
    let pipe = ShaderPipeline::vulkan_global().map_err(|e| e.to_string())?;
    let mut h = KeyHasher::new("port-factory/vk-frag-stats/v1");
    hash_stage_ref(&mut h, &src.sref);
    pipe.compile_vulkan_program(
        VulkanProgramKind::FragmentStats,
        h.finish(),
        &[stage_input(src, 4)],
        None,
    )
    .map_err(|e| e.to_string())
}

pub fn compile_mesh_stats(src: &StageSrc) -> Result<Arc<CompiledShader>, String> {
    let pipe = ShaderPipeline::vulkan_global().map_err(|e| e.to_string())?;
    let mut h = KeyHasher::new("port-factory/vk-mesh-stats/v1");
    hash_stage_ref(&mut h, &src.sref);
    pipe.compile_vulkan_program(
        VulkanProgramKind::MeshStats,
        h.finish(),
        &[stage_input(src, 5365)],
        None,
    )
    .map_err(|e| e.to_string())
}

pub fn compile_tess_vertex(src: &StageSrc) -> Result<Arc<CompiledShader>, String> {
    let pipe = ShaderPipeline::vulkan_global().map_err(|e| e.to_string())?;
    let mut h = KeyHasher::new("port-factory/vk-tess-vs/v1");
    let mut sref = src.sref.clone();
    sref.flip_y = false;
    hash_stage_ref(&mut h, &sref);
    pipe.compile_vulkan_program(
        VulkanProgramKind::TessVertex,
        h.finish(),
        &[stage_input(src, 0)],
        None,
    )
    .map_err(|e| e.to_string())
}

pub fn compile_tess_eval_compute(
    tcs: &StageSrc,
    tes: &StageSrc,
) -> Result<Arc<CompiledShader>, String> {
    let pipe = ShaderPipeline::vulkan_global().map_err(|e| e.to_string())?;
    let mut h = KeyHasher::new("port-factory/vk-tess-eval-cs/v1");
    hash_stage_ref(&mut h, &tcs.sref);
    hash_stage_ref(&mut h, &tes.sref);
    pipe.compile_vulkan_program(
        VulkanProgramKind::TessEvalCompute,
        h.finish(),
        &[stage_input(tcs, 1), stage_input(tes, 2)],
        None,
    )
    .map_err(|e| e.to_string())
}

pub fn compile_geometry_stats(
    vs: Option<&StageSrc>,
    gs: &StageSrc,
    fs: &StageSrc,
) -> Result<Arc<CompiledShader>, String> {
    let pipe = ShaderPipeline::vulkan_global().map_err(|e| e.to_string())?;
    let mut h = KeyHasher::new("port-factory/vk-geom-stats/v1");
    h.u32(u32::from(vs.is_some()));
    let mut inputs = Vec::with_capacity(3);
    if let Some(v) = vs {
        hash_stage_ref(&mut h, &v.sref);
        inputs.push(stage_input(v, 0));
    }
    hash_stage_ref(&mut h, &gs.sref);
    inputs.push(stage_input(gs, 3));
    hash_stage_ref(&mut h, &fs.sref);
    inputs.push(stage_input(fs, 4));
    pipe.compile_vulkan_program(VulkanProgramKind::GeometryStats, h.finish(), &inputs, None)
        .map_err(|e| e.to_string())
}

pub fn geom_position_word_offset(iface: &geometry::Interface) -> Option<u32> {
    iface
        .vertex
        .fields
        .iter()
        .find(|(_, f)| f.semantic == geometry::Semantic::Position)
        .map(|(off, _)| *off)
}

pub const SCAN_BLOCK: u32 = 256;

/// Builds a Metal 4 compute PSO with Apple Silicon SIMD-width and static-linking
/// hints. Pass `req_tg = Some([x, y, z])` only when every dispatch uses that exact
/// threadgroup size; pass `multiple_of_simd = true` only when every dispatch uses a
/// threadgroup size whose product is a multiple of 32 (never for non-uniform
/// `dispatchThreads` grids).
pub fn compute_pipeline_tuned(
    cache: &PipelineCache,
    key: Option<u128>,
    lib: &ProtocolObject<dyn MTLLibrary>,
    function_name: &str,
    req_tg: Option<[u32; 3]>,
    multiple_of_simd: bool,
) -> Result<ComputePipeline, String> {
    let desc = MTL4ComputePipelineDescriptor::new();
    desc.setComputeFunctionDescriptor(Some(&mc_pipe::function_descriptor(lib, function_name)));
    desc.setLabel(Some(&NSString::from_str(function_name)));
    if let Some([x, y, z]) = req_tg {
        let total = (x as usize)
            .saturating_mul(y as usize)
            .saturating_mul(z as usize);
        if total > 0 && total <= 1024 {
            desc.setMaxTotalThreadsPerThreadgroup(total);
            desc.setRequiredThreadsPerThreadgroup(MTLSize {
                width: x as usize,
                height: y as usize,
                depth: z as usize,
            });
            desc.setThreadGroupSizeIsMultipleOfThreadExecutionWidth(total.is_multiple_of(32));
        }
    } else if multiple_of_simd {
        desc.setThreadGroupSizeIsMultipleOfThreadExecutionWidth(true);
    }
    desc.setSupportBinaryLinking(false);
    desc.setSupportIndirectCommandBuffers(MTL4IndirectCommandBufferSupportState::Disabled);
    cache.compute_pipeline(key, &desc).map_err(|e| e.to_string())
}

pub fn link_tess_vertex_program(
    dev: &Device,
    prog: &CompiledShader,
) -> Result<(ComputePipeline, TessVertexInterface, StageMetadata), String> {
    let meta = vk_shader::validate_program_artifact(prog).map_err(|e| e.to_string())?;
    if meta.kind != VulkanProgramKind::TessVertex {
        return Err("expected tess_vertex VulkanProgram artifact".into());
    }
    let iface: TessVertexInterface = serde_json::from_str(&meta.interface_json)
        .map_err(|e| format!("tess vertex interface: {e}"))?;
    let lib = exact_library(dev, prog)?;
    let cache = mc_pipe::pso_cache()?;
    let pso = compute_pipeline_tuned(cache, None, &*lib, &prog.function_name, Some([64, 1, 1]), true)
        .map_err(|e| format!("Vulkan vertex clip-stats PSO: {e}"))?;
    let stage_meta = tess_vs_stage_metadata(&iface);
    Ok((pso, iface, stage_meta))
}

pub const RAY_GROUP_HANDLE_SIZE: usize = 32;
pub const RAY_HANDLE_MAGIC: u32 = 0x5046_5254; // "PFRT"

static NEXT_RT_PIPE_ID: AtomicU64 = AtomicU64::new(1);

pub fn alloc_rt_pipeline_id() -> u64 {
    NEXT_RT_PIPE_ID.fetch_add(1, Ordering::Relaxed)
}

pub fn encode_ray_group_handle(pipeline_id: u64, group_index: u32) -> [u8; RAY_GROUP_HANDLE_SIZE] {
    let mut out = [0u8; RAY_GROUP_HANDLE_SIZE];
    out[0..4].copy_from_slice(&RAY_HANDLE_MAGIC.to_le_bytes());
    out[4..8].copy_from_slice(&group_index.to_le_bytes());
    out[8..16].copy_from_slice(&pipeline_id.to_le_bytes());
    out
}

pub fn sub_pipeline_key(
    recipe: &VulkanRecipe,
    stages: &[&CompiledShader],
    tag: &str,
    index: u32,
) -> u128 {
    let encoded = encode_recipe(&PsoRecipe::Vulkan {
        state: Box::new(recipe.clone()),
    });
    let mut h = KeyHasher::new("port-factory/vulkan-program-pso/v2");
    h.bytes(tag.as_bytes()).u32(index).bytes(&encoded);
    for s in stages {
        h.u32(s.stage.to_raw())
            .u128(s.key)
            .u128(hash128(&s.metallib))
            .bytes(s.function_name.as_bytes());
    }
    h.finish()
}

pub struct GeometryPipelineData {
    pub expand_pso: ComputePipeline,
    pub render_pso: Option<RenderPipeline>,
    pub iface: geometry::Interface,
    pub vertex_bindings: Vec<VulkanVertexBinding>,
    pub vertex_attrs: Vec<VulkanVertexAttr>,
    pub topology: u32,
    pub raster: GraphicsRasterState,
    pub stats_src: Option<(StageSrc, StageSrc, StageSrc, RenderTargetCfg)>,
    pub stats_render: OnceLock<Result<RenderPipeline, String>>,
}

impl GeometryPipelineData {
    pub fn stats_render_pso(&self, dev: &Device) -> Result<&RenderPipeline, String> {
        let res = self.stats_render.get_or_init(|| {
            let (vs, gs, fs, rt) = self
                .stats_src
                .as_ref()
                .ok_or_else(|| "fragment statistics unavailable for geometry pipeline".to_string())?;
            let prog = compile_geometry_stats(Some(vs), gs, fs)?;
            let (functions, iface_val, meta) = decode_program_parts(&prog)?;
            if meta.kind != VulkanProgramKind::GeometryStats {
                return Err("expected geometry_stats VulkanProgram artifact".into());
            }
            let iface =
                geometry::Interface::read(&iface_val, &functions).map_err(|e| e.to_string())?;
            let lib = exact_library(dev, &prog)?;
            let cache = mc_pipe::pso_cache()?;
            build_geometry_render_pso(
                cache,
                None,
                &lib,
                &functions,
                &iface,
                rt.sample_count,
                &rt.color_formats,
                &rt.blend,
                rt.alpha_to_coverage,
                rt.rasterizer_discard,
            )
        });
        res.as_ref().map_err(Clone::clone)
    }
}

pub struct TessellationStatsSrc {
    pub tcs: StageSrc,
    pub tes: StageSrc,
    pub tess_compiled: Arc<CompiledShader>,
    pub fs: Option<StageSrc>,
    pub rt: RenderTargetCfg,
}

pub struct TessellationPipelineData {
    pub vs_pso: ComputePipeline,
    pub vs_iface: TessVertexInterface,
    pub vs_meta: StageMetadata,
    pub ctrl_pso: ComputePipeline,
    /// Metal 3 `MTLRenderPipelineState` with fixed-function tessellation state
    /// (Metal 4 has no `MTL4RenderCommandEncoder::drawPatches`).
    pub eval_pso: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    pub iface: tessellation::Interface,
    pub fs_meta: Option<StageMetadata>,
    pub vertex_bindings: Vec<VulkanVertexBinding>,
    pub vertex_attrs: Vec<VulkanVertexAttr>,
    pub patch_control_points: u32,
    pub raster: GraphicsRasterState,
    pub stats_src: Option<TessellationStatsSrc>,
    pub stats_eval: OnceLock<Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, String>>,
    pub eval_cs: OnceLock<Result<ComputePipeline, String>>,
}

impl TessellationPipelineData {
    pub fn stats_eval_pso(
        &self,
        dev: &Device,
    ) -> Result<&Retained<ProtocolObject<dyn MTLRenderPipelineState>>, String> {
        let res = self.stats_eval.get_or_init(|| {
            let src = self.stats_src.as_ref().ok_or_else(|| {
                "fragment statistics unavailable for tessellation pipeline".to_string()
            })?;
            let fs_src = src
                .fs
                .as_ref()
                .ok_or_else(|| "tessellation pipeline has no fragment stage".to_string())?;
            let fs_prog = compile_fragment_stats(fs_src)?;
            let eval_fn = self
                .iface
                .functions()
                .into_iter()
                .find(|f| f.kind == FunctionKind::Vertex)
                .ok_or("tessellation program missing evaluation vertex function")?;
            let tess_lib = exact_library(dev, &src.tess_compiled)?;
            let probe_draw = self.iface.draw(1, 1).map_err(|e| e.to_string())?;
            build_tess_eval_pso(
                dev,
                &tess_lib,
                &eval_fn.name,
                Some(&fs_prog),
                &probe_draw,
                src.rt.sample_count,
                &src.rt.color_formats,
                &src.rt.blend,
                src.rt.depth_format,
                src.rt.stencil_format,
                src.rt.alpha_to_coverage,
                src.rt.rasterizer_discard,
            )
        });
        res.as_ref().map_err(Clone::clone)
    }

    pub fn eval_cs_pipeline(&self, dev: &Device) -> Result<&ComputePipeline, String> {
        let res = self.eval_cs.get_or_init(|| {
            let src = self.stats_src.as_ref().ok_or_else(|| {
                "clipping statistics unavailable for tessellation pipeline".to_string()
            })?;
            let prog = compile_tess_eval_compute(&src.tcs, &src.tes)?;
            let (fns, _, meta) = decode_program_parts(&prog)?;
            if meta.kind != VulkanProgramKind::TessEvalCompute {
                return Err("expected tess_eval_compute VulkanProgram artifact".into());
            }
            let kernel = fns
                .iter()
                .find(|f| f.kind == FunctionKind::Kernel)
                .ok_or("compute tessellation evaluation program missing kernel")?;
            let lib = exact_library(dev, &prog)?;
            let cache = mc_pipe::pso_cache()?;
            compute_pipeline_tuned(cache, None, &*lib, &kernel.name, Some([64, 1, 1]), true)
                .map_err(|e| format!("Vulkan tessellation eval clip-stats PSO: {e}"))
        });
        res.as_ref().map_err(Clone::clone)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct TessGeomFieldMap {
    pub src_slot: u32,
    pub dst_word: u32,
    pub lanes: u32,
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct TessEvalParams {
    pub coords_addr: u64,
    pub field_map_addr: u64,
    pub out_words_addr: u64,
    pub vertex_count: u32,
    pub dst_stride: u32,
    pub field_count: u32,
    pub _pad: u32,
}

pub struct TessGeomPipelineData {
    pub vs_pso: ComputePipeline,
    pub vs_iface: TessVertexInterface,
    pub vs_meta: StageMetadata,
    pub ctrl_pso: ComputePipeline,
    pub eval_cs_pso: ComputePipeline,
    pub tess_iface: tessellation::Interface,
    pub expand_pso: ComputePipeline,
    pub render_pso: Option<RenderPipeline>,
    pub geom_iface: geometry::Interface,
    pub field_map: Vec<TessGeomFieldMap>,
    pub vertex_bindings: Vec<VulkanVertexBinding>,
    pub vertex_attrs: Vec<VulkanVertexAttr>,
    pub patch_control_points: u32,
    pub raster: GraphicsRasterState,
    pub stats_src: Option<(StageSrc, StageSrc, RenderTargetCfg)>,
    pub stats_render: OnceLock<Result<RenderPipeline, String>>,
}

impl TessGeomPipelineData {
    pub fn stats_render_pso(&self, dev: &Device) -> Result<&RenderPipeline, String> {
        let res = self.stats_render.get_or_init(|| {
            let (gs, fs, rt) = self.stats_src.as_ref().ok_or_else(|| {
                "fragment statistics unavailable for tess+geom pipeline".to_string()
            })?;
            let prog = compile_geometry_stats(None, gs, fs)?;
            let (functions, iface_val, meta) = decode_program_parts(&prog)?;
            if meta.kind != VulkanProgramKind::GeometryStats {
                return Err("expected geometry_stats VulkanProgram artifact".into());
            }
            let iface =
                geometry::Interface::read(&iface_val, &functions).map_err(|e| e.to_string())?;
            let lib = exact_library(dev, &prog)?;
            let cache = mc_pipe::pso_cache()?;
            build_geometry_render_pso(
                cache,
                None,
                &lib,
                &functions,
                &iface,
                rt.sample_count,
                &rt.color_formats,
                &rt.blend,
                rt.alpha_to_coverage,
                rt.rasterizer_discard,
            )
        });
        res.as_ref().map_err(Clone::clone)
    }
}

pub struct RayPassData {
    pub raygen_group: u32,
    pub pso: ComputePipeline,
    pub iface: ray::Interface,
    /// `(region_kind: 0=rgen, 1=miss, 2=hit, 3=callable, slot_in_region)`.
    pub record_slots: Vec<(u8, u32)>,
}

pub struct RayTracingPipelineData {
    pub pipeline_id: u64,
    pub group_count: u32,
    pub passes: Vec<RayPassData>,
}

pub fn tess_vs_stage_metadata(iface: &TessVertexInterface) -> StageMetadata {
    let resources = iface
        .resources
        .iter()
        .filter_map(|r| {
            let kind = match r.kind {
                1 => ResourceKind::Buffer,
                2 => ResourceKind::Texture,
                3 => ResourceKind::Sampler,
                4 => ResourceKind::CombinedImageSampler,
                _ => return None,
            };
            Some(ResourceBinding {
                set: r.set,
                binding: r.binding,
                kind,
                slot: r.slot,
                sampler_slot: r.sampler_slot,
                writable: r.writable,
                min_bytes: r.min_bytes,
                size_index: r.size_index,
            })
        })
        .collect();
    StageMetadata {
        build: None,
        original_hash: 0,
        entry: "pf_tess_vs".into(),
        specialization: Vec::new(),
        flags: 0,
        resources,
        push_constant_size: iface.push_constant_size,
        sizes_words: iface.sizes_words,
        threadgroup: Vec::new(),
        workgroup_size: [64, 1, 1],
        task_payload_bytes: 0,
        used_vertex_locations: Vec::new(),
        max_buffer_slot: iface.max_buffer_slot,
        physical_storage_buffer: false,
        descriptor_arrays_json: None,
        ray_query_json: None,
        sparse_images_json: None,
    }
}

fn exact_library(dev: &Device, shader: &CompiledShader) -> Result<Library, String> {
    mc_pipe::exact_library_on(&dev.dev, shader, "Vulkan Metal")
}

fn decode_program_parts(shader: &CompiledShader) -> Result<(Vec<Function>, serde_json::Value, &vk_shader::ProgramMetadata), String> {
    let meta = vk_shader::validate_program_artifact(shader).map_err(|e| e.to_string())?;
    let functions: Vec<Function> =
        serde_json::from_str(&meta.functions_json).map_err(|e| format!("program functions: {e}"))?;
    let iface_val: serde_json::Value =
        serde_json::from_str(&meta.interface_json).map_err(|e| format!("program interface: {e}"))?;
    Ok((functions, iface_val, meta))
}

#[allow(clippy::too_many_arguments)]
fn build_geometry_render_pso(
    cache: &PipelineCache,
    rs_key: Option<u128>,
    lib: &Library,
    functions: &[Function],
    iface: &geometry::Interface,
    sample_count: u8,
    color_formats: &[u32],
    blend: &[VulkanBlendAttachment],
    alpha_to_coverage: bool,
    rasterizer_discard: bool,
) -> Result<RenderPipeline, String> {
    let vs_fn = functions
        .iter()
        .find(|f| f.kind == FunctionKind::Vertex)
        .ok_or("geometry program missing fetch vertex function")?;
    let fs_fn = functions
        .iter()
        .find(|f| f.kind == FunctionKind::Fragment)
        .ok_or("geometry program missing shade fragment function")?;
    let desc = MTL4RenderPipelineDescriptor::new();
    desc.setVertexFunctionDescriptor(Some(&mc_pipe::function_descriptor(lib, &vs_fn.name)));
    if !rasterizer_discard {
        desc.setFragmentFunctionDescriptor(Some(&mc_pipe::function_descriptor(lib, &fs_fn.name)));
    }
    let out_cls = match iface.modes.output {
        geometry::Output::Points => MTLPrimitiveTopologyClass::Point,
        geometry::Output::LineStrip => MTLPrimitiveTopologyClass::Line,
        geometry::Output::TriangleStrip => MTLPrimitiveTopologyClass::Triangle,
    };
    desc.setInputPrimitiveTopology(out_cls);
    let samples = (sample_count as usize).clamp(1, 8);
    unsafe { desc.setRasterSampleCount(samples) };
    desc.setAlphaToCoverageState(if alpha_to_coverage {
        MTL4AlphaToCoverageState::Enabled
    } else {
        MTL4AlphaToCoverageState::Disabled
    });
    for (i, &fmt) in color_formats.iter().enumerate().take(8) {
        let ca = unsafe { desc.colorAttachments().objectAtIndexedSubscript(i) };
        if fmt == 0 {
            ca.setPixelFormat(MTLPixelFormat::Invalid);
            continue;
        }
        let pf = vk_format_to_mtl(fmt)
            .ok_or_else(|| format!("unsupported Vulkan color attachment format {fmt}"))?;
        ca.setPixelFormat(pf);
        if let Some(b) = blend.get(i) {
            ca.setWriteMask(vk_color_write_mask(b.write_mask));
            if b.enable {
                ca.setBlendingState(MTL4BlendState::Enabled);
                ca.setSourceRGBBlendFactor(vk_blend_factor(b.src_color));
                ca.setDestinationRGBBlendFactor(vk_blend_factor(b.dst_color));
                ca.setRgbBlendOperation(vk_blend_op(b.color_op));
                ca.setSourceAlphaBlendFactor(vk_blend_factor(b.src_alpha));
                ca.setDestinationAlphaBlendFactor(vk_blend_factor(b.dst_alpha));
                ca.setAlphaBlendOperation(vk_blend_op(b.alpha_op));
            } else {
                ca.setBlendingState(MTL4BlendState::Disabled);
            }
        }
    }
    cache
        .render_pipeline(rs_key, &desc)
        .map_err(|e| format!("Vulkan geometry render PSO: {e}"))
}

#[allow(clippy::too_many_arguments)]
fn build_tess_eval_pso(
    dev: &Device,
    tess_lib: &Library,
    eval_fn_name: &str,
    fs_shader: Option<&CompiledShader>,
    probe_draw: &tessellation::Draw,
    sample_count: u8,
    color_formats: &[u32],
    blend: &[VulkanBlendAttachment],
    depth_format: u32,
    stencil_format: u32,
    alpha_to_coverage: bool,
    rasterizer_discard: bool,
) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, String> {
    let eval_mtl_fn = tess_lib
        .newFunctionWithName(&NSString::from_str(eval_fn_name))
        .ok_or("missing tessellation evaluation MTLFunction")?;
    let desc = MTLRenderPipelineDescriptor::new();
    desc.setVertexFunction(Some(&eval_mtl_fn));
    if let Some(f) = fs_shader {
        if !rasterizer_discard {
            let fs_lib = exact_library(dev, f)?;
            let fs_mtl_fn = fs_lib
                .newFunctionWithName(&NSString::from_str(&f.function_name))
                .ok_or("missing tessellation fragment MTLFunction")?;
            desc.setFragmentFunction(Some(&fs_mtl_fn));
        }
    }
    tessellation::configure_render(&desc, probe_draw);
    let samples = (sample_count as usize).clamp(1, 8);
    desc.setRasterSampleCount(samples);
    desc.setAlphaToCoverageEnabled(alpha_to_coverage);
    for (i, &fmt) in color_formats.iter().enumerate().take(8) {
        let ca = unsafe { desc.colorAttachments().objectAtIndexedSubscript(i) };
        if fmt == 0 {
            ca.setPixelFormat(MTLPixelFormat::Invalid);
            continue;
        }
        let pf = vk_format_to_mtl(fmt)
            .ok_or_else(|| format!("unsupported Vulkan color attachment format {fmt}"))?;
        ca.setPixelFormat(pf);
        if let Some(b) = blend.get(i) {
            ca.setWriteMask(vk_color_write_mask(b.write_mask));
            if b.enable {
                ca.setBlendingEnabled(true);
                ca.setSourceRGBBlendFactor(vk_blend_factor(b.src_color));
                ca.setDestinationRGBBlendFactor(vk_blend_factor(b.dst_color));
                ca.setRgbBlendOperation(vk_blend_op(b.color_op));
                ca.setSourceAlphaBlendFactor(vk_blend_factor(b.src_alpha));
                ca.setDestinationAlphaBlendFactor(vk_blend_factor(b.dst_alpha));
                ca.setAlphaBlendOperation(vk_blend_op(b.alpha_op));
            } else {
                ca.setBlendingEnabled(false);
            }
        }
    }
    if depth_format != 0 {
        if let Some(pf) = vk_format_to_mtl(depth_format) {
            desc.setDepthAttachmentPixelFormat(pf);
        }
    }
    if stencil_format != 0 {
        if let Some(pf) = vk_format_to_mtl(stencil_format) {
            desc.setStencilAttachmentPixelFormat(pf);
        }
    }
    dev.dev
        .newRenderPipelineStateWithDescriptor_error(&desc)
        .map_err(|e| format!("Vulkan tessellation evaluation PSO: {e}"))
}

#[allow(clippy::too_many_arguments)]
pub fn link_geometry(
    dev: &Device,
    cache: &PipelineCache,
    recipe: &VulkanRecipe,
    prog: &CompiledShader,
    sample_count: u8,
    color_formats: &[u32],
    blend: &[VulkanBlendAttachment],
    alpha_to_coverage: bool,
    rasterizer_discard: bool,
) -> Result<(ComputePipeline, Option<RenderPipeline>, geometry::Interface), String> {
    let (functions, iface_val, meta) = decode_program_parts(prog)?;
    if meta.kind != vk_shader::VulkanProgramKind::Geometry {
        return Err("expected geometry VulkanProgram artifact".into());
    }
    let iface = geometry::Interface::read(&iface_val, &functions).map_err(|e| e.to_string())?;
    let lib = exact_library(dev, prog)?;
    let expand_fn = functions
        .iter()
        .find(|f| f.kind == FunctionKind::Kernel)
        .ok_or("geometry program missing expand kernel")?;
    let cs_key = Some(sub_pipeline_key(recipe, &[prog], "geom-cs", 0));
    let expand_pso = compute_pipeline_tuned(cache, cs_key, &*lib, &expand_fn.name, None, false)
        .map_err(|e| format!("Vulkan geometry compute PSO: {e}"))?;

    let render_pso = if iface.renders() {
        let rs_key = Some(sub_pipeline_key(recipe, &[prog], "geom-rs", 0));
        Some(build_geometry_render_pso(
            cache,
            rs_key,
            &lib,
            &functions,
            &iface,
            sample_count,
            color_formats,
            blend,
            alpha_to_coverage,
            rasterizer_discard,
        )?)
    } else {
        None
    };
    Ok((expand_pso, render_pso, iface))
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn link_tessellation(
    dev: &Device,
    cache: &PipelineCache,
    recipe: &VulkanRecipe,
    vs_prog: &CompiledShader,
    tess_prog: &CompiledShader,
    fs_shader: Option<&CompiledShader>,
    sample_count: u8,
    color_formats: &[u32],
    blend: &[VulkanBlendAttachment],
    depth_format: u32,
    stencil_format: u32,
    alpha_to_coverage: bool,
    rasterizer_discard: bool,
) -> Result<
    (
        ComputePipeline,
        TessVertexInterface,
        ComputePipeline,
        Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
        tessellation::Interface,
        Option<StageMetadata>,
    ),
    String,
> {
    let vs_meta_prog = vk_shader::validate_program_artifact(vs_prog).map_err(|e| e.to_string())?;
    if vs_meta_prog.kind != vk_shader::VulkanProgramKind::TessVertex {
        return Err("expected tess_vertex VulkanProgram artifact".into());
    }
    let vs_iface: TessVertexInterface = serde_json::from_str(&vs_meta_prog.interface_json)
        .map_err(|e| format!("tess vertex interface: {e}"))?;

    let (t_fns, t_iface_val, t_meta) = decode_program_parts(tess_prog)?;
    if t_meta.kind != vk_shader::VulkanProgramKind::Tessellation {
        return Err("expected tessellation VulkanProgram artifact".into());
    }
    let iface = tessellation::Interface::parse(&t_iface_val).map_err(|e| e.to_string())?;
    if iface.functions() != t_fns {
        return Err("tessellation function/layout mismatch".into());
    }
    let ctrl_fn = t_fns
        .iter()
        .find(|f| f.kind == FunctionKind::Kernel)
        .ok_or("tessellation program missing control kernel")?;
    let eval_fn = t_fns
        .iter()
        .find(|f| f.kind == FunctionKind::Vertex)
        .ok_or("tessellation program missing evaluation vertex function")?;

    let fs_meta = fs_shader
        .map(|f| vk_shader::validate_artifact(f).map_err(|e| e.to_string()).cloned())
        .transpose()?;

    let mut stage_list = vec![vs_prog, tess_prog];
    if let Some(f) = fs_shader {
        stage_list.push(f);
    }

    let probe_draw = iface.draw(1, 1).map_err(|e| e.to_string())?;
    let tpp = probe_draw.threads_per_patch.max(1);
    let vs_lib = exact_library(dev, vs_prog)?;
    let vs_key = Some(sub_pipeline_key(recipe, &stage_list, "tess-vs", 0));
    let vs_pso =
        compute_pipeline_tuned(cache, vs_key, &*vs_lib, &vs_prog.function_name, Some([64, 1, 1]), true)
            .map_err(|e| format!("Vulkan tessellation vertex PSO: {e}"))?;

    let tess_lib = exact_library(dev, tess_prog)?;
    let ctrl_key = Some(sub_pipeline_key(recipe, &stage_list, "tess-cs", 0));
    let ctrl_pso =
        compute_pipeline_tuned(cache, ctrl_key, &*tess_lib, &ctrl_fn.name, Some([tpp, 1, 1]), false)
            .map_err(|e| format!("Vulkan tessellation control PSO: {e}"))?;

    // Metal 3 render pipeline for fixed-function hardware patch tessellation.
    let eval_pso = build_tess_eval_pso(
        dev,
        &tess_lib,
        &eval_fn.name,
        fs_shader,
        &probe_draw,
        sample_count,
        color_formats,
        blend,
        depth_format,
        stencil_format,
        alpha_to_coverage,
        rasterizer_discard,
    )?;

    Ok((vs_pso, vs_iface, ctrl_pso, eval_pso, iface, fs_meta))
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn link_tess_geom(
    dev: &Device,
    cache: &PipelineCache,
    recipe: &VulkanRecipe,
    vs_prog: &CompiledShader,
    tess_prog: &CompiledShader,
    eval_cs_prog: &CompiledShader,
    geom_prog: &CompiledShader,
    sample_count: u8,
    color_formats: &[u32],
    blend: &[VulkanBlendAttachment],
    alpha_to_coverage: bool,
    rasterizer_discard: bool,
) -> Result<
    (
        ComputePipeline,
        TessVertexInterface,
        ComputePipeline,
        ComputePipeline,
        tessellation::Interface,
        ComputePipeline,
        Option<RenderPipeline>,
        geometry::Interface,
        Vec<TessGeomFieldMap>,
    ),
    String,
> {
    let vs_meta_prog = vk_shader::validate_program_artifact(vs_prog).map_err(|e| e.to_string())?;
    if vs_meta_prog.kind != vk_shader::VulkanProgramKind::TessVertex {
        return Err("expected tess_vertex VulkanProgram artifact".into());
    }
    let vs_iface: TessVertexInterface = serde_json::from_str(&vs_meta_prog.interface_json)
        .map_err(|e| format!("tess vertex interface: {e}"))?;

    let (t_fns, t_iface_val, t_meta) = decode_program_parts(tess_prog)?;
    if t_meta.kind != vk_shader::VulkanProgramKind::Tessellation {
        return Err("expected tessellation VulkanProgram artifact".into());
    }
    let tess_iface = tessellation::Interface::parse(&t_iface_val).map_err(|e| e.to_string())?;
    if tess_iface.functions() != t_fns {
        return Err("tessellation function/layout mismatch".into());
    }
    let ctrl_fn = t_fns
        .iter()
        .find(|f| f.kind == FunctionKind::Kernel)
        .ok_or("tessellation program missing control kernel")?;
    let eval_layout = tess_iface
        .evaluation
        .as_ref()
        .ok_or("tessellation program missing evaluation layout")?;
    let _ = tess_iface.draw(1, 1).map_err(|e| e.to_string())?;

    let (ec_fns, _ec_iface_val, ec_meta) = decode_program_parts(eval_cs_prog)?;
    if ec_meta.kind != vk_shader::VulkanProgramKind::TessEvalCompute {
        return Err("expected tess_eval_compute VulkanProgram artifact".into());
    }
    let eval_cs_fn = ec_fns
        .iter()
        .find(|f| f.kind == FunctionKind::Kernel)
        .ok_or("compute tessellation evaluation program missing kernel")?;

    let (expand_pso, render_pso, geom_iface) = link_geometry(
        dev,
        cache,
        recipe,
        geom_prog,
        sample_count,
        color_formats,
        blend,
        alpha_to_coverage,
        rasterizer_discard,
    )?;
    if geom_iface.modes.input != geometry::Input::Triangles {
        return Err(format!(
            "combined tessellation + geometry requires Triangles geometry input (got {:?})",
            geom_iface.modes.input
        ));
    }

    let mut field_map = Vec::with_capacity(geom_iface.input.fields.len());
    for (word_off, field) in &geom_iface.input.fields {
        if field.scalar != geometry::Scalar::F32 {
            return Err(format!(
                "combined tessellation + geometry requires f32 TES->GS varyings (got {:?})",
                field.scalar
            ));
        }
        let src_slot = match field.semantic {
            geometry::Semantic::Position => {
                if field.lanes != 4 {
                    return Err("TES->GS Position must have 4 components".into());
                }
                0u32
            }
            geometry::Semantic::Location(n) => {
                let prod = eval_layout
                    .outputs
                    .iter()
                    .find(|o| o.semantic == tessellation::Semantic::Location(n))
                    .ok_or_else(|| format!("GS consumes Location({n}) not output by TES"))?;
                if prod.components < field.lanes {
                    return Err(format!(
                        "TES Location({n}) has {} components but GS requires {}",
                        prod.components, field.lanes
                    ));
                }
                n + 1
            }
            other => {
                return Err(format!(
                    "unsupported TES->GS input semantic {other:?} in combined pipeline"
                ));
            }
        };
        field_map.push(TessGeomFieldMap {
            src_slot,
            dst_word: *word_off,
            lanes: field.lanes,
            _pad: 0,
        });
    }

    let tpp = tess_iface
        .control
        .as_ref()
        .map_or(1, |c| c.threads_per_patch.max(1));
    let stage_list = [vs_prog, tess_prog, eval_cs_prog, geom_prog];
    let vs_lib = exact_library(dev, vs_prog)?;
    let vs_key = Some(sub_pipeline_key(recipe, &stage_list, "tess-vs", 0));
    let vs_pso =
        compute_pipeline_tuned(cache, vs_key, &*vs_lib, &vs_prog.function_name, Some([64, 1, 1]), true)
            .map_err(|e| format!("Vulkan tess+geom vertex PSO: {e}"))?;

    let tess_lib = exact_library(dev, tess_prog)?;
    let ctrl_key = Some(sub_pipeline_key(recipe, &stage_list, "tess-cs", 0));
    let ctrl_pso =
        compute_pipeline_tuned(cache, ctrl_key, &*tess_lib, &ctrl_fn.name, Some([tpp, 1, 1]), false)
            .map_err(|e| format!("Vulkan tess+geom control PSO: {e}"))?;

    let eval_lib = exact_library(dev, eval_cs_prog)?;
    let eval_key = Some(sub_pipeline_key(recipe, &stage_list, "tess-es-cs", 0));
    let eval_cs_pso = compute_pipeline_tuned(
        cache,
        eval_key,
        &*eval_lib,
        &eval_cs_fn.name,
        Some([64, 1, 1]),
        true,
    )
    .map_err(|e| format!("Vulkan tess+geom evaluation compute PSO: {e}"))?;

    Ok((
        vs_pso,
        vs_iface,
        ctrl_pso,
        eval_cs_pso,
        tess_iface,
        expand_pso,
        render_pso,
        geom_iface,
        field_map,
    ))
}

pub fn link_ray_tracing(
    dev: &Device,
    cache: &PipelineCache,
    recipe: &VulkanRecipe,
    stages: &[&CompiledShader],
) -> Result<Vec<RayPassData>, String> {
    if !dev.dev.supportsRaytracing() {
        return Err("Metal device does not support ray tracing".into());
    }
    let plans = recipe.ray_passes()?;
    if plans.len() != stages.len() {
        return Err("ray tracing artifact count mismatch".into());
    }
    let max_depth = match recipe {
        VulkanRecipe::RayTracing {
            max_recursion_depth,
            ..
        } => *max_recursion_depth,
        _ => ray::MAX_DEPTH,
    };
    let mut passes = Vec::with_capacity(plans.len());
    for (idx, (plan, &shader)) in plans.into_iter().zip(stages).enumerate() {
        let (fns, iface_val, meta) = decode_program_parts(shader)?;
        if meta.kind != vk_shader::VulkanProgramKind::RayTracing {
            return Err("expected ray_tracing VulkanProgram artifact".into());
        }
        let iface = ray::Interface::decode_with_depth(&iface_val, &fns, max_depth)
            .map_err(|e| e.to_string())?;
        let kernel = fns.first().ok_or("ray tracing program missing kernel")?;
        let lib = exact_library(dev, shader)?;
        let key = Some(sub_pipeline_key(recipe, stages, "ray-cs", idx as u32));
        let pso = compute_pipeline_tuned(cache, key, &*lib, &kernel.name, None, false)
            .map_err(|e| format!("Vulkan ray tracing PSO[{idx}]: {e}"))?;
        passes.push(RayPassData {
            raygen_group: plan.raygen_group,
            pso,
            iface,
            record_slots: plan.record_slots,
        });
    }
    Ok(passes)
}

/// Returns `(primitive_count, vertices_per_primitive)` for Vulkan topology `0..=9`.
pub fn primitive_count_and_arity(topology: u32, count: u32) -> Option<(u32, u32)> {
    Some(match topology {
        0 => (count, 1),                                      // POINT_LIST
        1 => (count / 2, 2),                                  // LINE_LIST
        2 => (count.saturating_sub(1), 2),                    // LINE_STRIP
        3 => (count / 3, 3),                                  // TRIANGLE_LIST
        4 | 5 => (count.saturating_sub(2), 3),                // TRIANGLE_STRIP / FAN
        6 => (count / 4, 4),                                  // LINE_LIST_ADJ
        7 => (count.saturating_sub(3), 4),                    // LINE_STRIP_ADJ
        8 => (count / 6, 6),                                  // TRIANGLE_LIST_ADJ
        9 => (if count >= 6 { (count - 4) / 2 } else { 0 }, 6), // TRIANGLE_STRIP_ADJ
        _ => return None,
    })
}
