//! Vulkan shader modules, render passes, framebuffers, pipeline caches, and
//! Metal 4 compute/graphics pipelines unified with `dxil-metal` and `d3d12-metal`.

use crate::format::*;
use crate::resource::VkImageViewObj;
use crate::vk::*;
use metal_core::recipes::{self, ExpectedCacheKey, VulkanHooks};
use metal_core::{device, pipeline as mc_pipe, Device};
use dxil_metal::hash::{hash128, KeyHasher};
use dxil_metal::pso_cache::{self, ComputePipeline, Library, PipelineCache, RenderPipeline};
use dxil_metal::pso_manifest::{
    encode_recipe, PsoRecipe, VulkanBlendAttachment, VulkanRecipe, VulkanStageRef,
    VulkanVertexAttr, VulkanVertexBinding,
};
use dxil_metal::spirv_metal::{vulkan as vk_shader, SpirvHeader};
use dxil_metal::{CompiledShader, ShaderPipeline, ShaderStage};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CStr;
use std::sync::Arc;

pub struct VkShaderModuleObj {
    pub spirv: Vec<u8>,
    pub hash: u128,
}

impl VkShaderModuleObj {
    pub fn new(spirv: Vec<u8>) -> Result<Self, VkResult> {
        let Some(hdr) = SpirvHeader::parse(&spirv) else {
            return Err(VK_ERROR_INITIALIZATION_FAILED);
        };
        if hdr.big_endian {
            return Err(VK_ERROR_INITIALIZATION_FAILED);
        }
        let hash = hash128(&spirv);
        Ok(Self { spirv, hash })
    }
}

pub struct VkPipelineCacheObj;

#[derive(Clone, Copy, Debug)]
pub struct AttachmentDesc {
    pub format: u32,
    pub load_op: u32,
    pub store_op: u32,
    pub stencil_load_op: u32,
    pub stencil_store_op: u32,
}

#[derive(Clone, Debug)]
pub struct SubpassDesc {
    pub color_attachments: Vec<u32>,
    pub resolve_attachments: Vec<u32>,
    pub depth_stencil_attachment: Option<u32>,
}

pub struct VkRenderPassObj {
    pub attachments: Vec<AttachmentDesc>,
    pub subpasses: Vec<SubpassDesc>,
}

