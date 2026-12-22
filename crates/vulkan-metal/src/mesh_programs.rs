//! Metal 4 object and mesh pipelines for Vulkan geometry and tessellation.
//!
//! Every stage before the rasterizer runs inside the application's render pass: no
//! encoder split, no tile store/load, and no scratch buffer between stages. The compute
//! pipelines in [`crate::programs`] remain for what a mesh pipeline cannot do (pipeline
//! statistics, rasterizer discard, combined tessellation and geometry, oversized output)
//! and for `PORT_VULKAN_MESH_STAGES=0`.

use crate::blit::UnpackVertsParams;
use crate::programs::{
    configure_raster_target, sub_pipeline_key, tess_vs_stage_metadata, RenderTargetCfg,
};
use dxil_metal::pso_cache::{Library, PipelineCache, RenderPipeline};
use dxil_metal::pso_manifest::VulkanRecipe;
use dxil_metal::spirv_metal::vulkan::{
    self as vk_shader, ProgramMetadata, StageMetadata, TessMeshInterface,
};
use dxil_metal::vulkan_shader::program::{Function, FunctionKind};
use dxil_metal::CompiledShader;
use metal_core::m41;
use metal_core::pipeline as mc_pipe;
use objc2_metal::*;
use std::sync::OnceLock;

/// Lets a test render the same scene through the compute fallback.
#[cfg(test)]
pub static FORCE_COMPUTE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `PORT_VULKAN_MESH_STAGES` (default on).
pub fn enabled() -> bool {
    #[cfg(test)]
    if FORCE_COMPUTE.load(std::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("PORT_VULKAN_MESH_STAGES").map_or(true, |v| v.is_empty() || m41::parse_bool_knob(&v))
    })
}

/// `GeometryMeshDraw` in `geometry/mesh.metal`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct GeometryMeshDraw {
    pub pull: UnpackVertsParams,
    pub first: u32,
    pub count: u32,
}

/// PSO cache key of the mesh pipeline inside `prog`, when it has one and rasterizes.
pub fn geometry_mesh_key(recipe: &VulkanRecipe, prog: &CompiledShader, functions: &[Function], discard: bool) -> Option<u128> {
    (!discard && functions.iter().any(|f| f.kind == FunctionKind::Mesh))
        .then(|| sub_pipeline_key(recipe, &[prog], "geom-ms-v2", 0))
}

/// Packed geometry invocations per mesh threadgroup (`1..=32`). `None` selects the compute
/// expansion: Metal decides at link time whether the declared output fits its mesh stage.
pub fn link_geometry_mesh(
    cache: &PipelineCache,
    recipe: &VulkanRecipe,
    prog: &CompiledShader,
    lib: &Library,
    functions: &[Function],
    pack: u32,
    target: &RenderTargetCfg,
) -> Option<RenderPipeline> {
    let key = geometry_mesh_key(recipe, prog, functions, target.rasterizer_discard)?;
    let named = |kind| functions.iter().find(|f| f.kind == kind).map(|f| mc_pipe::function_descriptor(lib, &f.name));
    let pack = pack.clamp(1, 32) as usize;
    let desc = MTL4MeshRenderPipelineDescriptor::new();
    desc.setMeshFunctionDescriptor(Some(&*named(FunctionKind::Mesh)?));
    desc.setFragmentFunctionDescriptor(Some(&*named(FunctionKind::Fragment)?));
    desc.setMaxTotalThreadsPerMeshThreadgroup(pack);
    desc.setRequiredThreadsPerMeshThreadgroup(MTLSize { width: pack, height: 1, depth: 1 });
    if pack == 32 {
        desc.setMeshThreadgroupSizeIsMultipleOfThreadExecutionWidth(true);
    }
    mc_pipe::apply_immutable_pipeline_options(&desc);
    configure_raster_target(&*desc, target).ok()?;
    cache
        .render_pipeline(Some(key), &desc)
        .map_err(|e| log::info!(target: "vulkan", "geometry mesh pipeline unavailable, using compute expansion: {e}"))
        .ok()
}

/// `PfTessDraw` in `tessellation/mesh.rs`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TessMeshDraw {
    pub pull: UnpackVertsParams,
    pub first_patch: u32,
    pub input_points: u32,
}

/// Vertex and control stages in the object function, evaluation in the mesh function.
pub struct TessMeshPipeline {
    pub pso: RenderPipeline,
    pub iface: TessMeshInterface,
    /// Vertex resources at their object stage slots.
    pub vertex_meta: StageMetadata,
}

/// PSO cache key of the mesh pipeline inside a `TessEvalCompute` program.
pub fn tess_mesh_key(recipe: &VulkanRecipe, stages: &[&CompiledShader], meta: &ProgramMetadata, discard: bool) -> Option<u128> {
    (!discard && matches!(vk_shader::tess_mesh_interface(meta), Ok(Some(_))))
        .then(|| sub_pipeline_key(recipe, stages, "tess-ms-v2", 0))
}

/// Link the object and mesh functions of `eval`, if it was compiled with them.
#[allow(clippy::too_many_arguments)]
pub fn link_tess_mesh(
    cache: &PipelineCache,
    recipe: &VulkanRecipe,
    stages: &[&CompiledShader],
    meta: &ProgramMetadata,
    lib: &Library,
    fragment: Option<(&CompiledShader, &Library)>,
    target: &RenderTargetCfg,
) -> Option<TessMeshPipeline> {
    let key = tess_mesh_key(recipe, stages, meta, target.rasterizer_discard)?;
    let iface = vk_shader::tess_mesh_interface(meta).ok()??;
    let line = |width: u32| MTLSize { width: width as usize, height: 1, depth: 1 };
    let desc = MTL4MeshRenderPipelineDescriptor::new();
    desc.setObjectFunctionDescriptor(Some(&mc_pipe::function_descriptor(lib, &iface.object_function)));
    desc.setMeshFunctionDescriptor(Some(&mc_pipe::function_descriptor(lib, &iface.mesh_function)));
    desc.setPayloadMemoryLength(iface.payload_bytes as usize);
    desc.setMaxTotalThreadgroupsPerMeshGrid(iface.max_mesh_groups as usize);
    desc.setMaxTotalThreadsPerObjectThreadgroup(iface.object_threads as usize);
    desc.setRequiredThreadsPerObjectThreadgroup(line(iface.object_threads));
    desc.setMaxTotalThreadsPerMeshThreadgroup(iface.mesh_threads as usize);
    desc.setRequiredThreadsPerMeshThreadgroup(line(iface.mesh_threads));
    if iface.object_threads % 32 == 0 && iface.object_threads > 0 {
        desc.setObjectThreadgroupSizeIsMultipleOfThreadExecutionWidth(true);
    }
    if iface.mesh_threads % 32 == 0 && iface.mesh_threads > 0 {
        desc.setMeshThreadgroupSizeIsMultipleOfThreadExecutionWidth(true);
    }
    mc_pipe::apply_immutable_pipeline_options(&desc);
    if let Some((f, fs_lib)) = fragment {
        desc.setFragmentFunctionDescriptor(Some(&mc_pipe::function_descriptor(fs_lib, &f.function_name)));
    }
    configure_raster_target(&*desc, target).ok()?;
    let pso = cache
        .render_pipeline(Some(key), &desc)
        .map_err(|e| log::info!(target: "vulkan", "tessellation mesh pipeline unavailable, using compute subdivision: {e}"))
        .ok()?;
    let vertex_meta = tess_vs_stage_metadata(&iface.vertex);
    Some(TessMeshPipeline { pso, iface, vertex_meta })
}