pub struct VkFramebufferObj {
    pub _render_pass: Arc<VkRenderPassObj>,
    pub attachments: Vec<Arc<VkImageViewObj>>,
    pub width: u32,
    pub height: u32,
    pub layers: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DepthStencilCfg {
    pub depth_test: bool,
    pub depth_write: bool,
    pub depth_compare: u32,
    pub stencil_test: bool,
    pub front: VkStencilOpState,
    pub back: VkStencilOpState,
}

impl DepthStencilCfg {
    pub fn build(&self, dev: &Device) -> Option<Retained<ProtocolObject<dyn MTLDepthStencilState>>> {
        let desc = MTLDepthStencilDescriptor::new();
        if self.depth_test {
            desc.setDepthCompareFunction(vk_compare_op(self.depth_compare));
            desc.setDepthWriteEnabled(self.depth_write);
        } else {
            desc.setDepthCompareFunction(MTLCompareFunction::Always);
            desc.setDepthWriteEnabled(false);
        }
        if self.stencil_test {
            let make_st = |s: VkStencilOpState| {
                let st = MTLStencilDescriptor::new();
                st.setStencilFailureOperation(vk_stencil_op(s.fail_op));
                st.setDepthFailureOperation(vk_stencil_op(s.depth_fail_op));
                st.setDepthStencilPassOperation(vk_stencil_op(s.pass_op));
                st.setStencilCompareFunction(vk_compare_op(s.compare_op));
                st.setReadMask(s.compare_mask);
                st.setWriteMask(s.write_mask);
                st
            };
            desc.setFrontFaceStencil(Some(&make_st(self.front)));
            desc.setBackFaceStencil(Some(&make_st(self.back)));
        }
        dev.dev.newDepthStencilStateWithDescriptor(&desc)
    }
}

pub struct GraphicsRasterState {
    pub cull_mode: u32,
    pub front_face: u32,
    pub polygon_mode: u32,
    pub depth_clamp: bool,
    pub depth_bounds_test: bool,
    pub min_depth_bounds: f32,
    pub max_depth_bounds: f32,
    pub rasterizer_discard: bool,
    pub depth_bias_enable: bool,
    pub depth_bias_constant: f32,
    pub depth_bias_slope: f32,
    pub depth_bias_clamp: f32,
    pub blend_constants: [f32; 4],
    pub depth_stencil: DepthStencilCfg,
    pub dss: Option<Retained<ProtocolObject<dyn MTLDepthStencilState>>>,
    pub static_viewports: Vec<VkViewport>,
    pub static_scissors: Vec<VkRect2D>,
    pub dynamic_mask: u64,
}

pub struct GraphicsPipelineData {
    pub pso: RenderPipeline,
    pub vs_meta: vk_shader::StageMetadata,
    pub fs_meta: Option<vk_shader::StageMetadata>,
    /// Sorted `(vk_binding, mtl_buffer_slot)` pairs (slots allocated downward from 28).
    pub vertex_slots: Vec<(u32, u8)>,
    pub topology: u32,
    pub raster: GraphicsRasterState,
}

pub struct MeshPipelineData {
    pub pso: RenderPipeline,
    pub task_meta: Option<vk_shader::StageMetadata>,
    pub mesh_meta: vk_shader::StageMetadata,
    pub fs_meta: Option<vk_shader::StageMetadata>,
    pub raster: GraphicsRasterState,
}

pub struct ComputePipelineData {
    pub pso: ComputePipeline,
    pub meta: vk_shader::StageMetadata,
}

pub enum VkPipelineObj {
    Compute(ComputePipelineData),
    Graphics(Box<GraphicsPipelineData>),
    Mesh(Box<MeshPipelineData>),
}

unsafe impl Send for VkPipelineObj {}
unsafe impl Sync for VkPipelineObj {}

pub fn pipeline_key(recipe: &VulkanRecipe, stages: &[&CompiledShader]) -> u128 {
    let encoded = encode_recipe(&PsoRecipe::Vulkan {
        state: Box::new(recipe.clone()),
    });
    let mut h = KeyHasher::new("port-factory/vulkan-pso/v1");
    h.bytes(&encoded);
    for s in stages {
        h.u32(s.stage.to_raw())
            .u128(s.key)
            .u128(hash128(&s.metallib))
            .bytes(s.function_name.as_bytes());
    }
    h.finish()
}

pub fn register_pso_hooks() {
    recipes::register_vulkan_hooks(VulkanHooks {
        expected_key: |recipe, stages| {
            let k = pipeline_key(recipe, stages);
            Ok(if recipe.is_compute() {
                ExpectedCacheKey::Compute(k)
            } else {
                ExpectedCacheKey::Render(k)
            })
        },
        replay: |cache, recipe, stages| {
            let dev = device().ok_or_else(|| "no Metal 4 device".to_string())?;
            recipe.validate_prepared(stages)?;
            match recipe {
                VulkanRecipe::Compute { .. } => {
                    let cs = stages.first().ok_or("missing compute stage")?;
                    link_compute(dev, cache, recipe, cs).map(|_| ())
                }
                VulkanRecipe::Graphics {
                    topology_class,
                    sample_count,
                    color_formats,
                    blend,
                    vertex_bindings,
                    vertex_attrs,
                    alpha_to_coverage,
                    rasterizer_discard,
                    ..
                } => {
                    let vs = stages.first().ok_or("missing vertex stage")?;
                    let fs = stages.get(1).copied();
                    link_graphics(
                        dev,
                        cache,
                        recipe,
                        vs,
                        fs,
                        *topology_class,
                        *sample_count,
                        color_formats,
                        blend,
                        vertex_bindings,
                        vertex_attrs,
                        *alpha_to_coverage,
                        *rasterizer_discard,
                    )
                    .map(|_| ())
                }
                VulkanRecipe::Mesh {
                    task,
                    fragment,
                    sample_count,
                    color_formats,
                    blend,
                    alpha_to_coverage,
                    rasterizer_discard,
                    ..
                } => {
                    let mut idx = 0usize;
                    let ts = if task.is_some() {
                        let s = stages.get(idx).copied().ok_or("missing task stage")?;
                        idx += 1;
                        Some(s)
                    } else {
                        None
                    };
                    let ms = stages.get(idx).copied().ok_or("missing mesh stage")?;
                    idx += 1;
                    let fs = if fragment.is_some() {
                        stages.get(idx).copied()
                    } else {
                        None
                    };
                    link_mesh(
                        dev,
                        cache,
                        recipe,
                        ts,
                        ms,
                        fs,
                        *sample_count,
                        color_formats,
                        blend,
                        *alpha_to_coverage,
                        *rasterizer_discard,
                    )
                    .map(|_| ())
                }
            }
        },
    });
}

fn exact_library(dev: &Device, shader: &CompiledShader) -> Result<Library, String> {
    mc_pipe::exact_library_on(&dev.dev, shader, "Vulkan Metal")
}

fn link_compute(
    dev: &Device,
    cache: &PipelineCache,
    recipe: &VulkanRecipe,
    cs: &CompiledShader,
) -> Result<(ComputePipeline, vk_shader::StageMetadata), String> {
    let meta = vk_shader::validate_artifact(cs)
        .map_err(|e| e.to_string())?
        .clone();
    let [x, y, z] = meta.workgroup_size;
    let total = x
        .checked_mul(y)
        .and_then(|n| n.checked_mul(z))
        .filter(|&n| n > 0)
        .ok_or("invalid Vulkan compute workgroup size")?;
    let limit = dev.dev.maxThreadsPerThreadgroup();
    if x as usize > limit.width || y as usize > limit.height || z as usize > limit.depth {
        return Err("Vulkan compute workgroup exceeds device threadgroup dimensions".into());
    }
    let key = Some(pipeline_key(recipe, &[cs]));
    let lib = exact_library(dev, cs)?;
    let pso = cache
        .compute_pipeline_from_function(key, &*lib, &cs.function_name)
        .map_err(|e| format!("Vulkan compute PSO: {e}"))?;
    let dyn_tg: usize = meta.threadgroup.iter().map(|&(_, n)| n as usize).sum();
    if total as usize > pso.maxTotalThreadsPerThreadgroup()
        || dyn_tg + pso.staticThreadgroupMemoryLength() > dev.dev.maxThreadgroupMemoryLength()
    {
        return Err("Vulkan compute workgroup or shared memory exceeds pipeline limits".into());
    }
    Ok((pso, meta))
}

#[allow(clippy::too_many_arguments)]
fn link_graphics(
    dev: &Device,
    cache: &PipelineCache,
    recipe: &VulkanRecipe,
    vs: &CompiledShader,
    fs: Option<&CompiledShader>,
    topology_class: u8,
    sample_count: u8,
    color_formats: &[u32],
    blend: &[VulkanBlendAttachment],
    vertex_bindings: &[VulkanVertexBinding],
    vertex_attrs: &[VulkanVertexAttr],
    alpha_to_coverage: bool,
    rasterizer_discard: bool,
) -> Result<
    (
        RenderPipeline,
        vk_shader::StageMetadata,
        Option<vk_shader::StageMetadata>,
        Vec<(u32, u8)>,
    ),
    String,
> {
    let vs_meta = vk_shader::validate_artifact(vs)
        .map_err(|e| e.to_string())?
        .clone();
    let fs_meta = fs
        .map(|f| {
            vk_shader::validate_artifact(f)
                .map_err(|e| e.to_string())
                .cloned()
        })
        .transpose()?;

    // Assign each unique vertex buffer binding downward from slot 28 so it never
    // overlaps descriptor buffers (allocated upward from 0), SIZES_BUFFER (29), or
    // PUSH_CONSTANT_BUFFER (30).
    let mut binding_map: BTreeMap<u32, VulkanVertexBinding> = BTreeMap::new();
    for &vb in vertex_bindings {
        binding_map.insert(vb.binding, vb);
    }
    let used_bindings: BTreeSet<u32> = vertex_attrs
        .iter()
        .filter(|a| vs_meta.used_vertex_locations.contains(&a.location))
        .map(|a| a.binding)
        .collect();
    let max_desc = vs_meta.max_buffer_slot.map_or(0usize, |m| m as usize + 1);
    if max_desc + used_bindings.len() > vk_shader::MAX_GENERAL_BUFFERS as usize {
        return Err(format!(
            "vertex shader needs {} descriptor buffers + {} vertex buffers (max 29)",
            max_desc,
            used_bindings.len()
        ));
    }
    let mut vertex_slots: Vec<(u32, u8)> = Vec::with_capacity(used_bindings.len());
    let mut slot_by_binding: BTreeMap<u32, u8> = BTreeMap::new();
    for (rank, &b) in used_bindings.iter().enumerate() {
        let slot = vk_shader::MAX_GENERAL_BUFFERS - 1 - rank as u8;
        vertex_slots.push((b, slot));
        slot_by_binding.insert(b, slot);
    }

    let desc = MTL4RenderPipelineDescriptor::new();
    let vs_lib = exact_library(dev, vs)?;
    desc.setVertexFunctionDescriptor(Some(&mc_pipe::function_descriptor(
        &vs_lib,
        &vs.function_name,
    )));
    if let Some(f) = fs {
        if !rasterizer_discard {
            let fs_lib = exact_library(dev, f)?;
            desc.setFragmentFunctionDescriptor(Some(&mc_pipe::function_descriptor(
                &fs_lib,
                &f.function_name,
            )));
        }
    }
    desc.setInputPrimitiveTopology(topology_class_to_mtl(topology_class));
    let samples = (sample_count as usize).clamp(1, 8);
    unsafe {
        desc.setRasterSampleCount(samples);
    }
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
    if !vertex_slots.is_empty() {
        let vd = MTLVertexDescriptor::new();
        for &(vk_b, mtl_slot) in &vertex_slots {
            let vb = binding_map
                .get(&vk_b)
                .ok_or_else(|| format!("missing vertex binding description {vk_b}"))?;
            let layout = unsafe { vd.layouts().objectAtIndexedSubscript(mtl_slot as usize) };
            unsafe {
                layout.setStride(vb.stride as usize);
                if vb.stride == 0 {
                    layout.setStepFunction(MTLVertexStepFunction::Constant);
                    layout.setStepRate(0);
                } else if vb.per_instance {
                    layout.setStepFunction(MTLVertexStepFunction::PerInstance);
                    layout.setStepRate(1);
                } else {
                    layout.setStepFunction(MTLVertexStepFunction::PerVertex);
                    layout.setStepRate(1);
                }
            }
        }
        for a in vertex_attrs {
            if !vs_meta.used_vertex_locations.contains(&a.location) {
                continue;
            }
            let &mtl_slot = slot_by_binding
                .get(&a.binding)
                .ok_or_else(|| format!("missing vertex slot for binding {}", a.binding))?;
            let fmt = vk_format_to_mtl_vertex(a.format)
                .ok_or_else(|| format!("unsupported Vulkan vertex format {}", a.format))?;
            let attr = unsafe { vd.attributes().objectAtIndexedSubscript(a.location as usize) };
            unsafe {
                attr.setBufferIndex(mtl_slot as usize);
                attr.setOffset(a.offset as usize);
                attr.setFormat(fmt);
            }
        }
        desc.setVertexDescriptor(Some(&vd));
    }

    let mut stage_list = vec![vs];
    if let Some(f) = fs {
        stage_list.push(f);
    }
    let key = Some(pipeline_key(recipe, &stage_list));
    let pso = cache
        .render_pipeline(key, &desc)
        .map_err(|e| format!("Vulkan render PSO: {e}"))?;
    Ok((pso, vs_meta, fs_meta, vertex_slots))
}

#[allow(clippy::too_many_arguments)]
fn link_mesh(
    dev: &Device,
    cache: &PipelineCache,
    recipe: &VulkanRecipe,
    ts: Option<&CompiledShader>,
    ms: &CompiledShader,
    fs: Option<&CompiledShader>,
    sample_count: u8,
    color_formats: &[u32],
    blend: &[VulkanBlendAttachment],
    alpha_to_coverage: bool,
    rasterizer_discard: bool,
) -> Result<
    (
        RenderPipeline,
        Option<vk_shader::StageMetadata>,
        vk_shader::StageMetadata,
        Option<vk_shader::StageMetadata>,
    ),
    String,
> {
    let task_meta = ts
        .map(|t| vk_shader::validate_artifact(t).map_err(|e| e.to_string()).cloned())
        .transpose()?;
    let mesh_meta = vk_shader::validate_artifact(ms)
        .map_err(|e| e.to_string())?
        .clone();
    let fs_meta = fs
        .map(|f| vk_shader::validate_artifact(f).map_err(|e| e.to_string()).cloned())
        .transpose()?;

    let desc = MTL4MeshRenderPipelineDescriptor::new();
    let mut stage_list: Vec<&CompiledShader> = Vec::new();
    if let (Some(t), Some(tm)) = (ts, &task_meta) {
        let lib = exact_library(dev, t)?;
        desc.setObjectFunctionDescriptor(Some(&mc_pipe::function_descriptor(
            &lib,
            &t.function_name,
        )));
        let [tx, ty, tz] = tm.workgroup_size;
        let total = (tx as usize).saturating_mul(ty as usize).saturating_mul(tz as usize).max(1);
        desc.setMaxTotalThreadgroupsPerMeshGrid(1024);
        desc.setMaxTotalThreadsPerObjectThreadgroup(total);
        desc.setRequiredThreadsPerObjectThreadgroup(MTLSize {
            width: tx as usize,
            height: ty as usize,
            depth: tz as usize,
        });
        if tm.task_payload_bytes > 0 {
            desc.setPayloadMemoryLength(tm.task_payload_bytes.next_multiple_of(16) as usize);
        }
        stage_list.push(t);
    }
    let ms_lib = exact_library(dev, ms)?;
    desc.setMeshFunctionDescriptor(Some(&mc_pipe::function_descriptor(
        &ms_lib,
        &ms.function_name,
    )));
    let [mx, my, mz] = mesh_meta.workgroup_size;
    let mtotal = (mx as usize).saturating_mul(my as usize).saturating_mul(mz as usize).max(1);
    desc.setMaxTotalThreadsPerMeshThreadgroup(mtotal);
    desc.setRequiredThreadsPerMeshThreadgroup(MTLSize {
        width: mx as usize,
        height: my as usize,
        depth: mz as usize,
    });
    stage_list.push(ms);
    if let Some(f) = fs {
        if !rasterizer_discard {
            let fs_lib = exact_library(dev, f)?;
            desc.setFragmentFunctionDescriptor(Some(&mc_pipe::function_descriptor(
                &fs_lib,
                &f.function_name,
            )));
        }
        stage_list.push(f);
    }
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
    let key = Some(pipeline_key(recipe, &stage_list));
    let pso = cache
        .render_pipeline(key, &desc)
        .map_err(|e| format!("Vulkan mesh render PSO: {e}"))?;
    Ok((pso, task_meta, mesh_meta, fs_meta))
}

unsafe fn read_specialization(
    ptr: *const VkSpecializationInfo,
) -> Result<Vec<(u32, u32)>, String> {
    if ptr.is_null() {
        return Ok(Vec::new());
    }
    let info = rd(ptr);
    if info.map_entry_count == 0 {
        return Ok(Vec::new());
    }
    if info.p_map_entries.is_null() || (info.data_size > 0 && info.p_data.is_null()) {
        return Err("null specialization pointer".into());
    }
    let mut out = Vec::with_capacity(info.map_entry_count as usize);
    for i in 0..info.map_entry_count as usize {
        let e = rd(info.p_map_entries.add(i));
        let off = e.offset as usize;
        if e.size == 0 || e.size > 4 || off.checked_add(e.size).is_none_or(|end| end > info.data_size)
        {
            return Err(format!(
                "unsupported specialization entry size {} for SpecId {}",
                e.size, e.constant_id
            ));
        }
        let mut buf = [0u8; 4];
        std::ptr::copy_nonoverlapping((info.p_data as *const u8).add(off), buf.as_mut_ptr(), e.size);
        out.push((e.constant_id, u32::from_le_bytes(buf)));
    }
    Ok(out)
}

unsafe fn parse_stage(
    st: &VkPipelineShaderStageCreateInfo,
    module: &VkShaderModuleObj,
    flip_y: bool,
    point_size: bool,
) -> Result<(ShaderStage, VulkanStageRef), String> {
    if st.p_name.is_null() {
        return Err("null shader entry point".into());
    }
    let entry = CStr::from_ptr(st.p_name)
        .to_str()
        .map_err(|_| "non-UTF-8 shader entry point".to_string())?
        .to_owned();
    let stage = match st.stage {
        VK_SHADER_STAGE_VERTEX_BIT => ShaderStage::Vertex,
        VK_SHADER_STAGE_FRAGMENT_BIT => ShaderStage::Fragment,
        VK_SHADER_STAGE_COMPUTE_BIT => ShaderStage::Compute,
        VK_SHADER_STAGE_TASK_BIT_EXT => ShaderStage::Amplification,
        VK_SHADER_STAGE_MESH_BIT_EXT => ShaderStage::Mesh,
        other => return Err(format!("unsupported Vulkan shader stage {other:#x}")),
    };
    let mut spec = read_specialization(st.p_specialization_info)?;
    spec.sort_by_key(|&(id, _)| id);
    if spec.windows(2).any(|w| w[0].0 == w[1].0) {
        return Err("duplicate specialization SpecId".into());
    }
    let sref = VulkanStageRef {
        spirv_hash: module.hash,
        entry,
        specialization: spec,
        optimize: true,
        flip_y: stage == ShaderStage::Vertex && flip_y,
        point_size: stage == ShaderStage::Vertex && point_size,
    };
    sref.options()?;
    Ok((stage, sref))
}

fn compile_stage_live_or_cached(
    pipe: &ShaderPipeline,
    module: &VkShaderModuleObj,
    stage: ShaderStage,
    sref: &VulkanStageRef,
) -> Result<Arc<CompiledShader>, String> {
    let opts = sref.options()?;
    pipe.compile_vulkan(&module.spirv, stage, &opts)
        .map_err(|e| e.to_string())
}

fn record_recipe_if_live(recipe: &VulkanRecipe, blobs: &[(u128, &[u8])]) {
    if !dxil_metal::cache::source_compilation_disabled() {
        if let Some(writer) = recipes::global_writer() {
            if let Err(e) = writer.record_vulkan(recipe, blobs) {
                log::warn!(target: "vulkan", "Vulkan PSO manifest record: {e}");
            }
        }
    }
}

pub unsafe fn create_compute_pipeline(
    dev: &'static Device,
    ci: &VkComputePipelineCreateInfo,
    module: &VkShaderModuleObj,
) -> Result<VkPipelineObj, String> {
    let (stage, sref) = parse_stage(&ci.stage, module, false, false)?;
    if stage != ShaderStage::Compute {
        return Err("expected compute stage for VkComputePipelineCreateInfo".into());
    }
    let recipe = VulkanRecipe::Compute {
        compute: sref.clone(),
    };
    let pipe = ShaderPipeline::vulkan_global().map_err(|e| e.to_string())?;
    let compiled = compile_stage_live_or_cached(pipe, module, stage, &sref)?;
    let cache = mc_pipe::pso_cache()?;
    let link = || link_compute(dev, cache, &recipe, &compiled);
    let (pso, meta) = if dxil_metal::cache::source_compilation_disabled() {
        pso_cache::run_archive_only(link)
            .map_err(|e| format!("Vulkan compute archive-only link failed: {e}"))?
    } else {
        link()?
    };
    record_recipe_if_live(&recipe, &[(module.hash, &module.spirv)]);
    Ok(VkPipelineObj::Compute(ComputePipelineData { pso, meta }))
}

pub unsafe fn create_graphics_pipeline(
    dev: &'static Device,
    ci: &VkGraphicsPipelineCreateInfo,
    lookup_module: impl Fn(u64) -> Option<Arc<VkShaderModuleObj>>,
    render_pass: Option<&VkRenderPassObj>,
) -> Result<VkPipelineObj, String> {
    if ci.stage_count == 0 || ci.p_stages.is_null() {
        return Err("graphics pipeline has no shader stages".into());
    }
    let topology = if !ci.p_input_assembly_state.is_null() {
        rd(ci.p_input_assembly_state).topology
    } else {
        3 // TRIANGLE_LIST
    };
    if vk_topology_to_mtl(topology).is_none() {
        return Err(format!("unsupported Vulkan primitive topology {topology}"));
    }
    let topology_class = vk_topology_class(topology);
    let point_size = topology == 0;

    let mut vs_mod: Option<(Arc<VkShaderModuleObj>, VulkanStageRef)> = None;
    let mut ts_mod: Option<(Arc<VkShaderModuleObj>, VulkanStageRef)> = None;
    let mut ms_mod: Option<(Arc<VkShaderModuleObj>, VulkanStageRef)> = None;
    let mut fs_mod: Option<(Arc<VkShaderModuleObj>, VulkanStageRef)> = None;
    for i in 0..ci.stage_count as usize {
        let st = rd(ci.p_stages.add(i));
        let module = lookup_module(st.module)
            .ok_or_else(|| format!("invalid shader module handle {}", st.module))?;
        let (stage, sref) = parse_stage(&st, &module, true, point_size)?;
        match stage {
            ShaderStage::Vertex => vs_mod = Some((module, sref)),
            ShaderStage::Amplification => ts_mod = Some((module, sref)),
            ShaderStage::Mesh => ms_mod = Some((module, sref)),
            ShaderStage::Fragment => fs_mod = Some((module, sref)),
            _ => return Err(format!("unexpected stage {stage:?} in graphics pipeline")),
        }
    }
    let is_mesh = ms_mod.is_some();
    if is_mesh && vs_mod.is_some() {
        return Err("graphics pipeline cannot mix vertex and mesh stages".into());
    }
    if !is_mesh && ts_mod.is_some() {
        return Err("task stage requires a mesh stage".into());
    }
    if !is_mesh && vs_mod.is_none() {
        return Err("graphics pipeline missing vertex stage".into());
    }

    let mut vertex_bindings = Vec::new();
    let mut vertex_attrs = Vec::new();
    if !is_mesh && !ci.p_vertex_input_state.is_null() {
        let vi = rd(ci.p_vertex_input_state);
        if vi.vertex_binding_description_count > 0 && !vi.p_vertex_binding_descriptions.is_null() {
            for i in 0..vi.vertex_binding_description_count as usize {
                let b = rd(vi.p_vertex_binding_descriptions.add(i));
                vertex_bindings.push(VulkanVertexBinding {
                    binding: b.binding,
                    stride: b.stride,
                    per_instance: b.input_rate != 0,
                });
            }
        }
        if vi.vertex_attribute_description_count > 0
            && !vi.p_vertex_attribute_descriptions.is_null()
        {
            for i in 0..vi.vertex_attribute_description_count as usize {
                let a = rd(vi.p_vertex_attribute_descriptions.add(i));
                vertex_attrs.push(VulkanVertexAttr {
                    location: a.location,
                    binding: a.binding,
                    format: a.format,
                    offset: a.offset,
                });
            }
        }
    }

    let mut color_formats = Vec::new();
    let mut depth_format = 0u32;
    let mut stencil_format = 0u32;
    if let Some(rp) = render_pass {
        let sp = rp
            .subpasses
            .get(ci.subpass as usize)
            .ok_or("invalid subpass index")?;
        for &idx in &sp.color_attachments {
            if idx == VK_ATTACHMENT_UNUSED {
                color_formats.push(0);
            } else if let Some(att) = rp.attachments.get(idx as usize) {
                color_formats.push(att.format);
            } else {
                color_formats.push(0);
            }
        }
        if let Some(ds_idx) = sp.depth_stencil_attachment {
            if let Some(att) = rp.attachments.get(ds_idx as usize) {
                if vk_is_depth_format(att.format) {
                    depth_format = att.format;
                }
                if vk_is_stencil_format(att.format) {
                    stencil_format = att.format;
                }
            }
        }
    } else if let Some(dyn_ren) =
        find_pnext::<VkPipelineRenderingCreateInfo>(ci.p_next, VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO)
    {
        if dyn_ren.color_attachment_count > 0 && !dyn_ren.p_color_attachment_formats.is_null() {
            for i in 0..(dyn_ren.color_attachment_count as usize).min(8) {
                color_formats.push(rd(dyn_ren.p_color_attachment_formats.add(i)));
            }
        }
        depth_format = dyn_ren.depth_attachment_format;
        stencil_format = dyn_ren.stencil_attachment_format;
    }

    let (sample_count, alpha_to_coverage) = if !ci.p_multisample_state.is_null() {
        let ms = rd(ci.p_multisample_state);
        (ms.rasterization_samples.clamp(1, 8) as u8, ms.alpha_to_coverage_enable != 0)
    } else {
        (1, false)
    };

    let mut blend = Vec::new();
    let mut blend_constants = [0.0f32; 4];
    if !ci.p_color_blend_state.is_null() {
        let cb = rd(ci.p_color_blend_state);
        blend_constants = cb.blend_constants;
        if cb.attachment_count > 0 && !cb.p_attachments.is_null() {
            for i in 0..(cb.attachment_count as usize).min(8) {
                let a = rd(cb.p_attachments.add(i));
                blend.push(VulkanBlendAttachment {
                    enable: a.blend_enable != 0,
                    src_color: a.src_color_blend_factor,
                    dst_color: a.dst_color_blend_factor,
                    color_op: a.color_blend_op,
                    src_alpha: a.src_alpha_blend_factor,
                    dst_alpha: a.dst_alpha_blend_factor,
                    alpha_op: a.alpha_blend_op,
                    write_mask: (a.color_write_mask & 0xF) as u8,
                });
            }
        }
    }

    let (
        cull_mode,
        front_face,
        polygon_mode,
        depth_clamp,
        rasterizer_discard,
        depth_bias_enable,
        depth_bias_constant,
        depth_bias_slope,
        depth_bias_clamp,
    ) = if !ci.p_rasterization_state.is_null() {
        let rs = rd(ci.p_rasterization_state);
        (
            rs.cull_mode,
            rs.front_face,
            rs.polygon_mode,
            rs.depth_clamp_enable != 0,
            rs.rasterizer_discard_enable != 0,
            rs.depth_bias_enable != 0,
            rs.depth_bias_constant_factor,
            rs.depth_bias_slope_factor,
            rs.depth_bias_clamp,
        )
    } else {
        (0, 0, 0, false, false, false, 0.0, 0.0, 0.0)
    };

    let (depth_stencil, depth_bounds_test, min_depth_bounds, max_depth_bounds) =
        if !ci.p_depth_stencil_state.is_null() {
            let ds = rd(ci.p_depth_stencil_state);
            (
                DepthStencilCfg {
                    depth_test: ds.depth_test_enable != 0,
                    depth_write: ds.depth_write_enable != 0,
                    depth_compare: ds.depth_compare_op,
                    stencil_test: ds.stencil_test_enable != 0,
                    front: ds.front,
                    back: ds.back,
                },
                ds.depth_bounds_test_enable != 0,
                ds.min_depth_bounds,
                ds.max_depth_bounds,
            )
        } else {
            (DepthStencilCfg::default(), false, 0.0, 1.0)
        };

    let mut static_viewports = Vec::new();
    let mut static_scissors = Vec::new();
    if !ci.p_viewport_state.is_null() {
        let vp = rd(ci.p_viewport_state);
        if vp.viewport_count > 0 && !vp.p_viewports.is_null() {
            for i in 0..vp.viewport_count as usize {
                static_viewports.push(rd(vp.p_viewports.add(i)));
            }
        }
        if vp.scissor_count > 0 && !vp.p_scissors.is_null() {
            for i in 0..vp.scissor_count as usize {
                static_scissors.push(rd(vp.p_scissors.add(i)));
            }
        }
    }

    let mut dynamic_mask = 0u64;
    if !ci.p_dynamic_state.is_null() {
        let ds = rd(ci.p_dynamic_state);
        if ds.dynamic_state_count > 0 && !ds.p_dynamic_states.is_null() {
            for i in 0..ds.dynamic_state_count as usize {
                dynamic_mask |= match rd(ds.p_dynamic_states.add(i)) {
                    VK_DYNAMIC_STATE_VIEWPORT | VK_DYNAMIC_STATE_VIEWPORT_WITH_COUNT => DYN_VIEWPORT,
                    VK_DYNAMIC_STATE_SCISSOR | VK_DYNAMIC_STATE_SCISSOR_WITH_COUNT => DYN_SCISSOR,
                    VK_DYNAMIC_STATE_LINE_WIDTH => DYN_LINE_WIDTH,
                    VK_DYNAMIC_STATE_DEPTH_BIAS => DYN_DEPTH_BIAS,
                    VK_DYNAMIC_STATE_BLEND_CONSTANTS => DYN_BLEND_CONSTANTS,
                    VK_DYNAMIC_STATE_STENCIL_REFERENCE => DYN_STENCIL_REFERENCE,
                    VK_DYNAMIC_STATE_CULL_MODE => DYN_CULL_MODE,
                    VK_DYNAMIC_STATE_FRONT_FACE => DYN_FRONT_FACE,
                    VK_DYNAMIC_STATE_PRIMITIVE_TOPOLOGY => DYN_PRIMITIVE_TOPOLOGY,
                    VK_DYNAMIC_STATE_DEPTH_TEST_ENABLE => DYN_DEPTH_TEST_ENABLE,
                    VK_DYNAMIC_STATE_DEPTH_WRITE_ENABLE => DYN_DEPTH_WRITE_ENABLE,
                    VK_DYNAMIC_STATE_DEPTH_COMPARE_OP => DYN_DEPTH_COMPARE_OP,
                    VK_DYNAMIC_STATE_STENCIL_TEST_ENABLE => DYN_STENCIL_TEST_ENABLE,
                    VK_DYNAMIC_STATE_DEPTH_BIAS_ENABLE => DYN_DEPTH_BIAS_ENABLE,
                    VK_DYNAMIC_STATE_RASTERIZER_DISCARD_ENABLE => DYN_RASTERIZER_DISCARD_ENABLE,
                    VK_DYNAMIC_STATE_DEPTH_BOUNDS => DYN_DEPTH_BOUNDS,
                    VK_DYNAMIC_STATE_DEPTH_BOUNDS_TEST_ENABLE => DYN_DEPTH_BOUNDS_TEST_ENABLE,
                    VK_DYNAMIC_STATE_STENCIL_OP => DYN_STENCIL_OP,
                    VK_DYNAMIC_STATE_POLYGON_MODE_EXT => DYN_POLYGON_MODE,
                    VK_DYNAMIC_STATE_DEPTH_CLAMP_ENABLE_EXT => DYN_DEPTH_CLAMP_ENABLE,
                    VK_DYNAMIC_STATE_DEPTH_CLIP_ENABLE_EXT => DYN_DEPTH_CLIP_ENABLE,
                    _ => 0,
                };
            }
        }
    }

    let dss = depth_stencil.build(dev);
    let raster = GraphicsRasterState {
        cull_mode,
        front_face,
        polygon_mode,
        depth_clamp,
        depth_bounds_test,
        min_depth_bounds,
        max_depth_bounds,
        rasterizer_discard,
        depth_bias_enable,
        depth_bias_constant,
        depth_bias_slope,
        depth_bias_clamp,
        blend_constants,
        depth_stencil,
        dss,
        static_viewports,
        static_scissors,
        dynamic_mask,
    };

    let pipe = ShaderPipeline::vulkan_global().map_err(|e| e.to_string())?;
    let fs_compiled = fs_mod
        .as_ref()
        .map(|(m, r)| compile_stage_live_or_cached(pipe, m, ShaderStage::Fragment, r))
        .transpose()?;
    let cache = mc_pipe::pso_cache()?;

    if let Some((ms_module, ms_ref)) = ms_mod {
        let recipe = VulkanRecipe::Mesh {
            task: ts_mod.as_ref().map(|(_, r)| r.clone()),
            mesh: ms_ref.clone(),
            fragment: fs_mod.as_ref().map(|(_, r)| r.clone()),
            sample_count,
            color_formats: color_formats.clone(),
            blend: blend.clone(),
            depth_format,
            stencil_format,
            alpha_to_coverage,
            rasterizer_discard,
        };
        let ts_compiled = ts_mod
            .as_ref()
            .map(|(m, r)| compile_stage_live_or_cached(pipe, m, ShaderStage::Amplification, r))
            .transpose()?;
        let ms_compiled =
            compile_stage_live_or_cached(pipe, &ms_module, ShaderStage::Mesh, &ms_ref)?;
        let link = || {
            link_mesh(
                dev,
                cache,
                &recipe,
                ts_compiled.as_deref(),
                &ms_compiled,
                fs_compiled.as_deref(),
                sample_count,
                &color_formats,
                &blend,
                alpha_to_coverage,
                rasterizer_discard,
            )
        };
        let (pso, task_meta, mesh_meta, fs_meta) =
            if dxil_metal::cache::source_compilation_disabled() {
                pso_cache::run_archive_only(link)
                    .map_err(|e| format!("Vulkan mesh archive-only link failed: {e}"))?
            } else {
                link()?
            };
        let mut blobs: Vec<(u128, &[u8])> = Vec::new();
        if let Some((m, _)) = &ts_mod {
            blobs.push((m.hash, &m.spirv));
        }
        blobs.push((ms_module.hash, &ms_module.spirv));
        if let Some((m, _)) = &fs_mod {
            blobs.push((m.hash, &m.spirv));
        }
        record_recipe_if_live(&recipe, &blobs);
        return Ok(VkPipelineObj::Mesh(Box::new(MeshPipelineData {
            pso,
            task_meta,
            mesh_meta,
            fs_meta,
            raster,
        })));
    }

    let (vs_module, vs_ref) = vs_mod.unwrap();
    let recipe = VulkanRecipe::Graphics {
        vertex: vs_ref.clone(),
        fragment: fs_mod.as_ref().map(|(_, r)| r.clone()),
        topology_class,
        sample_count,
        color_formats: color_formats.clone(),
        blend: blend.clone(),
        depth_format,
        stencil_format,
        vertex_bindings: vertex_bindings.clone(),
        vertex_attrs: vertex_attrs.clone(),
        alpha_to_coverage,
        rasterizer_discard,
    };
    let vs_compiled =
        compile_stage_live_or_cached(pipe, &vs_module, ShaderStage::Vertex, &vs_ref)?;
    let link = || {
        link_graphics(
            dev,
            cache,
            &recipe,
            &vs_compiled,
            fs_compiled.as_deref(),
            topology_class,
            sample_count,
            &color_formats,
            &blend,
            &vertex_bindings,
            &vertex_attrs,
            alpha_to_coverage,
            rasterizer_discard,
        )
    };
    let (pso, vs_meta, fs_meta, vertex_slots) =
        if dxil_metal::cache::source_compilation_disabled() {
            pso_cache::run_archive_only(link)
                .map_err(|e| format!("Vulkan graphics archive-only link failed: {e}"))?
        } else {
            link()?
        };

    let mut blobs: Vec<(u128, &[u8])> = vec![(vs_module.hash, &vs_module.spirv)];
    if let Some((m, _)) = &fs_mod {
        blobs.push((m.hash, &m.spirv));
    }
    record_recipe_if_live(&recipe, &blobs);

    Ok(VkPipelineObj::Graphics(Box::new(GraphicsPipelineData {
        pso,
        vs_meta,
        fs_meta,
        vertex_slots,
        topology,
        raster,
    })))
}
