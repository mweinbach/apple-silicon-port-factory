//! Vulkan command pools, CPU-recorded command buffers, and Metal 4 replay encoder.
//!
//! Recording commands into a lightweight `Vec<Cmd>` decouples Vulkan's arbitrary
//! bind/state order, reusable command buffers, secondary execution, and mixed
//! render/compute/copy passes from Metal 4 encoder lifetimes. At `vkQueueSubmit`,
//! [`replay_into_metal`] lowers the stream cleanly into one `MTL4CommandBuffer`
//! with a single shared bump-allocated scratch buffer for push constants, runtime
//! array size tables, and `vkCmdUpdateBuffer`.

use crate::blit::{
    self, struct_bytes, BlitParams, ClampMeshIndirectParams, GeomCompactParams,
    PatchRayIndirectParams, PstatsClipGeomParams, PstatsClipPrimsParams, PstatsConstParams,
    PstatsGeomParams, PstatsIndirectDispatchParams, PstatsIndirectDrawParams, PstatsTessParams,
    RtInstancesParams, SampleKind, ScanAddParams, ScanParams, SrcDim, TessCountParams,
    TessEmitParams, TessPrepareIndirectParams, UnpackAttr, UnpackVertsParams, YcbcrParams,
};
use crate::descriptor::{DescriptorValue, VkDescriptorSetObj};
use crate::format::*;
use crate::pipeline::{
    ComputePipelineData, DepthStencilCfg, GraphicsPipelineData, GraphicsRasterState,
    MeshPipelineData, VkFramebufferObj, VkPipelineObj, VkRenderPassObj,
};
use crate::programs::{
    self, GeometryPipelineData, MeshStatsParams, RayTracingPipelineData, TessEvalParams,
    TessGeomFieldMap, TessGeomPipelineData, TessellationPipelineData, RAY_GROUP_HANDLE_SIZE,
    RAY_HANDLE_MAGIC, SCAN_BLOCK,
};
use crate::query::{QueryBacking, VkQueryPoolObj, PIPELINE_STAT_SLOTS};
use crate::raytracing::{self, PreparedBuild, RecordedAsBuild, VkAccelerationStructureObj};
use crate::resource::{VkBufferObj, VkImageObj, VkImageViewObj, VkSamplerObj};
use crate::sync::VkEventObj;
use crate::vk::*;
use dxil_metal::pso_manifest::{VulkanVertexAttr, VulkanVertexBinding};
use dxil_metal::spirv_metal::extensions::arrays;
use dxil_metal::spirv_metal::vulkan::{
    self as vk_shader, ResourceKind, StageMetadata, STATS_BUFFER, TESS_EVAL_PARAMS_SLOT,
    TESS_VS_IN_SLOT, TESS_VS_OUT_SLOT, TESS_VS_PARAMS_SLOT, TESS_VS_VERTEX_INDEX_LOC,
};
use dxil_metal::vulkan_shader::program::{geometry as vk_geom, ray as vk_ray, tessellation as vk_tess};
use metal_core::Device;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSRange;
use objc2_metal::*;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

pub struct VkCommandPoolObj;

#[derive(Clone, Copy)]
pub struct ClearVal {
    pub float32: [f32; 4],
    pub depth: f32,
    pub stencil: u32,
}

impl From<VkClearValue> for ClearVal {
    fn from(v: VkClearValue) -> Self {
        unsafe {
            Self {
                float32: v.color.float32,
                depth: v.depth_stencil.depth,
                stencil: v.depth_stencil.stencil,
            }
        }
    }
}

#[derive(Clone)]
pub struct DynAttachment {
    pub view: Option<Arc<VkImageViewObj>>,
    pub resolve_view: Option<Arc<VkImageViewObj>>,
    pub load_op: u32,
    pub store_op: u32,
    pub clear: ClearVal,
}

#[derive(Clone)]
pub enum Cmd {
    BindPipeline {
        bind_point: u32,
        pipeline: Arc<VkPipelineObj>,
    },
    BindDescriptorSets {
        bind_point: u32,
        first_set: u32,
        sets: Vec<Arc<VkDescriptorSetObj>>,
        dynamic_offsets: HashMap<(u32, u32), u64>,
    },
    PushConstants {
        offset: u32,
        data: Vec<u8>,
    },
    BindVertexBuffers {
        first: u32,
        buffers: Vec<Option<(Arc<VkBufferObj>, u64)>>,
    },
    BindIndexBuffer {
        buffer: Arc<VkBufferObj>,
        offset: u64,
        index_type: u32,
    },
    SetViewport {
        first: u32,
        viewports: Vec<VkViewport>,
    },
    SetScissor {
        first: u32,
        scissors: Vec<VkRect2D>,
    },
    SetCullMode(u32),
    SetFrontFace(u32),
    SetPrimitiveTopology(u32),
    SetDepthBias {
        constant: f32,
        clamp: f32,
        slope: f32,
    },
    SetDepthBiasEnable(bool),
    SetDepthTestEnable(bool),
    SetDepthWriteEnable(bool),
    SetDepthCompareOp(u32),
    SetStencilTestEnable(bool),
    SetStencilReference {
        face_mask: u32,
        reference: u32,
    },
    SetBlendConstants([f32; 4]),
    SetRasterizerDiscard(bool),
    SetPatchControlPoints(u32),
    SetPolygonMode(u32),
    SetDepthClampEnable(bool),
    SetDepthClipEnable(bool),
    SetDepthBounds {
        min: f32,
        max: f32,
    },
    SetDepthBoundsTestEnable(bool),
    SetStencilOp {
        face_mask: u32,
        fail_op: u32,
        pass_op: u32,
        depth_fail_op: u32,
        compare_op: u32,
    },
    BeginRenderPass {
        render_pass: Arc<VkRenderPassObj>,
        framebuffer: Arc<VkFramebufferObj>,
        render_area: VkRect2D,
        clears: Vec<ClearVal>,
    },
    NextSubpass,
    EndRenderPass,
    BeginRendering {
        render_area: VkRect2D,
        layer_count: u32,
        colors: Vec<DynAttachment>,
        depth: Option<DynAttachment>,
        stencil: Option<DynAttachment>,
    },
    EndRendering,
    Draw {
        vertex_count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
    },
    DrawIndexed {
        index_count: u32,
        instance_count: u32,
        first_index: u32,
        vertex_offset: i32,
        first_instance: u32,
    },
    DrawIndirect {
        buffer: Arc<VkBufferObj>,
        offset: u64,
        draw_count: u32,
        stride: u32,
    },
    DrawIndexedIndirect {
        buffer: Arc<VkBufferObj>,
        offset: u64,
        draw_count: u32,
        stride: u32,
    },
    DrawMeshTasks {
        x: u32,
        y: u32,
        z: u32,
    },
    DrawMeshTasksIndirect {
        buffer: Arc<VkBufferObj>,
        offset: u64,
        draw_count: u32,
        stride: u32,
    },
    DrawMeshTasksIndirectCount {
        buffer: Arc<VkBufferObj>,
        offset: u64,
        count_buffer: Arc<VkBufferObj>,
        count_offset: u64,
        max_draw_count: u32,
        stride: u32,
    },
    Dispatch {
        x: u32,
        y: u32,
        z: u32,
    },
    DispatchIndirect {
        buffer: Arc<VkBufferObj>,
        offset: u64,
    },
    TraceRays {
        rgen: VkStridedDeviceAddressRegionKHR,
        miss: VkStridedDeviceAddressRegionKHR,
        hit: VkStridedDeviceAddressRegionKHR,
        call: VkStridedDeviceAddressRegionKHR,
        w: u32,
        h: u32,
        d: u32,
        buffers: Vec<Arc<VkBufferObj>>,
    },
    TraceRaysIndirect {
        rgen: VkStridedDeviceAddressRegionKHR,
        miss: VkStridedDeviceAddressRegionKHR,
        hit: VkStridedDeviceAddressRegionKHR,
        call: VkStridedDeviceAddressRegionKHR,
        indirect_addr: u64,
        buffers: Vec<Arc<VkBufferObj>>,
    },
    CopyBuffer {
        src: Arc<VkBufferObj>,
        dst: Arc<VkBufferObj>,
        regions: Vec<VkBufferCopy>,
    },
    CopyImage {
        src: Arc<VkImageObj>,
        dst: Arc<VkImageObj>,
        regions: Vec<VkImageCopy>,
    },
    CopyBufferToImage {
        src: Arc<VkBufferObj>,
        dst: Arc<VkImageObj>,
        regions: Vec<VkBufferImageCopy>,
    },
    CopyImageToBuffer {
        src: Arc<VkImageObj>,
        dst: Arc<VkBufferObj>,
        regions: Vec<VkBufferImageCopy>,
    },
    BlitImage {
        src: Arc<VkImageObj>,
        dst: Arc<VkImageObj>,
        regions: Vec<VkImageBlit>,
        filter: u32,
    },
    ResolveImage {
        src: Arc<VkImageObj>,
        dst: Arc<VkImageObj>,
        regions: Vec<VkImageResolve>,
    },
    ResetQueryPool {
        pool: Arc<VkQueryPoolObj>,
        first: u32,
        count: u32,
    },
    BeginQuery {
        pool: Arc<VkQueryPoolObj>,
        query: u32,
        flags: u32,
    },
    EndQuery {
        pool: Arc<VkQueryPoolObj>,
        query: u32,
    },
    WriteTimestamp {
        pool: Arc<VkQueryPoolObj>,
        query: u32,
        stage: u32,
    },
    CopyQueryPoolResults {
        pool: Arc<VkQueryPoolObj>,
        first: u32,
        count: u32,
        dst: Arc<VkBufferObj>,
        dst_offset: u64,
        stride: u64,
        flags: u32,
    },
    BuildAccelerationStructures(Vec<RecordedAsBuild>),
    CopyAccelerationStructure {
        src: Arc<VkAccelerationStructureObj>,
        dst: Arc<VkAccelerationStructureObj>,
        compact: bool,
    },
    WriteAccelerationStructuresProperties {
        sources: Vec<Arc<VkAccelerationStructureObj>>,
        query_type: u32,
        pool: Arc<VkQueryPoolObj>,
        first_query: u32,
    },
    FillBuffer {
        dst: Arc<VkBufferObj>,
        offset: u64,
        size: u64,
        data: u32,
    },
    UpdateBuffer {
        dst: Arc<VkBufferObj>,
        offset: u64,
        data: Vec<u8>,
    },
    ClearColorImage {
        image: Arc<VkImageObj>,
        clear: [f32; 4],
        ranges: Vec<VkImageSubresourceRange>,
    },
    ClearDepthStencilImage {
        image: Arc<VkImageObj>,
        depth: f32,
        stencil: u32,
        ranges: Vec<VkImageSubresourceRange>,
    },
    Barrier,
    SetEvent(Arc<VkEventObj>),
    ResetEvent(Arc<VkEventObj>),
    ExecuteCommands(Vec<Vec<Cmd>>),
}

pub struct VkCommandBufferObj {
    pub pool_id: u64,
    pub commands: Mutex<Vec<Cmd>>,
}

impl VkCommandBufferObj {
    pub fn new(pool_id: u64) -> Self {
        Self {
            pool_id,
            commands: Mutex::new(Vec::new()),
        }
    }

    pub fn reset(&self) {
        self.commands.lock().unwrap().clear();
    }

    pub fn push(&self, cmd: Cmd) {
        self.commands.lock().unwrap().push(cmd);
    }

    pub fn snapshot(&self) -> Vec<Cmd> {
        self.commands.lock().unwrap().clone()
    }
}

/// Retains every transient Metal object and `Arc` referenced by an in-flight submission
/// until the queue's `MTLSharedEvent` reaches its completion sequence.
#[derive(Default)]
pub struct SubmissionKeepAlive {
    pub scratch: Vec<Retained<ProtocolObject<dyn MTLBuffer>>>,
    pub temp_textures: Vec<Retained<ProtocolObject<dyn MTLTexture>>>,
    pub residency: Option<Retained<ProtocolObject<dyn MTLResidencySet>>>,
    pub tables: Vec<Retained<ProtocolObject<dyn MTL4ArgumentTable>>>,
    pub dss: Vec<Retained<ProtocolObject<dyn MTLDepthStencilState>>>,
    pub raw_pipelines: Vec<dxil_metal::pso_cache::RenderPipeline>,
    pub array_snapshots: Vec<arrays::metal::Snapshot>,
    pub query_pools: Vec<Arc<VkQueryPoolObj>>,
    pub accel_structs: Vec<Arc<VkAccelerationStructureObj>>,
    pub pipelines: Vec<Arc<VkPipelineObj>>,
    pub buffers: Vec<Arc<VkBufferObj>>,
    pub images: Vec<Arc<VkImageObj>>,
    pub views: Vec<Arc<VkImageViewObj>>,
    pub samplers: Vec<Arc<VkSamplerObj>>,
}

unsafe impl Send for SubmissionKeepAlive {}
unsafe impl Sync for SubmissionKeepAlive {}

struct UploadScratch<'a> {
    dev: &'a Device,
    cur: Option<(Retained<ProtocolObject<dyn MTLBuffer>>, usize)>,
    keep: &'a mut SubmissionKeepAlive,
    residency: Option<Retained<ProtocolObject<dyn MTLResidencySet>>>,
}

impl<'a> UploadScratch<'a> {
    fn new(dev: &'a Device, keep: &'a mut SubmissionKeepAlive) -> Self {
        Self {
            dev,
            cur: None,
            keep,
            residency: None,
        }
    }

    fn ensure_residency(&mut self) -> Result<&ProtocolObject<dyn MTLResidencySet>, String> {
        if self.residency.is_none() {
            let r = self
                .dev
                .dev
                .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
                .map_err(|e| format!("residency set: {e}"))?;
            self.residency = Some(r);
        }
        Ok(self.residency.as_deref().unwrap())
    }

    fn alloc_bytes(&mut self, bytes: &[u8]) -> Result<(Retained<ProtocolObject<dyn MTLBuffer>>, usize), String> {
        let len = bytes.len().max(4);
        let aligned = len.next_multiple_of(256);
        let need_new = match &self.cur {
            Some((buf, used)) => *used + aligned > buf.length(),
            None => true,
        };
        if need_new {
            let cap = aligned.max(64 * 1024);
            let buf = self
                .dev
                .dev
                .newBufferWithLength_options(cap, MTLResourceOptions::StorageModeShared)
                .ok_or("failed to allocate Vulkan upload scratch buffer")?;
            let rset = self.ensure_residency()?;
            rset.addAllocation(ProtocolObject::from_ref(&*buf));
            self.keep.scratch.push(buf.clone());
            self.cur = Some((buf, 0));
        }
        let (buf, used) = self.cur.as_mut().unwrap();
        let off = *used;
        *used += aligned;
        unsafe {
            let dst = (buf.contents().as_ptr() as *mut u8).add(off);
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
            if bytes.len() < len {
                std::ptr::write_bytes(dst.add(bytes.len()), 0, len - bytes.len());
            }
        }
        Ok((buf.clone(), off))
    }

    fn alloc_addr(&mut self, bytes: &[u8]) -> Result<u64, String> {
        let (buf, off) = self.alloc_bytes(bytes)?;
        Ok(buf.gpuAddress().wrapping_add(off as u64))
    }

    fn alloc_zeroed_buf(
        &mut self,
        len: usize,
    ) -> Result<(Retained<ProtocolObject<dyn MTLBuffer>>, usize), String> {
        let len = len.max(4);
        let aligned = len.next_multiple_of(256);
        let need_new = match &self.cur {
            Some((buf, used)) => *used + aligned > buf.length(),
            None => true,
        };
        if need_new {
            let cap = aligned.max(64 * 1024);
            let buf = self
                .dev
                .dev
                .newBufferWithLength_options(cap, MTLResourceOptions::StorageModeShared)
                .ok_or("failed to allocate Vulkan upload scratch buffer")?;
            let rset = self.ensure_residency()?;
            rset.addAllocation(ProtocolObject::from_ref(&*buf));
            self.keep.scratch.push(buf.clone());
            self.cur = Some((buf, 0));
        }
        let (buf, used) = self.cur.as_mut().unwrap();
        let off = *used;
        *used += aligned;
        unsafe {
            std::ptr::write_bytes((buf.contents().as_ptr() as *mut u8).add(off), 0, len);
        }
        Ok((buf.clone(), off))
    }

    fn alloc_zeroed(&mut self, len: usize) -> Result<u64, String> {
        let (buf, off) = self.alloc_zeroed_buf(len)?;
        Ok(buf.gpuAddress().wrapping_add(off as u64))
    }

    fn take_for_flush(&mut self) -> Option<Retained<ProtocolObject<dyn MTLResidencySet>>> {
        self.cur = None;
        self.residency.take().map(|r| {
            r.commit();
            r
        })
    }

    fn finish(self) -> Option<Retained<ProtocolObject<dyn MTLResidencySet>>> {
        if let Some(r) = self.residency {
            r.commit();
            Some(r)
        } else {
            None
        }
    }
}

struct BoundDescriptorSet {
    set: Arc<VkDescriptorSetObj>,
    entries: HashMap<(u32, u32), DescriptorValue>,
}

#[derive(Default)]
struct DescriptorBindState {
    sets: HashMap<u32, BoundDescriptorSet>,
    dynamic_offsets: HashMap<(u32, u32), u64>,
}

struct ActiveRenderPass {
    render_pass: Arc<VkRenderPassObj>,
    framebuffer: Arc<VkFramebufferObj>,
    subpass: usize,
    render_area: VkRect2D,
    clears: Vec<ClearVal>,
}

#[derive(Clone)]
enum SavedRenderTarget {
    Subpass {
        render_pass: Arc<VkRenderPassObj>,
        framebuffer: Arc<VkFramebufferObj>,
        subpass: usize,
        force_store: bool,
        occ: Option<(Arc<VkQueryPoolObj>, u32)>,
    },
    Dynamic {
        render_area: VkRect2D,
        layer_count: u32,
        colors: Vec<DynAttachment>,
        depth: Option<DynAttachment>,
        stencil: Option<DynAttachment>,
        force_store: bool,
        occ: Option<(Arc<VkQueryPoolObj>, u32)>,
    },
}

struct DynamicState {
    viewports: Vec<VkViewport>,
    scissors: Vec<VkRect2D>,
    cull_mode: Option<u32>,
    front_face: Option<u32>,
    topology: Option<u32>,
    depth_bias: Option<(f32, f32, f32)>,
    depth_bias_enable: Option<bool>,
    depth_test: Option<bool>,
    depth_write: Option<bool>,
    depth_compare: Option<u32>,
    stencil_test: Option<bool>,
    stencil_ref_front: Option<u32>,
    stencil_ref_back: Option<u32>,
    blend_constants: Option<[f32; 4]>,
    rasterizer_discard: Option<bool>,
    patch_control_points: Option<u32>,
    polygon_mode: Option<u32>,
    depth_clamp: Option<bool>,
    depth_clip: Option<bool>,
    depth_bounds: Option<(f32, f32)>,
    depth_bounds_test: Option<bool>,
    stencil_op_front: Option<(u32, u32, u32, u32)>,
    stencil_op_back: Option<(u32, u32, u32, u32)>,
}

impl Default for DynamicState {
    fn default() -> Self {
        Self {
            viewports: Vec::new(),
            scissors: Vec::new(),
            cull_mode: None,
            front_face: None,
            topology: None,
            depth_bias: None,
            depth_bias_enable: None,
            depth_test: None,
            depth_write: None,
            depth_compare: None,
            stencil_test: None,
            stencil_ref_front: None,
            stencil_ref_back: None,
            blend_constants: None,
            rasterizer_discard: None,
            patch_control_points: None,
            polygon_mode: None,
            depth_clamp: None,
            depth_clip: None,
            depth_bounds: None,
            depth_bounds_test: None,
            stencil_op_front: None,
            stencil_op_back: None,
        }
    }
}

enum ActiveEncoder {
    None,
    Compute(Retained<ProtocolObject<dyn MTL4ComputeCommandEncoder>>),
    Render(Retained<ProtocolObject<dyn MTL4RenderCommandEncoder>>, u32, u32),
}

/// Queue-owned synchronization bridge that flushes the active `MTL4CommandBuffer`,
/// executes a Metal 3 `MTLCommandBuffer` (for fixed-function patch tessellation,
/// which has no `MTL4` encoder API) gated by `MTLSharedEvent`, and begins a fresh
/// `MTL4CommandBuffer`.
pub trait Mtl3Bridge {
    fn flush_and_run_mtl3(
        &mut self,
        cb: &mut Retained<ProtocolObject<dyn MTL4CommandBuffer>>,
        scratch_residency: Option<Retained<ProtocolObject<dyn MTLResidencySet>>>,
        keep: &mut SubmissionKeepAlive,
        run: &mut dyn FnMut(&ProtocolObject<dyn MTLCommandBuffer>) -> Result<(), String>,
    ) -> Result<(), String>;

    fn flush_and_wait(
        &mut self,
        cb: &mut Retained<ProtocolObject<dyn MTL4CommandBuffer>>,
        scratch_residency: Option<Retained<ProtocolObject<dyn MTLResidencySet>>>,
        keep: &mut SubmissionKeepAlive,
    ) -> Result<(), String>;
}

enum PstatOp {
    Const {
        dst: u64,
        deltas: [u64; 11],
    },
    IndirectDraw {
        dst: u64,
        src: u64,
        draw_count: u32,
        stride: u32,
        topology: u32,
        clip: bool,
    },
    GeomPrims {
        dst: u64,
        draw_addr: u64,
        threads: u32,
        out_arity: u32,
        clip: bool,
        compact: bool,
    },
    Tess {
        dst: u64,
        factors_addr: u64,
        patch_count: u32,
        is_quad: bool,
        clip: bool,
        spacing: u32,
    },
    ClipGeom {
        dst: u64,
        vert_addr: u64,
        idx_addr: u64,
        draw_addr: u64,
        threads: u32,
        pos_word_off: u32,
        vert_stride: u32,
        out_arity: u32,
        depth_clamp: bool,
        /// When non-zero, `draw_addr` points to a single compacted indirect draw and
        /// this holds `(clip_ind_addr, clip_tg)` for indirect parallel clipping.
        compact_indirect: Option<(u64, u32)>,
    },
}

struct Encoder<'a> {
    dev: &'static Device,
    cb: &'a mut Retained<ProtocolObject<dyn MTL4CommandBuffer>>,
    bridge: &'a mut dyn Mtl3Bridge,
    scratch: UploadScratch<'a>,
    enc: ActiveEncoder,
    pending_queue_barrier: bool,
    compute_pipe: Option<Arc<VkPipelineObj>>,
    graphics_pipe: Option<Arc<VkPipelineObj>>,
    ray_tracing_pipe: Option<Arc<VkPipelineObj>>,
    compute_desc: DescriptorBindState,
    graphics_desc: DescriptorBindState,
    ray_tracing_desc: DescriptorBindState,
    push_constants: [u8; 4096],
    vertex_buffers: HashMap<u32, (Arc<VkBufferObj>, u64)>,
    index_buffer: Option<(Arc<VkBufferObj>, u64, u32)>,
    dyn_state: DynamicState,
    active_rp: Option<ActiveRenderPass>,
    saved_render: Option<SavedRenderTarget>,
    paused_render: bool,
    has_depth_att: bool,
    has_stencil_att: bool,
    active_vis_chunk: Option<(usize, usize)>,
    active_pstats: Option<(Arc<VkQueryPoolObj>, u32)>,
    encoder_had_ts: bool,
    render_ts_count: u32,
    pending_ts_resolves: Vec<(Arc<VkQueryPoolObj>, u32)>,
    pending_pstat_ops: Vec<PstatOp>,
    pending_avail: Vec<(Arc<VkQueryPoolObj>, u32)>,
    resolved_ycbcr: HashSet<usize>,
}

const COMPUTE_STAGES: MTLStages = MTLStages::Dispatch
    .union(MTLStages::Blit)
    .union(MTLStages::AccelerationStructure);
const RENDER_STAGES: MTLStages = MTLStages::Vertex
    .union(MTLStages::Fragment)
    .union(MTLStages::Object)
    .union(MTLStages::Mesh);

fn retain_query_pool(keep: &mut SubmissionKeepAlive, pool: &Arc<VkQueryPoolObj>) {
    if !keep.query_pools.iter().any(|p| Arc::ptr_eq(p, pool)) {
        keep.query_pools.push(Arc::clone(pool));
    }
}

fn find_first_occlusion_query(cmds: &[Cmd], stop_at_next_subpass: bool) -> Option<(Arc<VkQueryPoolObj>, u32)> {
    for c in cmds {
        match c {
            Cmd::BeginQuery { pool, query, .. } if pool.query_type == VK_QUERY_TYPE_OCCLUSION => {
                return Some((Arc::clone(pool), *query));
            }
            Cmd::EndRenderPass | Cmd::EndRendering => break,
            Cmd::NextSubpass if stop_at_next_subpass => break,
            Cmd::ExecuteCommands(lists) => {
                for sub in lists {
                    if let Some(found) = find_first_occlusion_query(sub, false) {
                        return Some(found);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn pass_may_pause(cmds: &[Cmd], stop_at_next_subpass: bool) -> bool {
    for c in cmds {
        match c {
            Cmd::DrawMeshTasksIndirectCount { .. } => return true,
            Cmd::BeginQuery { pool, .. }
                if pool.query_type == VK_QUERY_TYPE_PIPELINE_STATISTICS
                    && pool.pipeline_stats_mask()
                        & VK_QUERY_PIPELINE_STATISTIC_CLIPPING_PRIMITIVES_BIT
                        != 0 =>
            {
                return true;
            }
            Cmd::BindPipeline { pipeline, .. }
                if !matches!(
                    **pipeline,
                    VkPipelineObj::Compute(_) | VkPipelineObj::Graphics(_) | VkPipelineObj::Mesh(_)
                ) =>
            {
                return true;
            }
            Cmd::BindDescriptorSets { sets, .. } => {
                if sets.iter().any(|s| {
                    s.entries
                        .lock()
                        .unwrap()
                        .values()
                        .any(|v| matches!(v, DescriptorValue::Image { view: Some(iv), .. } if iv.ycbcr.is_some()))
                }) {
                    return true;
                }
            }
            Cmd::EndRenderPass | Cmd::EndRendering => break,
            Cmd::NextSubpass if stop_at_next_subpass => break,
            Cmd::ExecuteCommands(lists) => {
                if lists.iter().any(|sub| pass_may_pause(sub, false)) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

fn effective_store_action(
    tex: &ProtocolObject<dyn MTLTexture>,
    store_op: u32,
    has_resolve: bool,
    force_store: bool,
) -> MTLStoreAction {
    let can_store = tex.storageMode() != MTLStorageMode::Memoryless;
    if has_resolve {
        if store_op == 0 || (force_store && can_store) {
            MTLStoreAction::StoreAndMultisampleResolve
        } else {
            MTLStoreAction::MultisampleResolve
        }
    } else if force_store && can_store {
        MTLStoreAction::Store
    } else {
        vk_store_op(store_op)
    }
}

impl<'a> Encoder<'a> {
    fn pause_render_encoder(&mut self) {
        if matches!(self.enc, ActiveEncoder::Render(..)) && self.saved_render.is_some() {
            self.end_encoder();
            self.paused_render = true;
        }
    }

    fn resume_render_encoder(&mut self) -> Result<(), String> {
        if !self.paused_render {
            return Ok(());
        }
        self.paused_render = false;
        let Some(saved) = self.saved_render.clone() else {
            return Ok(());
        };
        match saved {
            SavedRenderTarget::Subpass {
                render_pass,
                framebuffer,
                subpass,
                force_store,
                occ,
            } => self.open_render_subpass(
                &render_pass,
                &framebuffer,
                subpass,
                &[],
                occ,
                true,
                force_store,
            ),
            SavedRenderTarget::Dynamic {
                render_area,
                layer_count,
                colors,
                depth,
                stencil,
                force_store,
                occ,
            } => self.open_dynamic_rendering(
                render_area,
                layer_count,
                &colors,
                depth.as_ref(),
                stencil.as_ref(),
                occ,
                true,
                force_store,
            ),
        }
    }

    fn desc_state(&self, bind_point: u32) -> &DescriptorBindState {
        match bind_point {
            VK_PIPELINE_BIND_POINT_COMPUTE => &self.compute_desc,
            VK_PIPELINE_BIND_POINT_RAY_TRACING_KHR => &self.ray_tracing_desc,
            _ => &self.graphics_desc,
        }
    }

    fn ensure_ycbcr_for_desc(&mut self, bind_point: u32) -> Result<(), String> {
        let desc_state = self.desc_state(bind_point);
        let mut todo: Vec<Arc<VkImageViewObj>> = Vec::new();
        for bs in desc_state.sets.values() {
            for val in bs.entries.values() {
                if let DescriptorValue::Image { view: Some(v), .. } = val {
                    let key = Arc::as_ptr(v) as usize;
                    if v.needs_ycbcr_resolve() && !self.resolved_ycbcr.contains(&key) {
                        if !todo.iter().any(|t| Arc::ptr_eq(t, v)) {
                            todo.push(Arc::clone(v));
                        }
                    }
                }
            }
        }
        if todo.is_empty() {
            return Ok(());
        }
        let was_render = matches!(self.enc, ActiveEncoder::Render(..));
        if was_render {
            self.pause_render_encoder();
        }
        let was_compute = matches!(self.enc, ActiveEncoder::Compute(_));
        self.ensure_compute()?;
        if was_compute {
            let ActiveEncoder::Compute(ref e) = self.enc else {
                unreachable!();
            };
            e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                COMPUTE_STAGES,
                MTLStages::Dispatch,
                MTL4VisibilityOptions::Device,
            );
        }
        let pso = blit::compute_pipeline_for(self.dev, "vk_ycbcr_to_rgba")?;
        let slice_view = |tex: &Retained<ProtocolObject<dyn MTLTexture>>,
                          mip: u32,
                          layer: u32|
         -> Result<Retained<ProtocolObject<dyn MTLTexture>>, String> {
            if tex.textureType() == MTLTextureType::Type2D
                && tex.mipmapLevelCount() == 1
                && mip == 0
                && layer == 0
            {
                return Ok(tex.clone());
            }
            unsafe {
                tex.newTextureViewWithPixelFormat_textureType_levels_slices(
                    tex.pixelFormat(),
                    MTLTextureType::Type2D,
                    NSRange {
                        location: mip as usize,
                        length: 1,
                    },
                    NSRange {
                        location: layer as usize,
                        length: 1,
                    },
                )
            }
            .ok_or_else(|| "failed to create 2D slice view for YCbCr resolve".into())
        };
        for v in todo {
            let Some(ref conv) = v.ycbcr else { continue };
            let p0_base = v.image.plane_mtl(0).ok_or("missing YCbCr plane 0")?;
            let p1_base = if conv.info.plane_count >= 2 {
                v.image.plane_mtl(1).ok_or("missing YCbCr plane 1")?
            } else {
                p0_base
            };
            let p2_base = if conv.info.plane_count >= 3 {
                v.image.plane_mtl(2).ok_or("missing YCbCr plane 2")?
            } else {
                p1_base
            };
            for m in 0..v.level_count {
                let src_mip = v.base_mip + m;
                let w = (v.image.extent.width >> src_mip).max(1);
                let h = (v.image.extent.height >> src_mip).max(1);
                for l in 0..v.layer_count {
                    let src_layer = v.base_layer + l;
                    let t0 = slice_view(p0_base, src_mip, src_layer)?;
                    let t1 = slice_view(p1_base, src_mip, src_layer)?;
                    let t2 = slice_view(p2_base, src_mip, src_layer)?;
                    let td = slice_view(&v.texture, m, l)?;
                    for (sub, base) in [
                        (&t0, p0_base),
                        (&t1, p1_base),
                        (&t2, p2_base),
                        (&td, &v.texture),
                    ] {
                        if !std::ptr::eq(Retained::as_ptr(sub), Retained::as_ptr(base)) {
                            let rset = self.scratch.ensure_residency()?;
                            rset.addAllocation(ProtocolObject::from_ref(&**sub));
                            self.scratch.keep.temp_textures.push(sub.clone());
                        }
                    }
                    let params = YcbcrParams {
                        width: w,
                        height: h,
                        fmt_kind: conv.info.fmt_kind,
                        bit_depth: conv.info.bit_depth,
                        model: conv.ycbcr_model,
                        range: conv.ycbcr_range,
                        sub_x: conv.info.sub_x,
                        sub_y: conv.info.sub_y,
                        x_off: conv.x_chroma_offset,
                        y_off: conv.y_chroma_offset,
                        chroma_filter: conv.chroma_filter,
                        _pad: 0,
                        swizzle: conv.components,
                    };
                    let addr = self.scratch.alloc_addr(struct_bytes(&params))?;
                    let atd = MTL4ArgumentTableDescriptor::new();
                    atd.setInitializeBindings(true);
                    atd.setMaxBufferBindCount(1);
                    atd.setMaxTextureBindCount(4);
                    let table = self
                        .dev
                        .dev
                        .newArgumentTableWithDescriptor_error(&atd)
                        .map_err(|e| format!("YCbCr argument table: {e}"))?;
                    unsafe {
                        table.setAddress_atIndex(addr, 0);
                        table.setTexture_atIndex(t0.gpuResourceID(), 0);
                        table.setTexture_atIndex(t1.gpuResourceID(), 1);
                        table.setTexture_atIndex(t2.gpuResourceID(), 2);
                        table.setTexture_atIndex(td.gpuResourceID(), 3);
                    }
                    let ActiveEncoder::Compute(ref e) = self.enc else {
                        unreachable!();
                    };
                    e.setComputePipelineState(&pso);
                    e.setArgumentTable(Some(&table));
                    let gx = (w as usize).div_ceil(8).max(1);
                    let gy = (h as usize).div_ceil(8).max(1);
                    e.dispatchThreadgroups_threadsPerThreadgroup(
                        MTLSize {
                            width: gx,
                            height: gy,
                            depth: 1,
                        },
                        MTLSize {
                            width: 8,
                            height: 8,
                            depth: 1,
                        },
                    );
                    self.scratch.keep.tables.push(table);
                }
            }
            v.mark_ycbcr_resolved();
            self.resolved_ycbcr.insert(Arc::as_ptr(&v) as usize);
            self.scratch.keep.views.push(v);
        }
        let ActiveEncoder::Compute(ref e) = self.enc else {
            unreachable!();
        };
        e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
            MTLStages::Dispatch,
            COMPUTE_STAGES,
            MTL4VisibilityOptions::Device,
        );
        if was_render {
            self.end_encoder();
        }
        Ok(())
    }

    fn desc_has_ycbcr(&self, is_compute: bool) -> bool {
        let d = if is_compute {
            &self.compute_desc
        } else {
            &self.graphics_desc
        };
        d.sets.values().any(|bs| {
            bs.entries
                .values()
                .any(|v| matches!(v, DescriptorValue::Image { view: Some(iv), .. } if iv.ycbcr.is_some()))
        })
    }

    fn dispatch_util_1d(
        &mut self,
        name: &'static str,
        params: &[u8],
        threads: u32,
    ) -> Result<(), String> {
        let pso = blit::compute_pipeline_for(self.dev, name)?;
        let addr = self.scratch.alloc_addr(params)?;
        let atd = MTL4ArgumentTableDescriptor::new();
        atd.setInitializeBindings(true);
        atd.setMaxBufferBindCount(1);
        let table = self
            .dev
            .dev
            .newArgumentTableWithDescriptor_error(&atd)
            .map_err(|e| format!("util argument table ({name}): {e}"))?;
        unsafe {
            table.setAddress_atIndex(addr, 0);
        }
        self.ensure_compute()?;
        let ActiveEncoder::Compute(ref e) = self.enc else {
            unreachable!();
        };
        e.setComputePipelineState(&pso);
        e.setArgumentTable(Some(&table));
        let n = (threads as usize).max(1);
        let tg = self
            .dev
            .profile
            .util_tg_for(n.min(u32::MAX as usize) as u32, pso.maxTotalThreadsPerThreadgroup());
        let groups = n.div_ceil(tg);
        e.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize {
                width: groups,
                height: 1,
                depth: 1,
            },
            MTLSize {
                width: tg,
                height: 1,
                depth: 1,
            },
        );
        self.scratch.keep.tables.push(table);
        Ok(())
    }

    fn dispatch_util_groups(
        &mut self,
        name: &'static str,
        params: &[u8],
        groups: u32,
        tg: u32,
    ) -> Result<(), String> {
        let pso = blit::compute_pipeline_for(self.dev, name)?;
        let addr = self.scratch.alloc_addr(params)?;
        let atd = MTL4ArgumentTableDescriptor::new();
        atd.setInitializeBindings(true);
        atd.setMaxBufferBindCount(1);
        let table = self
            .dev
            .dev
            .newArgumentTableWithDescriptor_error(&atd)
            .map_err(|e| format!("util argument table ({name}): {e}"))?;
        unsafe { table.setAddress_atIndex(addr, 0) };
        self.ensure_compute()?;
        let ActiveEncoder::Compute(ref e) = self.enc else {
            unreachable!();
        };
        e.setComputePipelineState(&pso);
        e.setArgumentTable(Some(&table));
        e.dispatchThreadgroups_threadsPerThreadgroup(
            MTLSize {
                width: groups.max(1) as usize,
                height: 1,
                depth: 1,
            },
            MTLSize {
                width: tg.max(1) as usize,
                height: 1,
                depth: 1,
            },
        );
        self.scratch.keep.tables.push(table);
        Ok(())
    }

    fn dispatch_util_indirect(
        &mut self,
        name: &'static str,
        params: &[u8],
        ind_addr: u64,
        tg: u32,
    ) -> Result<(), String> {
        let pso = blit::compute_pipeline_for(self.dev, name)?;
        let addr = self.scratch.alloc_addr(params)?;
        let atd = MTL4ArgumentTableDescriptor::new();
        atd.setInitializeBindings(true);
        atd.setMaxBufferBindCount(1);
        let table = self
            .dev
            .dev
            .newArgumentTableWithDescriptor_error(&atd)
            .map_err(|e| format!("util argument table ({name}): {e}"))?;
        unsafe { table.setAddress_atIndex(addr, 0) };
        self.ensure_compute()?;
        let ActiveEncoder::Compute(ref e) = self.enc else {
            unreachable!();
        };
        e.setComputePipelineState(&pso);
        e.setArgumentTable(Some(&table));
        unsafe {
            e.dispatchThreadgroupsWithIndirectBuffer_threadsPerThreadgroup(
                ind_addr,
                MTLSize {
                    width: tg.max(1) as usize,
                    height: 1,
                    depth: 1,
                },
            );
        }
        self.scratch.keep.tables.push(table);
        Ok(())
    }

    fn util_indirect_tg(&self, name: &'static str) -> Result<u32, String> {
        let pso = blit::compute_pipeline_for(self.dev, name)?;
        Ok(self
            .dev
            .profile
            .util_tg_for(u32::MAX, pso.maxTotalThreadsPerThreadgroup()) as u32)
    }

    /// Deterministic multi-level SIMD/threadgroup exclusive prefix scan (block = 256).
    /// `totals_addr` must point to a zeroed `u32[2]` (`[total, overflow]`).
    #[allow(clippy::too_many_arguments)]
    fn encode_prefix_scan(
        &mut self,
        src_addr: u64,
        dst_addr: u64,
        max_count: u32,
        count_addr: u64,
        count_mul: u32,
        src_stride: u32,
        totals_addr: u64,
    ) -> Result<(), String> {
        if max_count == 0 {
            return Ok(());
        }
        let groups = max_count.div_ceil(SCAN_BLOCK);
        let (sums_addr, block_offs_addr) = if groups > 1 {
            let bytes = (groups as usize)
                .checked_mul(4)
                .ok_or("prefix scan scratch overflow")?;
            (self.scratch.alloc_zeroed(bytes)?, self.scratch.alloc_zeroed(bytes)?)
        } else {
            (0, 0)
        };
        let sp = ScanParams {
            src_addr,
            dst_addr,
            sums_addr,
            totals_addr,
            count_addr,
            count: max_count,
            count_mul,
            src_stride,
            is_top: u32::from(groups == 1),
        };
        self.dispatch_util_groups("vk_scan_blocks", struct_bytes(&sp), groups, SCAN_BLOCK)?;
        self.compute_dispatch_barrier();
        if groups > 1 {
            self.encode_prefix_scan(sums_addr, block_offs_addr, groups, 0, 1, 1, totals_addr)?;
            let ap = ScanAddParams {
                dst_addr,
                block_offs_addr,
                totals_addr,
                count_addr,
                count: max_count,
                count_mul,
            };
            self.dispatch_util_groups("vk_scan_add", struct_bytes(&ap), groups, SCAN_BLOCK)?;
            self.compute_dispatch_barrier();
        }
        Ok(())
    }

    /// Compacts per-invocation geometry index slices into one submission-ordered
    /// index buffer + one `MTLDrawPrimitivesIndirectArguments` (plus an optional
    /// indirect dispatch record for parallel primitive clipping).
    #[allow(clippy::too_many_arguments)]
    fn compact_geometry_draws(
        &mut self,
        draws_addr: u64,
        src_idx_addr: u64,
        idx_bytes: usize,
        max_threads: u32,
        count_addr: u64,
        count_mul: u32,
        out_arity: u32,
        clip_tg: Option<u32>,
    ) -> Result<(u64, u64, u64), String> {
        let offsets_bytes = (max_threads.max(1) as usize)
            .checked_mul(4)
            .ok_or("geometry compaction offset overflow")?;
        let offsets_addr = self.scratch.alloc_zeroed(offsets_bytes)?;
        let totals_addr = self.scratch.alloc_zeroed(8)?;
        let compact_idx_addr = self.scratch.alloc_zeroed(idx_bytes)?;
        let compact_draw_addr = self.scratch.alloc_zeroed(16)?;
        let clip_ind_addr = if clip_tg.is_some() {
            self.scratch.alloc_zeroed(12)?
        } else {
            0
        };
        self.encode_prefix_scan(
            draws_addr,
            offsets_addr,
            max_threads,
            count_addr,
            count_mul,
            6,
            totals_addr,
        )?;
        let cp = GeomCompactParams {
            draws_addr,
            offsets_addr,
            src_idx_addr,
            dst_idx_addr: compact_idx_addr,
            totals_addr,
            compact_draw_addr,
            clip_ind_addr,
            count_addr,
            threads: max_threads,
            count_mul,
            out_arity,
            clip_tg: clip_tg.unwrap_or(0),
        };
        self.dispatch_util_1d("vk_geom_compact", struct_bytes(&cp), max_threads.max(1))?;
        Ok((compact_draw_addr, compact_idx_addr, clip_ind_addr))
    }
    fn end_encoder(&mut self) {
        let had_ts = std::mem::take(&mut self.encoder_had_ts);
        self.render_ts_count = 0;
        self.active_vis_chunk = None;
        match std::mem::replace(&mut self.enc, ActiveEncoder::None) {
            ActiveEncoder::None => {}
            ActiveEncoder::Compute(e) => {
                if had_ts {
                    e.barrierAfterStages_beforeQueueStages_visibilityOptions(
                        MTLStages::All,
                        MTLStages::All,
                        MTL4VisibilityOptions::Device,
                    );
                }
                e.endEncoding();
                self.pending_queue_barrier = true;
            }
            ActiveEncoder::Render(e, _, _) => {
                if had_ts {
                    e.barrierAfterStages_beforeQueueStages_visibilityOptions(
                        MTLStages::All,
                        MTLStages::All,
                        MTL4VisibilityOptions::Device,
                    );
                }
                e.endEncoding();
                self.pending_queue_barrier = true;
            }
        }
    }

    fn active_pstats_addr(&self) -> Option<(u32, u64)> {
        let (pool, query) = self.active_pstats.as_ref()?;
        let (mask, results, off) = pool.pipeline_stats_slot(*query)?;
        Some((mask, results.gpuAddress().wrapping_add(off as u64)))
    }

    fn active_frag_stats_slot(
        &self,
    ) -> Option<(
        Arc<VkQueryPoolObj>,
        Retained<ProtocolObject<dyn MTLBuffer>>,
        usize,
        u64,
    )> {
        let (pool, query) = self.active_pstats.as_ref()?;
        let (mask, results, off) = pool.pipeline_stats_slot(*query)?;
        if mask & VK_QUERY_PIPELINE_STATISTIC_FRAGMENT_SHADER_INVOCATIONS_BIT == 0 {
            return None;
        }
        let foff = off + 7 * 8;
        Some((
            Arc::clone(pool),
            results.clone(),
            foff,
            results.gpuAddress().wrapping_add(foff as u64),
        ))
    }

    fn retain_active_pstats(&mut self) {
        if let Some((ref pool, _)) = self.active_pstats {
            retain_query_pool(&mut self.scratch.keep, pool);
        }
    }

    fn current_depth_clamp(&self, r: &GraphicsRasterState) -> bool {
        let dc = if r.dynamic_mask & DYN_DEPTH_CLAMP_ENABLE != 0 {
            self.dyn_state.depth_clamp.unwrap_or(r.depth_clamp)
        } else {
            r.depth_clamp
        };
        let depth_clip = if r.dynamic_mask & DYN_DEPTH_CLIP_ENABLE != 0 {
            self.dyn_state.depth_clip.unwrap_or(!dc)
        } else {
            !dc
        };
        !depth_clip
    }

    fn record_pstat_const(&mut self, deltas: [u64; 11]) {
        let Some((mask, dst)) = self.active_pstats_addr() else {
            return;
        };
        if mask == 0 || deltas.iter().all(|&v| v == 0) {
            return;
        }
        if let Some(PstatOp::Const {
            dst: prev_dst,
            deltas: prev,
        }) = self.pending_pstat_ops.last_mut()
        {
            if *prev_dst == dst {
                for (a, b) in prev.iter_mut().zip(deltas) {
                    *a = a.wrapping_add(b);
                }
                return;
            }
        }
        self.pending_pstat_ops.push(PstatOp::Const { dst, deltas });
    }

    fn current_graphics_topology_and_discard(&self) -> Option<(u32, bool)> {
        let VkPipelineObj::Graphics(ref g) = *self.graphics_pipe.as_deref()? else {
            return None;
        };
        let topology = if g.raster.dynamic_mask & DYN_PRIMITIVE_TOPOLOGY != 0 {
            self.dyn_state.topology.unwrap_or(g.topology)
        } else {
            g.topology
        };
        let discard = if g.raster.dynamic_mask & DYN_RASTERIZER_DISCARD_ENABLE != 0 {
            self.dyn_state
                .rasterizer_discard
                .unwrap_or(g.raster.rasterizer_discard)
        } else {
            g.raster.rasterizer_discard
        };
        Some((topology, discard))
    }

    fn compute_dispatch_barrier(&self) {
        if let ActiveEncoder::Compute(ref e) = self.enc {
            e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                MTLStages::Dispatch,
                MTLStages::Dispatch,
                MTL4VisibilityOptions::Device,
            );
        }
    }

    fn flush_pending_queries(&mut self) -> Result<(), String> {
        if self.pending_ts_resolves.is_empty()
            && self.pending_pstat_ops.is_empty()
            && self.pending_avail.is_empty()
        {
            return Ok(());
        }
        debug_assert!(matches!(self.enc, ActiveEncoder::None));
        let resolves = std::mem::take(&mut self.pending_ts_resolves);
        for (pool, query) in &resolves {
            if let Some((heap, local, results, off)) = pool.timestamp_slot(*query) {
                unsafe {
                    self.cb
                        .resolveCounterHeap_withRange_intoBuffer_waitFence_updateFence(
                            heap,
                            NSRange {
                                location: local,
                                length: 1,
                            },
                            MTL4BufferRange {
                                bufferAddress: results.gpuAddress().wrapping_add(off as u64),
                                length: 8,
                            },
                            None,
                            None,
                        );
                }
            }
        }
        if !resolves.is_empty() {
            self.pending_queue_barrier = true;
        }
        let pstat_ops = std::mem::take(&mut self.pending_pstat_ops);
        if !pstat_ops.is_empty() {
            // Every pipeline-statistics utility kernel accumulates atomically, so all
            // pending ops execute concurrently behind a single trailing Dispatch->Blit barrier.
            for op in pstat_ops {
                match op {
                    PstatOp::Const { dst, deltas } => {
                        let p = PstatsConstParams { dst, d: deltas };
                        self.dispatch_util_1d("vk_pstats_add_const", struct_bytes(&p), 1)?;
                    }
                    PstatOp::IndirectDraw {
                        dst,
                        src,
                        draw_count,
                        stride,
                        topology,
                        clip,
                    } => {
                        let p = PstatsIndirectDrawParams {
                            dst,
                            src,
                            draw_count,
                            stride,
                            topology,
                            clip: u32::from(clip),
                        };
                        self.dispatch_util_1d(
                            "vk_pstats_add_indirect_draw",
                            struct_bytes(&p),
                            draw_count.max(1),
                        )?;
                    }
                    PstatOp::GeomPrims {
                        dst,
                        draw_addr,
                        threads,
                        out_arity,
                        clip,
                        compact,
                    } => {
                        let p = PstatsGeomParams {
                            dst,
                            draw_addr,
                            threads,
                            out_arity,
                            clip: u32::from(clip),
                            compact: u32::from(compact),
                        };
                        self.dispatch_util_1d(
                            "vk_pstats_add_geom_prims",
                            struct_bytes(&p),
                            if compact { 1 } else { threads.max(1) },
                        )?;
                    }
                    PstatOp::Tess {
                        dst,
                        factors_addr,
                        patch_count,
                        is_quad,
                        clip,
                        spacing,
                    } => {
                        let p = PstatsTessParams {
                            dst,
                            factors_addr,
                            patch_count,
                            is_quad: u32::from(is_quad),
                            clip: u32::from(clip),
                            spacing,
                        };
                        self.dispatch_util_1d(
                            "vk_pstats_add_tess",
                            struct_bytes(&p),
                            patch_count.max(1),
                        )?;
                    }
                    PstatOp::ClipGeom {
                        dst,
                        vert_addr,
                        idx_addr,
                        draw_addr,
                        threads,
                        pos_word_off,
                        vert_stride,
                        out_arity,
                        depth_clamp,
                        compact_indirect,
                    } => {
                        let p = PstatsClipGeomParams {
                            dst,
                            vert_addr,
                            idx_addr,
                            draw_addr,
                            threads,
                            pos_word_off,
                            vert_stride,
                            out_arity,
                            depth_clamp: u32::from(depth_clamp),
                            compact: u32::from(compact_indirect.is_some()),
                        };
                        if let Some((clip_ind_addr, clip_tg)) = compact_indirect {
                            self.dispatch_util_indirect(
                                "vk_pstats_clip_geom",
                                struct_bytes(&p),
                                clip_ind_addr,
                                clip_tg,
                            )?;
                        } else {
                            self.dispatch_util_1d(
                                "vk_pstats_clip_geom",
                                struct_bytes(&p),
                                threads.max(1),
                            )?;
                        }
                    }
                }
            }
            if let ActiveEncoder::Compute(ref e) = self.enc {
                e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                    MTLStages::Dispatch,
                    MTLStages::Blit,
                    MTL4VisibilityOptions::Device,
                );
            }
            self.pending_queue_barrier = true;
        }
        let avail = std::mem::take(&mut self.pending_avail);
        if !avail.is_empty() {
            let one = 1u64.to_le_bytes();
            let (one_buf, one_off) = self.scratch.alloc_bytes(&one)?;
            self.ensure_compute()?;
            let ActiveEncoder::Compute(ref e) = self.enc else {
                unreachable!();
            };
            for (pool, query) in avail {
                if query < pool.count {
                    unsafe {
                        e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                            &one_buf,
                            one_off,
                            &pool.availability,
                            query as usize * 8,
                            8,
                        );
                    }
                }
            }
            self.pending_queue_barrier = true;
        }
        Ok(())
    }

    fn ensure_compute(&mut self) -> Result<(), String> {
        if matches!(self.enc, ActiveEncoder::Compute(_)) {
            return Ok(());
        }
        self.end_encoder();
        let e = self
            .cb
            .computeCommandEncoder()
            .ok_or("failed to create Metal 4 compute encoder")?;
        if self.pending_queue_barrier {
            e.barrierAfterQueueStages_beforeStages_visibilityOptions(
                MTLStages::All,
                COMPUTE_STAGES,
                MTL4VisibilityOptions::Device,
            );
            self.pending_queue_barrier = false;
        }
        self.enc = ActiveEncoder::Compute(e);
        Ok(())
    }

    fn attach_visibility(&mut self, pass: &MTL4RenderPassDescriptor, occ: Option<(Arc<VkQueryPoolObj>, u32)>) {
        if let Some((pool, query)) = occ {
            if let Some((chunk_idx, chunk, _)) = pool.occlusion_chunk(query) {
                unsafe {
                    pass.setVisibilityResultBuffer(Some(chunk));
                }
                pass.setVisibilityResultType(MTLVisibilityResultType::Accumulate);
                self.active_vis_chunk = Some((Arc::as_ptr(&pool) as usize, chunk_idx));
                retain_query_pool(&mut self.scratch.keep, &pool);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn open_render_subpass(
        &mut self,
        rp: &VkRenderPassObj,
        fb: &VkFramebufferObj,
        subpass_idx: usize,
        clears: &[ClearVal],
        occ: Option<(Arc<VkQueryPoolObj>, u32)>,
        is_resume: bool,
        force_store: bool,
    ) -> Result<(), String> {
        self.end_encoder();
        self.flush_pending_queries()?;
        self.end_encoder();
        let sp = rp
            .subpasses
            .get(subpass_idx)
            .ok_or("invalid subpass index")?;
        let pass = MTL4RenderPassDescriptor::new();
        for (i, &att_idx) in sp.color_attachments.iter().enumerate().take(8) {
            if att_idx == VK_ATTACHMENT_UNUSED {
                continue;
            }
            let desc = rp.attachments.get(att_idx as usize).ok_or("bad color attachment")?;
            let view = fb.attachments.get(att_idx as usize).ok_or("bad fb attachment")?;
            self.scratch.keep.views.push(Arc::clone(view));
            let ca = unsafe { pass.colorAttachments().objectAtIndexedSubscript(i) };
            ca.setTexture(Some(&view.texture));
            let is_first = subpass_idx == 0 && !is_resume;
            ca.setLoadAction(if is_first {
                vk_load_op(desc.load_op)
            } else {
                MTLLoadAction::Load
            });
            let resolve_idx = sp.resolve_attachments.get(i).copied().unwrap_or(VK_ATTACHMENT_UNUSED);
            let keep_for_later = force_store || subpass_idx + 1 < rp.subpasses.len();
            if resolve_idx != VK_ATTACHMENT_UNUSED {
                if let Some(rview) = fb.attachments.get(resolve_idx as usize) {
                    self.scratch.keep.views.push(Arc::clone(rview));
                    ca.setResolveTexture(Some(&rview.texture));
                    ca.setStoreAction(effective_store_action(
                        &view.texture,
                        desc.store_op,
                        true,
                        keep_for_later,
                    ));
                } else {
                    ca.setStoreAction(effective_store_action(
                        &view.texture,
                        desc.store_op,
                        false,
                        keep_for_later,
                    ));
                }
            } else {
                ca.setStoreAction(effective_store_action(
                    &view.texture,
                    desc.store_op,
                    false,
                    keep_for_later,
                ));
            }
            if is_first && desc.load_op == 1 {
                if let Some(c) = clears.get(att_idx as usize) {
                    ca.setClearColor(MTLClearColor {
                        red: c.float32[0] as f64,
                        green: c.float32[1] as f64,
                        blue: c.float32[2] as f64,
                        alpha: c.float32[3] as f64,
                    });
                }
            }
        }
        self.has_depth_att = false;
        self.has_stencil_att = false;
        if let Some(ds_idx) = sp.depth_stencil_attachment {
            if ds_idx != VK_ATTACHMENT_UNUSED {
                let desc = rp.attachments.get(ds_idx as usize).ok_or("bad ds attachment")?;
                let view = fb.attachments.get(ds_idx as usize).ok_or("bad fb ds attachment")?;
                self.scratch.keep.views.push(Arc::clone(view));
                let is_first = subpass_idx == 0 && !is_resume;
                if vk_is_depth_format(desc.format) {
                    self.has_depth_att = true;
                    let da = pass.depthAttachment();
                    da.setTexture(Some(&view.texture));
                    da.setLoadAction(if is_first {
                        vk_load_op(desc.load_op)
                    } else {
                        MTLLoadAction::Load
                    });
                    da.setStoreAction(effective_store_action(
                        &view.texture,
                        desc.store_op,
                        false,
                        force_store,
                    ));
                    if is_first && desc.load_op == 1 {
                        if let Some(c) = clears.get(ds_idx as usize) {
                            da.setClearDepth(c.depth as f64);
                        }
                    }
                }
                if vk_is_stencil_format(desc.format) {
                    self.has_stencil_att = true;
                    let sa = pass.stencilAttachment();
                    sa.setTexture(Some(&view.texture));
                    sa.setLoadAction(if is_first {
                        vk_load_op(desc.stencil_load_op)
                    } else {
                        MTLLoadAction::Load
                    });
                    sa.setStoreAction(effective_store_action(
                        &view.texture,
                        desc.stencil_store_op,
                        false,
                        force_store,
                    ));
                    if is_first && desc.stencil_load_op == 1 {
                        if let Some(c) = clears.get(ds_idx as usize) {
                            sa.setClearStencil(c.stencil);
                        }
                    }
                }
            }
        }
        pass.setRenderTargetWidth(fb.width.max(1) as usize);
        pass.setRenderTargetHeight(fb.height.max(1) as usize);
        if fb.layers > 1 {
            pass.setRenderTargetArrayLength(fb.layers as usize);
        }
        self.attach_visibility(&pass, occ);
        let e = self
            .cb
            .renderCommandEncoderWithDescriptor(&pass)
            .ok_or("failed to create Metal 4 render encoder")?;
        if self.pending_queue_barrier {
            e.barrierAfterQueueStages_beforeStages_visibilityOptions(
                MTLStages::All,
                RENDER_STAGES,
                MTL4VisibilityOptions::Device,
            );
            self.pending_queue_barrier = false;
        }
        self.enc = ActiveEncoder::Render(e, fb.width.max(1), fb.height.max(1));
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn open_dynamic_rendering(
        &mut self,
        render_area: VkRect2D,
        layer_count: u32,
        colors: &[DynAttachment],
        depth: Option<&DynAttachment>,
        stencil: Option<&DynAttachment>,
        occ: Option<(Arc<VkQueryPoolObj>, u32)>,
        is_resume: bool,
        force_store: bool,
    ) -> Result<(), String> {
        self.end_encoder();
        self.flush_pending_queries()?;
        self.end_encoder();
        let pass = MTL4RenderPassDescriptor::new();
        let mut rt_w = (render_area.offset.x.max(0) as u32).saturating_add(render_area.extent.width);
        let mut rt_h = (render_area.offset.y.max(0) as u32).saturating_add(render_area.extent.height);
        for (i, c) in colors.iter().enumerate().take(8) {
            let Some(view) = &c.view else { continue };
            self.scratch.keep.views.push(Arc::clone(view));
            rt_w = rt_w.max(view.texture.width() as u32);
            rt_h = rt_h.max(view.texture.height() as u32);
            let ca = unsafe { pass.colorAttachments().objectAtIndexedSubscript(i) };
            ca.setTexture(Some(&view.texture));
            ca.setLoadAction(if is_resume {
                MTLLoadAction::Load
            } else {
                vk_load_op(c.load_op)
            });
            if let Some(rv) = &c.resolve_view {
                self.scratch.keep.views.push(Arc::clone(rv));
                ca.setResolveTexture(Some(&rv.texture));
                ca.setStoreAction(effective_store_action(
                    &view.texture,
                    c.store_op,
                    true,
                    force_store,
                ));
            } else {
                ca.setStoreAction(effective_store_action(
                    &view.texture,
                    c.store_op,
                    false,
                    force_store,
                ));
            }
            if !is_resume && c.load_op == 1 {
                ca.setClearColor(MTLClearColor {
                    red: c.clear.float32[0] as f64,
                    green: c.clear.float32[1] as f64,
                    blue: c.clear.float32[2] as f64,
                    alpha: c.clear.float32[3] as f64,
                });
            }
        }
        self.has_depth_att = false;
        self.has_stencil_att = false;
        if let Some(d) = depth {
            if let Some(view) = &d.view {
                self.has_depth_att = true;
                self.scratch.keep.views.push(Arc::clone(view));
                rt_w = rt_w.max(view.texture.width() as u32);
                rt_h = rt_h.max(view.texture.height() as u32);
                let da = pass.depthAttachment();
                da.setTexture(Some(&view.texture));
                da.setLoadAction(if is_resume {
                    MTLLoadAction::Load
                } else {
                    vk_load_op(d.load_op)
                });
                da.setStoreAction(effective_store_action(
                    &view.texture,
                    d.store_op,
                    false,
                    force_store,
                ));
                if !is_resume && d.load_op == 1 {
                    da.setClearDepth(d.clear.depth as f64);
                }
            }
        }
        if let Some(s) = stencil {
            if let Some(view) = &s.view {
                self.has_stencil_att = true;
                self.scratch.keep.views.push(Arc::clone(view));
                let sa = pass.stencilAttachment();
                sa.setTexture(Some(&view.texture));
                sa.setLoadAction(if is_resume {
                    MTLLoadAction::Load
                } else {
                    vk_load_op(s.load_op)
                });
                sa.setStoreAction(effective_store_action(
                    &view.texture,
                    s.store_op,
                    false,
                    force_store,
                ));
                if !is_resume && s.load_op == 1 {
                    sa.setClearStencil(s.clear.stencil);
                }
            }
        }
        let w = rt_w.max(1);
        let h = rt_h.max(1);
        pass.setRenderTargetWidth(w as usize);
        pass.setRenderTargetHeight(h as usize);
        if layer_count > 1 {
            pass.setRenderTargetArrayLength(layer_count as usize);
        }
        self.attach_visibility(&pass, occ);
        let e = self
            .cb
            .renderCommandEncoderWithDescriptor(&pass)
            .ok_or("failed to create Metal 4 dynamic render encoder")?;
        if self.pending_queue_barrier {
            e.barrierAfterQueueStages_beforeStages_visibilityOptions(
                MTLStages::All,
                RENDER_STAGES,
                MTL4VisibilityOptions::Device,
            );
            self.pending_queue_barrier = false;
        }
        self.enc = ActiveEncoder::Render(e, w, h);
        Ok(())
    }

    fn build_descriptor_array_snapshot(
        &mut self,
        da: &arrays::DescriptorArrays,
        is_compute: bool,
        sizes: &mut [u32],
    ) -> Result<arrays::metal::Snapshot, String> {
        let snapshot = {
            let desc_state = if is_compute {
                &self.compute_desc
            } else {
                &self.graphics_desc
            };
            let mut keys = BTreeSet::new();
            for t in &da.tables {
                keys.insert((t.set, t.binding));
            }
            let mut storage: Vec<(u32, u32, u32, Vec<arrays::metal::Descriptor<'_>>)> =
                Vec::with_capacity(keys.len());
            for (set_idx, binding_idx) in keys {
                let bs = desc_state
                    .sets
                    .get(&set_idx)
                    .ok_or_else(|| format!("descriptor array missing bound set {set_idx}"))?;
                let layout_count = bs.set.layout_count(binding_idx);
                let alloc_count = bs.set.allocated_count(binding_idx);
                let dyn_off = desc_state
                    .dynamic_offsets
                    .get(&(set_idx, binding_idx))
                    .copied()
                    .unwrap_or(0);
                let mut elems = Vec::with_capacity(alloc_count as usize);
                for elem in 0..alloc_count {
                    let d = match bs.entries.get(&(binding_idx, elem)) {
                        Some(DescriptorValue::Buffer {
                            buffer,
                            offset,
                            range,
                        }) => {
                            let bound = buffer
                                .binding()
                                .ok_or("unbound VkBuffer referenced in descriptor array")?;
                            let total_off = offset.saturating_add(dyn_off);
                            let visible = if *range == VK_WHOLE_SIZE {
                                buffer.size.saturating_sub(total_off)
                            } else {
                                (*range).min(buffer.size.saturating_sub(total_off))
                            };
                            arrays::metal::Descriptor::Buffer {
                                resource: &bound.mtl,
                                offset: (bound.offset + total_off) as usize,
                                range: visible as usize,
                            }
                        }
                        Some(DescriptorValue::Image {
                            view: Some(v),
                            sampler: Some(s),
                        }) => arrays::metal::Descriptor::Combined(&v.texture, &s.array),
                        Some(DescriptorValue::Image {
                            view: Some(v),
                            sampler: None,
                        }) => arrays::metal::Descriptor::Texture(&v.texture),
                        Some(DescriptorValue::Image {
                            view: None,
                            sampler: Some(s),
                        }) => arrays::metal::Descriptor::Sampler(&s.array),
                        _ => arrays::metal::Descriptor::Unbound,
                    };
                    elems.push(d);
                }
                storage.push((set_idx, binding_idx, layout_count, elems));
            }
            let bindings: Vec<arrays::metal::Binding<'_>> = storage
                .iter()
                .map(|(set, binding, layout_count, elems)| arrays::metal::Binding {
                    set: *set,
                    binding: *binding,
                    layout_count: *layout_count,
                    elements: elems.as_slice(),
                })
                .collect();
            da.snapshot_with_partially_bound(&self.dev.dev, &bindings, |s, b| {
                desc_state
                    .sets
                    .get(&s)
                    .is_some_and(|bs| bs.set.is_partially_bound(b))
            })
            .map_err(|e| format!("descriptor array snapshot: {e}"))?
        };
        snapshot
            .write_sizes(sizes)
            .map_err(|e| format!("descriptor array sizes: {e}"))?;
        let rset = self.scratch.ensure_residency()?;
        snapshot.add_residency(rset);
        Ok(snapshot)
    }

    fn build_argument_table(
        &mut self,
        meta: &StageMetadata,
        is_compute: bool,
        vertex_slots: &[(u32, u8)],
    ) -> Result<Retained<ProtocolObject<dyn MTL4ArgumentTable>>, String> {
        let atd = MTL4ArgumentTableDescriptor::new();
        atd.setInitializeBindings(true);
        atd.setMaxBufferBindCount(31);
        atd.setMaxTextureBindCount(vk_shader::MAX_TEXTURES as usize);
        atd.setMaxSamplerStateBindCount(vk_shader::MAX_SAMPLERS as usize);
        let table = self
            .dev
            .dev
            .newArgumentTableWithDescriptor_error(&atd)
            .map_err(|e| format!("newArgumentTable: {e}"))?;

        let mut sizes = if meta.sizes_words > 0 {
            vec![0u32; meta.sizes_words as usize]
        } else {
            Vec::new()
        };

        let desc_state = if is_compute {
            &self.compute_desc
        } else {
            &self.graphics_desc
        };

        for r in &meta.resources {
            let val = desc_state
                .sets
                .get(&r.set)
                .and_then(|s| s.entries.get(&(r.binding, 0)))
                .cloned();
            let dyn_off = desc_state
                .dynamic_offsets
                .get(&(r.set, r.binding))
                .copied()
                .unwrap_or(0);
            match (r.kind, val) {
                (
                    ResourceKind::AccelerationStructure | ResourceKind::Buffer,
                    Some(DescriptorValue::AccelerationStructure(as_obj)),
                ) => {
                    let addr = as_obj
                        .header_gpu_address()
                        .ok_or("unbound or bottom-level AS bound as TLAS descriptor")?;
                    unsafe {
                        table.setAddress_atIndex(addr, r.slot as usize);
                    }
                    self.scratch.keep.accel_structs.push(as_obj);
                }
                (
                    ResourceKind::Buffer,
                    Some(DescriptorValue::Buffer {
                        buffer,
                        offset,
                        range,
                    }),
                ) => {
                    let total_off = offset.saturating_add(dyn_off);
                    let visible = if range == VK_WHOLE_SIZE {
                        buffer.size.saturating_sub(total_off)
                    } else {
                        range.min(buffer.size.saturating_sub(total_off))
                    };
                    let addr = buffer
                        .gpu_address()
                        .ok_or("unbound VkBuffer referenced in descriptor set")?
                        .wrapping_add(total_off);
                    unsafe {
                        table.setAddress_atIndex(addr, r.slot as usize);
                    }
                    if let Some(idx) = r.size_index {
                        if let Some(slot) = sizes.get_mut(idx as usize) {
                            *slot = visible.min(u32::MAX as u64) as u32;
                        }
                    }
                    self.scratch.keep.buffers.push(buffer);
                }
                (ResourceKind::Texture, Some(DescriptorValue::Image { view: Some(view), .. })) => {
                    unsafe {
                        table.setTexture_atIndex(view.texture.gpuResourceID(), r.slot as usize);
                    }
                    self.scratch.keep.views.push(view);
                }
                (
                    ResourceKind::Sampler,
                    Some(DescriptorValue::Image {
                        sampler: Some(sampler),
                        ..
                    }),
                ) => {
                    unsafe {
                        table.setSamplerState_atIndex(sampler.mtl.gpuResourceID(), r.slot as usize);
                    }
                    self.scratch.keep.samplers.push(sampler);
                }
                (
                    ResourceKind::CombinedImageSampler,
                    Some(DescriptorValue::Image { view, sampler }),
                ) => {
                    if let Some(view) = view {
                        unsafe {
                            table.setTexture_atIndex(view.texture.gpuResourceID(), r.slot as usize);
                        }
                        self.scratch.keep.views.push(view);
                    }
                    if let (Some(sampler), Some(s_slot)) = (sampler, r.sampler_slot) {
                        unsafe {
                            table.setSamplerState_atIndex(
                                sampler.mtl.gpuResourceID(),
                                s_slot as usize,
                            );
                        }
                        self.scratch.keep.samplers.push(sampler);
                    }
                }
                _ => {
                    log::warn!(
                        target: "vulkan",
                        "missing or mismatched descriptor at set {} binding {} ({:?})",
                        r.set,
                        r.binding,
                        r.kind
                    );
                }
            }
        }

        if let Some(da) = meta.descriptor_arrays().map_err(|e| e.to_string())? {
            let snapshot = self.build_descriptor_array_snapshot(&da, is_compute, &mut sizes)?;
            unsafe {
                snapshot.bind(&table);
            }
            self.scratch.keep.array_snapshots.push(snapshot);
        }

        if let Some(pc_size) = meta.push_constant_size {
            let n = (pc_size as usize).min(self.push_constants.len());
            let slice = self.push_constants[..n].to_vec();
            let addr = self.scratch.alloc_addr(&slice)?;
            unsafe {
                table.setAddress_atIndex(addr, vk_shader::PUSH_CONSTANT_BUFFER as usize);
            }
        }

        if !sizes.is_empty() {
            let bytes: Vec<u8> = sizes.iter().flat_map(|w| w.to_le_bytes()).collect();
            let addr = self.scratch.alloc_addr(&bytes)?;
            unsafe {
                table.setAddress_atIndex(addr, vk_shader::SIZES_BUFFER as usize);
            }
        }

        for &(vk_b, mtl_slot) in vertex_slots {
            if let Some((buf, off)) = self.vertex_buffers.get(&vk_b).cloned() {
                if let Some(base) = buf.gpu_address() {
                    unsafe {
                        table.setAddress_atIndex(base.wrapping_add(off), mtl_slot as usize);
                    }
                    self.scratch.keep.buffers.push(buf);
                }
            }
        }

        self.scratch.keep.tables.push(table.clone());
        Ok(table)
    }

    fn apply_raster_state(
        &mut self,
        pso: &dxil_metal::pso_cache::RenderPipeline,
        r: &GraphicsRasterState,
    ) -> Result<bool, String> {
        let discard = if r.dynamic_mask & DYN_RASTERIZER_DISCARD_ENABLE != 0 {
            self.dyn_state.rasterizer_discard.unwrap_or(r.rasterizer_discard)
        } else {
            r.rasterizer_discard
        };
        let cull = if r.dynamic_mask & DYN_CULL_MODE != 0 {
            self.dyn_state.cull_mode.unwrap_or(r.cull_mode)
        } else {
            r.cull_mode
        };
        if discard || (cull & 3) == 3 {
            return Ok(false);
        }
        let (rt_w, rt_h) = match &self.enc {
            ActiveEncoder::Render(_, w, h) => (*w, *h),
            _ => return Err("draw outside active render pass".into()),
        };
        let vp = if r.dynamic_mask & DYN_VIEWPORT != 0 {
            self.dyn_state.viewports.first().copied()
        } else {
            r.static_viewports.first().copied()
        }
        .unwrap_or(VkViewport {
            x: 0.0,
            y: 0.0,
            width: rt_w as f32,
            height: rt_h as f32,
            min_depth: 0.0,
            max_depth: 1.0,
        });
        let (vp_y, vp_h) = if vp.height < 0.0 {
            (vp.y + vp.height, -vp.height)
        } else {
            (vp.y, vp.height)
        };
        let mtl_vp = MTLViewport {
            originX: vp.x as f64,
            originY: vp_y as f64,
            width: vp.width.max(0.0) as f64,
            height: vp_h.max(0.0) as f64,
            znear: vp.min_depth as f64,
            zfar: vp.max_depth as f64,
        };
        let sc = if r.dynamic_mask & DYN_SCISSOR != 0 {
            self.dyn_state.scissors.first().copied()
        } else {
            r.static_scissors.first().copied()
        }
        .unwrap_or(VkRect2D {
            offset: VkOffset2D { x: 0, y: 0 },
            extent: VkExtent2D {
                width: rt_w,
                height: rt_h,
            },
        });
        let sx = (sc.offset.x.max(0) as u32).min(rt_w) as usize;
        let sy = (sc.offset.y.max(0) as u32).min(rt_h) as usize;
        let sw = (sc.offset.x.saturating_add(sc.extent.width as i32).max(0) as u32)
            .min(rt_w)
            .saturating_sub(sx as u32) as usize;
        let sh = (sc.offset.y.saturating_add(sc.extent.height as i32).max(0) as u32)
            .min(rt_h)
            .saturating_sub(sy as u32) as usize;
        if sw == 0 || sh == 0 || mtl_vp.width <= 0.0 || mtl_vp.height <= 0.0 {
            return Ok(false);
        }
        let mtl_sc = MTLScissorRect {
            x: sx,
            y: sy,
            width: sw,
            height: sh,
        };
        let ff = if r.dynamic_mask & DYN_FRONT_FACE != 0 {
            self.dyn_state.front_face.unwrap_or(r.front_face)
        } else {
            r.front_face
        };
        let poly_mode = if r.dynamic_mask & DYN_POLYGON_MODE != 0 {
            self.dyn_state.polygon_mode.unwrap_or(r.polygon_mode)
        } else {
            r.polygon_mode
        };
        let depth_clamp = if r.dynamic_mask & DYN_DEPTH_CLAMP_ENABLE != 0 {
            self.dyn_state.depth_clamp.unwrap_or(r.depth_clamp)
        } else {
            r.depth_clamp
        };
        let depth_clip = if r.dynamic_mask & DYN_DEPTH_CLIP_ENABLE != 0 {
            self.dyn_state.depth_clip.unwrap_or(!depth_clamp)
        } else {
            !depth_clamp
        };
        let depth_bounds_en = if r.dynamic_mask & DYN_DEPTH_BOUNDS_TEST_ENABLE != 0 {
            self.dyn_state.depth_bounds_test.unwrap_or(r.depth_bounds_test)
        } else {
            r.depth_bounds_test
        };
        let (min_db, max_db) = if r.dynamic_mask & DYN_DEPTH_BOUNDS != 0 {
            self.dyn_state
                .depth_bounds
                .unwrap_or((r.min_depth_bounds, r.max_depth_bounds))
        } else {
            (r.min_depth_bounds, r.max_depth_bounds)
        };
        let bias_en = if r.dynamic_mask & DYN_DEPTH_BIAS_ENABLE != 0 {
            self.dyn_state.depth_bias_enable.unwrap_or(r.depth_bias_enable)
        } else {
            r.depth_bias_enable
        };
        let (bias_c, bias_cl, bias_s) = if bias_en {
            if r.dynamic_mask & DYN_DEPTH_BIAS != 0 {
                self.dyn_state.depth_bias.unwrap_or((
                    r.depth_bias_constant,
                    r.depth_bias_clamp,
                    r.depth_bias_slope,
                ))
            } else {
                (r.depth_bias_constant, r.depth_bias_clamp, r.depth_bias_slope)
            }
        } else {
            (0.0, 0.0, 0.0)
        };
        let bc = if r.dynamic_mask & DYN_BLEND_CONSTANTS != 0 {
            self.dyn_state.blend_constants.unwrap_or(r.blend_constants)
        } else {
            r.blend_constants
        };
        let dyn_ds_changed = (r.dynamic_mask
            & (DYN_DEPTH_TEST_ENABLE
                | DYN_DEPTH_WRITE_ENABLE
                | DYN_DEPTH_COMPARE_OP
                | DYN_STENCIL_TEST_ENABLE
                | DYN_STENCIL_OP))
            != 0;
        let dss = if !self.has_depth_att && !self.has_stencil_att {
            None
        } else if dyn_ds_changed {
            let mut cfg: DepthStencilCfg = r.depth_stencil;
            if r.dynamic_mask & DYN_DEPTH_TEST_ENABLE != 0 {
                cfg.depth_test = self.dyn_state.depth_test.unwrap_or(cfg.depth_test);
            }
            if r.dynamic_mask & DYN_DEPTH_WRITE_ENABLE != 0 {
                cfg.depth_write = self.dyn_state.depth_write.unwrap_or(cfg.depth_write);
            }
            if r.dynamic_mask & DYN_DEPTH_COMPARE_OP != 0 {
                cfg.depth_compare = self.dyn_state.depth_compare.unwrap_or(cfg.depth_compare);
            }
            if r.dynamic_mask & DYN_STENCIL_TEST_ENABLE != 0 {
                cfg.stencil_test = self.dyn_state.stencil_test.unwrap_or(cfg.stencil_test);
            }
            if r.dynamic_mask & DYN_STENCIL_OP != 0 {
                if let Some((fail, pass, dfail, cmp)) = self.dyn_state.stencil_op_front {
                    cfg.front.fail_op = fail;
                    cfg.front.pass_op = pass;
                    cfg.front.depth_fail_op = dfail;
                    cfg.front.compare_op = cmp;
                }
                if let Some((fail, pass, dfail, cmp)) = self.dyn_state.stencil_op_back {
                    cfg.back.fail_op = fail;
                    cfg.back.pass_op = pass;
                    cfg.back.depth_fail_op = dfail;
                    cfg.back.compare_op = cmp;
                }
            }
            if !self.has_depth_att {
                cfg.depth_test = false;
                cfg.depth_write = false;
            }
            if !self.has_stencil_att {
                cfg.stencil_test = false;
            }
            let built = cfg.build(self.dev);
            if let Some(ref d) = built {
                self.scratch.keep.dss.push(d.clone());
            }
            built
        } else if !self.has_depth_att && (r.depth_stencil.depth_test || r.depth_stencil.depth_write)
            || !self.has_stencil_att && r.depth_stencil.stencil_test
        {
            let mut cfg = r.depth_stencil;
            if !self.has_depth_att {
                cfg.depth_test = false;
                cfg.depth_write = false;
            }
            if !self.has_stencil_att {
                cfg.stencil_test = false;
            }
            let built = cfg.build(self.dev);
            if let Some(ref d) = built {
                self.scratch.keep.dss.push(d.clone());
            }
            built
        } else {
            r.dss.clone()
        };
        let st_front = if r.dynamic_mask & DYN_STENCIL_REFERENCE != 0 {
            self.dyn_state
                .stencil_ref_front
                .unwrap_or(r.depth_stencil.front.reference)
        } else {
            r.depth_stencil.front.reference
        };
        let st_back = if r.dynamic_mask & DYN_STENCIL_REFERENCE != 0 {
            self.dyn_state
                .stencil_ref_back
                .unwrap_or(r.depth_stencil.back.reference)
        } else {
            r.depth_stencil.back.reference
        };

        let ActiveEncoder::Render(ref e, _, _) = self.enc else {
            unreachable!();
        };
        e.setRenderPipelineState(pso);
        e.setViewport(mtl_vp);
        e.setScissorRect(mtl_sc);
        e.setCullMode(vk_cull_mode(cull));
        e.setFrontFacingWinding(vk_front_face(ff));
        e.setDepthClipMode(if depth_clip {
            MTLDepthClipMode::Clip
        } else {
            MTLDepthClipMode::Clamp
        });
        e.setTriangleFillMode(if poly_mode == 1 {
            MTLTriangleFillMode::Lines
        } else {
            MTLTriangleFillMode::Fill
        });
        if depth_bounds_en && self.has_depth_att {
            e.setDepthTestMinBound_maxBound(min_db, max_db);
        }
        e.setDepthBias_slopeScale_clamp(bias_c, bias_s, bias_cl);
        e.setBlendColorRed_green_blue_alpha(bc[0], bc[1], bc[2], bc[3]);
        if let Some(ref d) = dss {
            e.setDepthStencilState(Some(d));
        }
        e.setStencilFrontReferenceValue_backReferenceValue(st_front, st_back);
        Ok(true)
    }

    fn prepare_draw(&mut self) -> Result<Option<(MTLPrimitiveType, bool)>, String> {
        self.ensure_ycbcr_for_desc(VK_PIPELINE_BIND_POINT_GRAPHICS)?;
        self.resume_render_encoder()?;
        let Some(pipe_arc) = self.graphics_pipe.clone() else {
            return Err("draw without bound graphics pipeline".into());
        };
        let VkPipelineObj::Graphics(ref g) = *pipe_arc else {
            return Err("bound pipeline is not vertex graphics".into());
        };
        let g: &GraphicsPipelineData = g;
        let topology = if g.raster.dynamic_mask & DYN_PRIMITIVE_TOPOLOGY != 0 {
            self.dyn_state.topology.unwrap_or(g.topology)
        } else {
            g.topology
        };
        let prim = vk_topology_to_mtl(topology)
            .ok_or_else(|| format!("unsupported primitive topology {topology}"))?;
        let discard = if g.raster.dynamic_mask & DYN_RASTERIZER_DISCARD_ENABLE != 0 {
            self.dyn_state
                .rasterizer_discard
                .unwrap_or(g.raster.rasterizer_discard)
        } else {
            g.raster.rasterizer_discard
        };
        let frag_slot = self.active_frag_stats_slot();
        let use_frag_stats =
            frag_slot.is_some() && g.fs_meta.is_some() && !discard && !g.raster.rasterizer_discard;
        let pso = if use_frag_stats {
            g.stats_render_pso(self.dev)?
        } else {
            &g.pso
        };
        if !self.apply_raster_state(pso, &g.raster)? {
            return Ok(None);
        }
        let vs_table = self.build_argument_table(&g.vs_meta, false, &g.vertex_slots)?;
        let fs_table = g
            .fs_meta
            .as_ref()
            .map(|m| self.build_argument_table(m, false, &[]))
            .transpose()?;
        if use_frag_stats {
            if let (Some(ref ft), Some((pool, _, _, faddr))) = (&fs_table, frag_slot) {
                unsafe {
                    ft.setAddress_atIndex(faddr, STATS_BUFFER as usize);
                }
                retain_query_pool(&mut self.scratch.keep, &pool);
            }
        }
        let ActiveEncoder::Render(ref e, _, _) = self.enc else {
            unreachable!();
        };
        e.setArgumentTable_atStages(&vs_table, MTLRenderStages::Vertex);
        if let Some(ref ft) = fs_table {
            e.setArgumentTable_atStages(ft, MTLRenderStages::Fragment);
        }
        self.scratch.keep.pipelines.push(Arc::clone(&pipe_arc));
        Ok(Some((prim, true)))
    }

    fn prepare_mesh_draw(&mut self) -> Result<Option<(MTLSize, MTLSize)>, String> {
        self.ensure_ycbcr_for_desc(VK_PIPELINE_BIND_POINT_GRAPHICS)?;
        self.resume_render_encoder()?;
        let Some(pipe_arc) = self.graphics_pipe.clone() else {
            return Err("drawMeshTasks without bound graphics pipeline".into());
        };
        let VkPipelineObj::Mesh(ref m) = *pipe_arc else {
            return Err("bound pipeline is not a mesh pipeline".into());
        };
        let m: &MeshPipelineData = m;
        let discard = if m.raster.dynamic_mask & DYN_RASTERIZER_DISCARD_ENABLE != 0 {
            self.dyn_state
                .rasterizer_discard
                .unwrap_or(m.raster.rasterizer_discard)
        } else {
            m.raster.rasterizer_discard
        };
        let (need_clip_inv, need_clip_prim, need_frag, pstats_dst) = match self.active_pstats_addr()
        {
            Some((mask, dst)) if !discard => (
                mask & VK_QUERY_PIPELINE_STATISTIC_CLIPPING_INVOCATIONS_BIT != 0,
                mask & VK_QUERY_PIPELINE_STATISTIC_CLIPPING_PRIMITIVES_BIT != 0,
                mask & VK_QUERY_PIPELINE_STATISTIC_FRAGMENT_SHADER_INVOCATIONS_BIT != 0
                    && m.fs_meta.is_some()
                    && !m.raster.rasterizer_discard,
                dst,
            ),
            _ => (false, false, false, 0),
        };
        let need_mesh = need_clip_inv || need_clip_prim;
        let pso = if need_mesh || need_frag {
            m.stats_render_pso(self.dev, need_mesh, need_frag)?
        } else {
            &m.pso
        };
        if !self.apply_raster_state(pso, &m.raster)? {
            return Ok(None);
        }
        let obj_table = m
            .task_meta
            .as_ref()
            .map(|tm| self.build_argument_table(tm, false, &[]))
            .transpose()?;
        let mesh_table = self.build_argument_table(&m.mesh_meta, false, &[])?;
        let fs_table = m
            .fs_meta
            .as_ref()
            .map(|fm| self.build_argument_table(fm, false, &[]))
            .transpose()?;
        if need_mesh {
            let ms_params = MeshStatsParams {
                clip_inv_addr: if need_clip_inv { pstats_dst + 5 * 8 } else { 0 },
                clip_prim_addr: if need_clip_prim { pstats_dst + 6 * 8 } else { 0 },
                depth_clamp: u32::from(self.current_depth_clamp(&m.raster)),
                _pad: 0,
            };
            let ms_addr = self.scratch.alloc_addr(struct_bytes(&ms_params))?;
            unsafe {
                mesh_table.setAddress_atIndex(ms_addr, STATS_BUFFER as usize);
            }
        }
        if need_frag {
            if let Some(ref ft) = fs_table {
                unsafe {
                    ft.setAddress_atIndex(pstats_dst + 7 * 8, STATS_BUFFER as usize);
                }
            }
        }
        if need_mesh || need_frag {
            self.retain_active_pstats();
        }
        let ActiveEncoder::Render(ref e, _, _) = self.enc else {
            unreachable!();
        };
        if let Some(ref tm) = m.task_meta {
            for &(slot, len) in &tm.threadgroup {
                unsafe { e.setObjectThreadgroupMemoryLength_atIndex(len as usize, slot as usize) };
            }
        }
        if let Some(ref ot) = obj_table {
            e.setArgumentTable_atStages(ot, MTLRenderStages::Object);
        }
        e.setArgumentTable_atStages(&mesh_table, MTLRenderStages::Mesh);
        if let Some(ref ft) = fs_table {
            e.setArgumentTable_atStages(ft, MTLRenderStages::Fragment);
        }
        let obj_threads = m.task_meta.as_ref().map_or(
            MTLSize {
                width: 1,
                height: 1,
                depth: 1,
            },
            |tm| MTLSize {
                width: tm.workgroup_size[0] as usize,
                height: tm.workgroup_size[1] as usize,
                depth: tm.workgroup_size[2] as usize,
            },
        );
        let mesh_threads = MTLSize {
            width: m.mesh_meta.workgroup_size[0] as usize,
            height: m.mesh_meta.workgroup_size[1] as usize,
            depth: m.mesh_meta.workgroup_size[2] as usize,
        };
        self.scratch.keep.pipelines.push(Arc::clone(&pipe_arc));
        Ok(Some((obj_threads, mesh_threads)))
    }

    fn unpack_vertices(
        &mut self,
        attrs: &[UnpackAttr],
        dst_addr: u64,
        vertex_count: u32,
        dst_stride: u32,
        topology: u32,
        first_vertex: u32,
        instance_id: u32,
        indexed: Option<&(Arc<VkBufferObj>, u64, u32, i32)>,
    ) -> Result<(), String> {
        if attrs.is_empty() || vertex_count == 0 {
            return Ok(());
        }
        let attrs_bytes = unsafe {
            std::slice::from_raw_parts(
                attrs.as_ptr() as *const u8,
                std::mem::size_of_val(attrs),
            )
        };
        let attrs_addr = self.scratch.alloc_addr(attrs_bytes)?;
        let (index_addr, index_type, vertex_offset) = if let Some((ib, off, ty, voff)) = indexed {
            let base = ib.gpu_address().ok_or("unbound index buffer")?;
            self.scratch.keep.buffers.push(Arc::clone(ib));
            (base.wrapping_add(*off), *ty, *voff)
        } else {
            (0, 0, 0)
        };
        let params = UnpackVertsParams {
            attrs_addr,
            dst_addr,
            index_addr,
            attr_count: attrs.len() as u32,
            vertex_count,
            dst_stride,
            index_type,
            topology,
            first_vertex,
            vertex_offset,
            instance_id,
        };
        self.dispatch_util_1d("vk_unpack_verts", struct_bytes(&params), vertex_count)?;
        let ActiveEncoder::Compute(ref e) = self.enc else {
            unreachable!();
        };
        e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
            MTLStages::Dispatch,
            MTLStages::Dispatch,
            MTL4VisibilityOptions::Device,
        );
        Ok(())
    }

    fn resolve_vertex_attr(
        &mut self,
        location: u32,
        word_offset: u32,
        lanes: u32,
        scalar: u32,
        vertex_bindings: &[VulkanVertexBinding],
        vertex_attrs: &[VulkanVertexAttr],
    ) -> UnpackAttr {
        let mut attr = UnpackAttr {
            buf_addr: 0,
            stride: 0,
            attr_offset: 0,
            vk_format: 0,
            dst_word_off: word_offset,
            dst_lanes: lanes,
            per_instance: 0,
            dst_scalar: scalar,
            _pad: 0,
        };
        if let Some(va) = vertex_attrs.iter().find(|a| a.location == location) {
            if let Some(vb) = vertex_bindings.iter().find(|b| b.binding == va.binding) {
                if let Some((buf, boff)) = self.vertex_buffers.get(&va.binding).cloned() {
                    if let Some(base) = buf.gpu_address() {
                        attr.buf_addr = base.wrapping_add(boff);
                        attr.stride = vb.stride;
                        attr.attr_offset = va.offset;
                        attr.vk_format = va.format;
                        attr.per_instance = u32::from(vb.per_instance);
                        self.scratch.keep.buffers.push(buf);
                    }
                }
            }
        }
        attr
    }

    fn resolve_tess_vs_attrs(
        &mut self,
        inputs: &[vk_shader::TessVsInputField],
        vertex_bindings: &[VulkanVertexBinding],
        vertex_attrs: &[VulkanVertexAttr],
    ) -> Vec<UnpackAttr> {
        let mut attrs = Vec::with_capacity(inputs.len());
        for inp in inputs {
            if inp.location == TESS_VS_VERTEX_INDEX_LOC {
                attrs.push(UnpackAttr {
                    buf_addr: 0,
                    stride: 0,
                    attr_offset: 0,
                    vk_format: 0,
                    dst_word_off: inp.word_offset,
                    dst_lanes: 1,
                    per_instance: 2,
                    dst_scalar: inp.scalar,
                    _pad: 0,
                });
            } else {
                attrs.push(self.resolve_vertex_attr(
                    inp.location,
                    inp.word_offset,
                    inp.lanes,
                    inp.scalar,
                    vertex_bindings,
                    vertex_attrs,
                ));
            }
        }
        attrs
    }

    fn exec_graphics_clip_stats(
        &mut self,
        count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
        indexed: Option<&(Arc<VkBufferObj>, u64, u32, i32)>,
    ) -> Result<(), String> {
        if count == 0 || instance_count == 0 {
            return Ok(());
        }
        let Some((mask, dst)) = self.active_pstats_addr() else {
            return Ok(());
        };
        if mask & VK_QUERY_PIPELINE_STATISTIC_CLIPPING_PRIMITIVES_BIT == 0 {
            return Ok(());
        }
        let Some((topology, discard)) = self.current_graphics_topology_and_discard() else {
            return Ok(());
        };
        if discard {
            return Ok(());
        }
        let Some((prims, arity)) = programs::primitive_count_and_arity(topology, count) else {
            return Err(format!("unsupported primitive topology {topology}"));
        };
        if prims == 0 {
            return Ok(());
        }
        self.ensure_ycbcr_for_desc(VK_PIPELINE_BIND_POINT_GRAPHICS)?;
        let Some(pipe_arc) = self.graphics_pipe.clone() else {
            return Ok(());
        };
        let VkPipelineObj::Graphics(ref g) = *pipe_arc else {
            return Ok(());
        };
        let assembled_verts = prims
            .checked_mul(arity)
            .ok_or("clip-stats assembled vertex count overflow")?;
        let out_bytes = (assembled_verts as usize)
            .checked_mul(16)
            .ok_or("clip-stats position buffer overflow")?;
        let (vs_clip_pso, vs_iface, vs_meta) = g.vs_clip_pipeline(self.dev)?;
        if vs_iface.has_clip_distance {
            return Err(
                "CLIPPING_PRIMITIVES_BIT with ClipDistance/CullDistance is not supported".into(),
            );
        }
        let depth_clamp = self.current_depth_clamp(&g.raster);
        let attrs =
            self.resolve_tess_vs_attrs(&vs_iface.inputs, &g.vertex_bindings, &g.vertex_attrs);
        self.pause_render_encoder();
        for inst in 0..instance_count {
            let in_addr = if !attrs.is_empty() {
                let bytes = (assembled_verts as usize) * (vs_iface.in_words as usize) * 4;
                self.scratch.alloc_zeroed(bytes)?
            } else {
                0
            };
            let pos_addr = self.scratch.alloc_zeroed(out_bytes)?;
            self.unpack_vertices(
                &attrs,
                in_addr,
                assembled_verts,
                vs_iface.in_words,
                topology,
                first_vertex,
                first_instance.wrapping_add(inst),
                indexed,
            )?;
            let vs_params: [u32; 5] = [
                assembled_verts,
                first_vertex,
                first_instance.wrapping_add(inst),
                vs_iface.in_words,
                1,
            ];
            let vs_params_addr = self.scratch.alloc_addr(struct_bytes(&vs_params))?;
            let vs_table = self.build_argument_table(vs_meta, false, &[])?;
            unsafe {
                vs_table.setAddress_atIndex(vs_params_addr, TESS_VS_PARAMS_SLOT as usize);
                if in_addr != 0 {
                    vs_table.setAddress_atIndex(in_addr, TESS_VS_IN_SLOT as usize);
                }
                vs_table.setAddress_atIndex(pos_addr, TESS_VS_OUT_SLOT as usize);
            }
            self.ensure_compute()?;
            {
                let ActiveEncoder::Compute(ref e) = self.enc else {
                    unreachable!();
                };
                e.setComputePipelineState(vs_clip_pso);
                e.setArgumentTable(Some(&vs_table));
                e.dispatchThreadgroups_threadsPerThreadgroup(
                    MTLSize {
                        width: (assembled_verts as usize).div_ceil(64).max(1),
                        height: 1,
                        depth: 1,
                    },
                    MTLSize {
                        width: 64,
                        height: 1,
                        depth: 1,
                    },
                );
            }
            self.compute_dispatch_barrier();
            let cp = PstatsClipPrimsParams {
                dst,
                pos_addr,
                prim_count: prims,
                arity,
                stride_words: 4,
                depth_clamp: u32::from(depth_clamp),
                count_addr: 0,
            };
            self.dispatch_util_1d("vk_pstats_clip_prims", struct_bytes(&cp), prims)?;
        }
        self.end_encoder();
        self.scratch.keep.pipelines.push(pipe_arc);
        self.retain_active_pstats();
        Ok(())
    }

    fn resolve_geom_bindings(
        &mut self,
        bindings: &[vk_geom::Binding],
    ) -> Result<Vec<(usize, u64)>, String> {
        let mut user_addrs: Vec<(usize, u64)> = Vec::with_capacity(bindings.len());
        for b in bindings {
            let addr = match b.resource {
                vk_geom::Resource::Uniform { set, binding } => {
                    let val = self
                        .graphics_desc
                        .sets
                        .get(&set)
                        .and_then(|s| s.entries.get(&(binding, 0)))
                        .cloned();
                    let dyn_off = self
                        .graphics_desc
                        .dynamic_offsets
                        .get(&(set, binding))
                        .copied()
                        .unwrap_or(0);
                    let Some(DescriptorValue::Buffer {
                        buffer,
                        offset,
                        range,
                    }) = val
                    else {
                        return Err(format!(
                            "geometry pipeline missing uniform buffer set={set} binding={binding}"
                        ));
                    };
                    let total_off = offset.saturating_add(dyn_off);
                    let visible = if range == VK_WHOLE_SIZE {
                        buffer.size.saturating_sub(total_off)
                    } else {
                        range.min(buffer.size.saturating_sub(total_off))
                    };
                    if visible < u64::from(b.min_bytes) {
                        return Err(format!(
                            "geometry uniform buffer set={set} binding={binding} shorter than {} bytes",
                            b.min_bytes
                        ));
                    }
                    let base = buffer
                        .gpu_address()
                        .ok_or("unbound geometry uniform buffer")?;
                    self.scratch.keep.buffers.push(buffer);
                    base.wrapping_add(total_off)
                }
                vk_geom::Resource::Push => {
                    let n = (b.min_bytes as usize).clamp(4, self.push_constants.len());
                    let slice = self.push_constants[..n].to_vec();
                    self.scratch.alloc_addr(&slice)?
                }
            };
            user_addrs.push((b.slot as usize, addr));
        }
        Ok(user_addrs)
    }

    fn bind_tess_stage_resources(
        &mut self,
        table: &ProtocolObject<dyn MTL4ArgumentTable>,
        resources: &[vk_tess::Resource],
        stage_label: &str,
    ) -> Result<(), String> {
        for res in resources {
            match res.kind {
                vk_tess::ResourceKind::Push => {
                    let n = (res.bytes as usize).clamp(4, self.push_constants.len());
                    let slice = self.push_constants[..n].to_vec();
                    let addr = self.scratch.alloc_addr(&slice)?;
                    unsafe { table.setAddress_atIndex(addr, res.slot as usize) };
                }
                vk_tess::ResourceKind::Uniform => {
                    let [set, binding] = res
                        .descriptor
                        .ok_or_else(|| format!("missing {stage_label} descriptor"))?;
                    let val = self
                        .graphics_desc
                        .sets
                        .get(&set)
                        .and_then(|s| s.entries.get(&(binding, 0)))
                        .cloned();
                    let dyn_off = self
                        .graphics_desc
                        .dynamic_offsets
                        .get(&(set, binding))
                        .copied()
                        .unwrap_or(0);
                    let Some(DescriptorValue::Buffer { buffer, offset, .. }) = val else {
                        return Err(format!(
                            "{stage_label} missing uniform set={set} binding={binding}"
                        ));
                    };
                    let addr = buffer
                        .gpu_address()
                        .ok_or_else(|| format!("unbound {stage_label} uniform buffer"))?
                        .wrapping_add(offset.saturating_add(dyn_off));
                    unsafe { table.setAddress_atIndex(addr, res.slot as usize) };
                    self.scratch.keep.buffers.push(buffer);
                }
                vk_tess::ResourceKind::Texture2d => {
                    let [set, binding] = res
                        .descriptor
                        .ok_or_else(|| format!("missing {stage_label} descriptor"))?;
                    let val = self
                        .graphics_desc
                        .sets
                        .get(&set)
                        .and_then(|s| s.entries.get(&(binding, 0)))
                        .cloned();
                    let Some(DescriptorValue::Image { view: Some(v), .. }) = val else {
                        return Err(format!(
                            "{stage_label} missing texture set={set} binding={binding}"
                        ));
                    };
                    unsafe {
                        table.setTexture_atIndex(v.texture.gpuResourceID(), res.slot as usize);
                    }
                    self.scratch.keep.views.push(v);
                }
                vk_tess::ResourceKind::Sampler => {
                    let [set, binding] = res
                        .descriptor
                        .ok_or_else(|| format!("missing {stage_label} descriptor"))?;
                    let val = self
                        .graphics_desc
                        .sets
                        .get(&set)
                        .and_then(|s| s.entries.get(&(binding, 0)))
                        .cloned();
                    let Some(DescriptorValue::Image {
                        sampler: Some(s), ..
                    }) = val
                    else {
                        return Err(format!(
                            "{stage_label} missing sampler set={set} binding={binding}"
                        ));
                    };
                    unsafe {
                        table.setSamplerState_atIndex(s.mtl.gpuResourceID(), res.slot as usize);
                    }
                    self.scratch.keep.samplers.push(s);
                }
            }
        }
        Ok(())
    }

    fn exec_geometry_draw(
        &mut self,
        count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
        indexed: Option<(Arc<VkBufferObj>, u64, u32, i32)>,
    ) -> Result<(), String> {
        self.ensure_ycbcr_for_desc(VK_PIPELINE_BIND_POINT_GRAPHICS)?;
        let Some(pipe_arc) = self.graphics_pipe.clone() else {
            return Err("geometry draw without bound pipeline".into());
        };
        let VkPipelineObj::Geometry(ref g) = *pipe_arc else {
            return Err("bound pipeline is not a geometry pipeline".into());
        };
        let g: &GeometryPipelineData = g;
        let topology = if g.raster.dynamic_mask & DYN_PRIMITIVE_TOPOLOGY != 0 {
            self.dyn_state.topology.unwrap_or(g.topology)
        } else {
            g.topology
        };
        let (primitives, arity) = programs::primitive_count_and_arity(topology, count)
            .ok_or_else(|| format!("unsupported geometry draw topology {topology}"))?;
        if arity != g.iface.modes.input.vertices() {
            return Err(format!(
                "geometry draw topology arity {arity} does not match shader input arity {}",
                g.iface.modes.input.vertices()
            ));
        }
        if primitives == 0 {
            return Ok(());
        }
        let plan = g.iface.plan(primitives).map_err(|e| e.to_string())?;
        let assembled_verts = primitives
            .checked_mul(arity)
            .ok_or("geometry assembled vertex count overflow")?;

        let mut attrs = Vec::with_capacity(g.iface.input.fields.len());
        for (word_off, field) in &g.iface.input.fields {
            let scalar = match field.scalar {
                vk_geom::Scalar::F32 => 0,
                vk_geom::Scalar::I32 => 1,
                vk_geom::Scalar::U32 => 2,
            };
            match field.semantic {
                vk_geom::Semantic::Location(loc) => {
                    attrs.push(self.resolve_vertex_attr(
                        loc,
                        *word_off,
                        field.lanes,
                        scalar,
                        &g.vertex_bindings,
                        &g.vertex_attrs,
                    ));
                }
                vk_geom::Semantic::VertexIndex => attrs.push(UnpackAttr {
                    buf_addr: 0,
                    stride: 0,
                    attr_offset: 0,
                    vk_format: 0,
                    dst_word_off: *word_off,
                    dst_lanes: 1,
                    per_instance: 2,
                    dst_scalar: scalar,
                    _pad: 0,
                }),
                vk_geom::Semantic::InstanceIndex => attrs.push(UnpackAttr {
                    buf_addr: 0,
                    stride: 0,
                    attr_offset: 0,
                    vk_format: 0,
                    dst_word_off: *word_off,
                    dst_lanes: 1,
                    per_instance: 3,
                    dst_scalar: scalar,
                    _pad: 0,
                }),
                other => {
                    return Err(format!(
                        "unsupported geometry vertex input semantic {other:?}"
                    ));
                }
            }
        }

        let user_addrs = self.resolve_geom_bindings(&g.iface.bindings)?;

        let out_prim = match g.iface.modes.output {
            vk_geom::Output::Points => MTLPrimitiveType::Point,
            vk_geom::Output::LineStrip => MTLPrimitiveType::Line,
            vk_geom::Output::TriangleStrip => MTLPrimitiveType::Triangle,
        };

        let discard = if g.raster.dynamic_mask & DYN_RASTERIZER_DISCARD_ENABLE != 0 {
            self.dyn_state
                .rasterizer_discard
                .unwrap_or(g.raster.rasterizer_discard)
        } else {
            g.raster.rasterizer_discard
        };
        let frag_slot = self.active_frag_stats_slot();
        let use_frag_stats = frag_slot.is_some()
            && g.render_pso.is_some()
            && !discard
            && !g.raster.rasterizer_discard;
        let depth_clamp = self.current_depth_clamp(&g.raster);
        let geom_max_bufs = if use_frag_stats {
            (4 + g.iface.bindings.len()).max(STATS_BUFFER as usize + 1)
        } else {
            (4 + g.iface.bindings.len()).max(4)
        };

        let expand_tg = self
            .dev
            .profile
            .geom_expand_tg_for(plan.threads, g.expand_pso.maxTotalThreadsPerThreadgroup());
        let out_arity = g.iface.modes.output.arity();

        for inst in 0..instance_count {
            let in_addr = self.scratch.alloc_zeroed(plan.bytes[0] as usize)?;
            let vert_addr = self.scratch.alloc_zeroed(plan.bytes[1] as usize)?;
            let idx_addr = self.scratch.alloc_zeroed(plan.bytes[2] as usize)?;
            let draw_addr = self.scratch.alloc_zeroed(plan.bytes[3] as usize)?;

            let atd = MTL4ArgumentTableDescriptor::new();
            atd.setInitializeBindings(true);
            atd.setMaxBufferBindCount(geom_max_bufs);
            let table = self
                .dev
                .dev
                .newArgumentTableWithDescriptor_error(&atd)
                .map_err(|e| format!("geometry argument table: {e}"))?;
            unsafe {
                table.setAddress_atIndex(in_addr, 0);
                table.setAddress_atIndex(vert_addr, 1);
                table.setAddress_atIndex(idx_addr, 2);
                table.setAddress_atIndex(draw_addr, 3);
                for &(slot, addr) in &user_addrs {
                    table.setAddress_atIndex(addr, slot);
                }
                if use_frag_stats {
                    if let Some((_, _, _, faddr)) = &frag_slot {
                        table.setAddress_atIndex(*faddr, STATS_BUFFER as usize);
                    }
                }
            }

            self.pause_render_encoder();
            self.unpack_vertices(
                &attrs,
                in_addr,
                assembled_verts,
                g.iface.input.words,
                topology,
                first_vertex,
                first_instance.wrapping_add(inst),
                indexed.as_ref(),
            )?;
            self.ensure_compute()?;
            {
                let ActiveEncoder::Compute(ref e) = self.enc else {
                    unreachable!();
                };
                e.setComputePipelineState(&g.expand_pso);
                e.setArgumentTable(Some(&table));
                e.dispatchThreads_threadsPerThreadgroup(
                    MTLSize {
                        width: plan.threads as usize,
                        height: 1,
                        depth: 1,
                    },
                    MTLSize {
                        width: expand_tg,
                        height: 1,
                        depth: 1,
                    },
                );
            }
            let pstats = self.active_pstats_addr();
            let want_clip = pstats.is_some_and(|(m, _)| {
                m & VK_QUERY_PIPELINE_STATISTIC_CLIPPING_PRIMITIVES_BIT != 0
            }) && !discard
                && g.render_pso.is_some();
            let do_compact = g.render_pso.is_some() && !discard && plan.threads > 1;
            let compacted = if do_compact {
                let clip_tg = if want_clip {
                    Some(self.util_indirect_tg("vk_pstats_clip_geom")?)
                } else {
                    None
                };
                self.compute_dispatch_barrier();
                let (cd, ci, cind) = self.compact_geometry_draws(
                    draw_addr,
                    idx_addr,
                    plan.bytes[2] as usize,
                    plan.threads,
                    0,
                    1,
                    out_arity,
                    clip_tg,
                )?;
                Some((cd, ci, clip_tg.map(|tg| (cind, tg))))
            } else {
                None
            };
            self.end_encoder();
            if let Some((mask, dst)) = pstats {
                let mut d = [0u64; 11];
                d[0] = u64::from(count);
                d[1] = u64::from(primitives);
                d[2] = u64::from(assembled_verts);
                d[3] = u64::from(plan.threads);
                self.record_pstat_const(d);
                if mask
                    & (VK_QUERY_PIPELINE_STATISTIC_GEOMETRY_SHADER_PRIMITIVES_BIT
                        | VK_QUERY_PIPELINE_STATISTIC_CLIPPING_INVOCATIONS_BIT)
                    != 0
                {
                    let (src_draw, compact) = match compacted {
                        Some((cd, _, _)) => (cd, true),
                        None => (draw_addr, false),
                    };
                    self.pending_pstat_ops.push(PstatOp::GeomPrims {
                        dst,
                        draw_addr: src_draw,
                        threads: plan.threads,
                        out_arity,
                        clip: !discard && g.render_pso.is_some(),
                        compact,
                    });
                }
                if want_clip {
                    if let Some(pos_word_off) = programs::geom_position_word_offset(&g.iface) {
                        let (src_draw, src_idx, compact_indirect) = match compacted {
                            Some((cd, ci, cind)) => (cd, ci, cind),
                            None => (draw_addr, idx_addr, None),
                        };
                        self.pending_pstat_ops.push(PstatOp::ClipGeom {
                            dst,
                            vert_addr,
                            idx_addr: src_idx,
                            draw_addr: src_draw,
                            threads: plan.threads,
                            pos_word_off,
                            vert_stride: g.iface.vertex.words,
                            out_arity,
                            depth_clamp,
                            compact_indirect,
                        });
                    }
                }
            }
            self.resume_render_encoder()?;
            if let Some(ref rpso) = g.render_pso {
                let rpso_ref = if use_frag_stats {
                    g.stats_render_pso(self.dev)?
                } else {
                    rpso
                };
                if self.apply_raster_state(rpso_ref, &g.raster)? {
                    if let Some((compact_draw_addr, compact_idx_addr, _)) = compacted {
                        let render_table = self
                            .dev
                            .dev
                            .newArgumentTableWithDescriptor_error(&atd)
                            .map_err(|e| format!("geometry render argument table: {e}"))?;
                        unsafe {
                            render_table.setAddress_atIndex(vert_addr, 1);
                            render_table.setAddress_atIndex(compact_idx_addr, 2);
                            for &(slot, addr) in &user_addrs {
                                render_table.setAddress_atIndex(addr, slot);
                            }
                            if use_frag_stats {
                                if let Some((_, _, _, faddr)) = &frag_slot {
                                    render_table.setAddress_atIndex(*faddr, STATS_BUFFER as usize);
                                }
                            }
                        }
                        let ActiveEncoder::Render(ref e, _, _) = self.enc else {
                            unreachable!();
                        };
                        e.setArgumentTable_atStages(
                            &render_table,
                            MTLRenderStages::Vertex | MTLRenderStages::Fragment,
                        );
                        e.drawPrimitives_indirectBuffer(out_prim, compact_draw_addr);
                        self.scratch.keep.tables.push(render_table);
                    } else {
                        let ActiveEncoder::Render(ref e, _, _) = self.enc else {
                            unreachable!();
                        };
                        e.setArgumentTable_atStages(
                            &table,
                            MTLRenderStages::Vertex | MTLRenderStages::Fragment,
                        );
                        for t in 0..plan.threads {
                            e.drawPrimitives_indirectBuffer(
                                out_prim,
                                draw_addr.wrapping_add(24 * u64::from(t)),
                            );
                        }
                    }
                }
            }
            self.scratch.keep.tables.push(table);
        }
        self.scratch.keep.pipelines.push(pipe_arc);
        Ok(())
    }

    fn exec_tessellation_draw(
        &mut self,
        count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
        indexed: Option<(Arc<VkBufferObj>, u64, u32, i32)>,
    ) -> Result<(), String> {
        self.ensure_ycbcr_for_desc(VK_PIPELINE_BIND_POINT_GRAPHICS)?;
        let Some(pipe_arc) = self.graphics_pipe.clone() else {
            return Err("tessellation draw without bound pipeline".into());
        };
        let VkPipelineObj::Tessellation(ref t) = *pipe_arc else {
            return Err("bound pipeline is not a tessellation pipeline".into());
        };
        let t: &TessellationPipelineData = t;
        let input_points = if t.raster.dynamic_mask & DYN_PATCH_CONTROL_POINTS != 0 {
            self.dyn_state
                .patch_control_points
                .unwrap_or(t.patch_control_points)
        } else {
            t.patch_control_points
        };
        if !(1..=32).contains(&input_points) {
            return Err(format!("invalid tessellation patchControlPoints {input_points}"));
        }
        let patch_count = count / input_points;
        if patch_count == 0 {
            return Ok(());
        }
        let used_verts = patch_count * input_points;
        let draw = t
            .iface
            .draw(patch_count, input_points)
            .map_err(|e| e.to_string())?;
        let ctrl_layout = t
            .iface
            .control
            .as_ref()
            .ok_or("tessellation pipeline missing control layout")?;
        let eval_layout = t
            .iface
            .evaluation
            .as_ref()
            .ok_or("tessellation pipeline missing evaluation layout")?;

        let Some(saved_render) = self.saved_render.clone() else {
            return Err("tessellation draw outside active render pass".into());
        };
        let r = &t.raster;
        let discard = if r.dynamic_mask & DYN_RASTERIZER_DISCARD_ENABLE != 0 {
            self.dyn_state
                .rasterizer_discard
                .unwrap_or(r.rasterizer_discard)
        } else {
            r.rasterizer_discard
        };
        let cull = if r.dynamic_mask & DYN_CULL_MODE != 0 {
            self.dyn_state.cull_mode.unwrap_or(r.cull_mode)
        } else {
            r.cull_mode
        };
        let (rt_w, rt_h) = match &saved_render {
            SavedRenderTarget::Subpass { framebuffer, .. } => {
                (framebuffer.width.max(1), framebuffer.height.max(1))
            }
            SavedRenderTarget::Dynamic {
                render_area,
                colors,
                depth,
                ..
            } => {
                let mut w = (render_area.offset.x.max(0) as u32)
                    .saturating_add(render_area.extent.width);
                let mut h = (render_area.offset.y.max(0) as u32)
                    .saturating_add(render_area.extent.height);
                for c in colors {
                    if let Some(ref v) = c.view {
                        w = w.max(v.texture.width() as u32);
                        h = h.max(v.texture.height() as u32);
                    }
                }
                if let Some(Some(v)) = depth.as_ref().map(|d| d.view.as_ref()) {
                    w = w.max(v.texture.width() as u32);
                    h = h.max(v.texture.height() as u32);
                }
                (w.max(1), h.max(1))
            }
        };
        let vp = if r.dynamic_mask & DYN_VIEWPORT != 0 {
            self.dyn_state.viewports.first().copied()
        } else {
            r.static_viewports.first().copied()
        }
        .unwrap_or(VkViewport {
            x: 0.0,
            y: 0.0,
            width: rt_w as f32,
            height: rt_h as f32,
            min_depth: 0.0,
            max_depth: 1.0,
        });
        let (vp_y, vp_h) = if vp.height < 0.0 {
            (vp.y + vp.height, -vp.height)
        } else {
            (vp.y, vp.height)
        };
        let mtl_vp = MTLViewport {
            originX: vp.x as f64,
            originY: vp_y as f64,
            width: vp.width.max(0.0) as f64,
            height: vp_h.max(0.0) as f64,
            znear: vp.min_depth as f64,
            zfar: vp.max_depth as f64,
        };
        let sc = if r.dynamic_mask & DYN_SCISSOR != 0 {
            self.dyn_state.scissors.first().copied()
        } else {
            r.static_scissors.first().copied()
        }
        .unwrap_or(VkRect2D {
            offset: VkOffset2D { x: 0, y: 0 },
            extent: VkExtent2D {
                width: rt_w,
                height: rt_h,
            },
        });
        let sx = (sc.offset.x.max(0) as u32).min(rt_w) as usize;
        let sy = (sc.offset.y.max(0) as u32).min(rt_h) as usize;
        let sw = (sc.offset.x.saturating_add(sc.extent.width as i32).max(0) as u32)
            .min(rt_w)
            .saturating_sub(sx as u32) as usize;
        let sh = (sc.offset.y.saturating_add(sc.extent.height as i32).max(0) as u32)
            .min(rt_h)
            .saturating_sub(sy as u32) as usize;
        let mtl_sc = MTLScissorRect {
            x: sx,
            y: sy,
            width: sw,
            height: sh,
        };
        let should_draw = !discard && (cull & 3) != 3 && sw > 0 && sh > 0 && mtl_vp.width > 0.0 && mtl_vp.height > 0.0;
        let ff = if r.dynamic_mask & DYN_FRONT_FACE != 0 {
            self.dyn_state.front_face.unwrap_or(r.front_face)
        } else {
            r.front_face
        };
        let poly_mode = if r.dynamic_mask & DYN_POLYGON_MODE != 0 {
            self.dyn_state.polygon_mode.unwrap_or(r.polygon_mode)
        } else {
            r.polygon_mode
        };
        let depth_clamp = if r.dynamic_mask & DYN_DEPTH_CLAMP_ENABLE != 0 {
            self.dyn_state.depth_clamp.unwrap_or(r.depth_clamp)
        } else {
            r.depth_clamp
        };
        let depth_clip = if r.dynamic_mask & DYN_DEPTH_CLIP_ENABLE != 0 {
            self.dyn_state.depth_clip.unwrap_or(!depth_clamp)
        } else {
            !depth_clamp
        };
        let bias_en = if r.dynamic_mask & DYN_DEPTH_BIAS_ENABLE != 0 {
            self.dyn_state
                .depth_bias_enable
                .unwrap_or(r.depth_bias_enable)
        } else {
            r.depth_bias_enable
        };
        let (bias_c, bias_cl, bias_s) = if bias_en {
            if r.dynamic_mask & DYN_DEPTH_BIAS != 0 {
                self.dyn_state.depth_bias.unwrap_or((
                    r.depth_bias_constant,
                    r.depth_bias_clamp,
                    r.depth_bias_slope,
                ))
            } else {
                (r.depth_bias_constant, r.depth_bias_clamp, r.depth_bias_slope)
            }
        } else {
            (0.0, 0.0, 0.0)
        };
        let bc = if r.dynamic_mask & DYN_BLEND_CONSTANTS != 0 {
            self.dyn_state.blend_constants.unwrap_or(r.blend_constants)
        } else {
            r.blend_constants
        };
        let st_front = if r.dynamic_mask & DYN_STENCIL_REFERENCE != 0 {
            self.dyn_state
                .stencil_ref_front
                .unwrap_or(r.depth_stencil.front.reference)
        } else {
            r.depth_stencil.front.reference
        };
        let st_back = if r.dynamic_mask & DYN_STENCIL_REFERENCE != 0 {
            self.dyn_state
                .stencil_ref_back
                .unwrap_or(r.depth_stencil.back.reference)
        } else {
            r.depth_stencil.back.reference
        };
        let dss = if !self.has_depth_att && !self.has_stencil_att {
            None
        } else {
            let mut cfg = r.depth_stencil;
            if r.dynamic_mask & DYN_DEPTH_TEST_ENABLE != 0 {
                cfg.depth_test = self.dyn_state.depth_test.unwrap_or(cfg.depth_test);
            }
            if r.dynamic_mask & DYN_DEPTH_WRITE_ENABLE != 0 {
                cfg.depth_write = self.dyn_state.depth_write.unwrap_or(cfg.depth_write);
            }
            if r.dynamic_mask & DYN_DEPTH_COMPARE_OP != 0 {
                cfg.depth_compare = self.dyn_state.depth_compare.unwrap_or(cfg.depth_compare);
            }
            if r.dynamic_mask & DYN_STENCIL_TEST_ENABLE != 0 {
                cfg.stencil_test = self.dyn_state.stencil_test.unwrap_or(cfg.stencil_test);
            }
            if !self.has_depth_att {
                cfg.depth_test = false;
                cfg.depth_write = false;
            }
            if !self.has_stencil_att {
                cfg.stencil_test = false;
            }
            cfg.build(self.dev)
        };

        let attrs =
            self.resolve_tess_vs_attrs(&t.vs_iface.inputs, &t.vertex_bindings, &t.vertex_attrs);

        enum Mtl3Res {
            Buf(usize, Retained<ProtocolObject<dyn MTLBuffer>>, usize),
            Tex(usize, Retained<ProtocolObject<dyn MTLTexture>>),
            Samp(usize, Retained<ProtocolObject<dyn MTLSamplerState>>),
        }

        let state_bytes: Vec<u8> = draw.state.iter().flat_map(|w| w.to_le_bytes()).collect();

        for inst in 0..instance_count {
            self.pause_render_encoder();
            let (state_buf, state_off) = self.scratch.alloc_bytes(&state_bytes)?;
            let state_addr = state_buf.gpuAddress().wrapping_add(state_off as u64);
            let in_addr = if !attrs.is_empty() {
                let bytes = (used_verts as usize) * (t.vs_iface.in_words as usize) * 4;
                self.scratch.alloc_zeroed(bytes)?
            } else {
                0
            };
            let (verts_buf, verts_off) = self.scratch.alloc_zeroed_buf(draw.vertex_bytes)?;
            let verts_addr = verts_buf.gpuAddress().wrapping_add(verts_off as u64);
            let (patches_buf, patches_off) = self.scratch.alloc_zeroed_buf(draw.patch_bytes)?;
            let patches_addr = patches_buf.gpuAddress().wrapping_add(patches_off as u64);
            let (factors_buf, factors_off) = self.scratch.alloc_zeroed_buf(draw.factor_bytes)?;
            let factors_addr = factors_buf.gpuAddress().wrapping_add(factors_off as u64);

            self.unpack_vertices(
                &attrs,
                in_addr,
                used_verts,
                t.vs_iface.in_words,
                10, // PATCH_LIST
                first_vertex,
                first_instance.wrapping_add(inst),
                indexed.as_ref(),
            )?;

            let vs_params: [u32; 5] = [
                used_verts,
                first_vertex,
                first_instance.wrapping_add(inst),
                t.vs_iface.in_words,
                draw.input_slots,
            ];
            let vs_params_addr = self.scratch.alloc_addr(struct_bytes(&vs_params))?;
            let vs_table = self.build_argument_table(&t.vs_meta, false, &[])?;
            unsafe {
                vs_table.setAddress_atIndex(vs_params_addr, TESS_VS_PARAMS_SLOT as usize);
                if in_addr != 0 {
                    vs_table.setAddress_atIndex(in_addr, TESS_VS_IN_SLOT as usize);
                }
                vs_table.setAddress_atIndex(verts_addr, TESS_VS_OUT_SLOT as usize);
            }
            self.ensure_compute()?;
            {
                let ActiveEncoder::Compute(ref e) = self.enc else {
                    unreachable!();
                };
                e.setComputePipelineState(&t.vs_pso);
                e.setArgumentTable(Some(&vs_table));
                e.dispatchThreadgroups_threadsPerThreadgroup(
                    MTLSize {
                        width: (used_verts as usize).div_ceil(64).max(1),
                        height: 1,
                        depth: 1,
                    },
                    MTLSize {
                        width: 64,
                        height: 1,
                        depth: 1,
                    },
                );
                e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                    MTLStages::Dispatch,
                    MTLStages::Dispatch,
                    MTL4VisibilityOptions::Device,
                );
            }

            let atd = MTL4ArgumentTableDescriptor::new();
            atd.setInitializeBindings(true);
            atd.setMaxBufferBindCount(31);
            atd.setMaxTextureBindCount(vk_shader::MAX_TEXTURES as usize);
            atd.setMaxSamplerStateBindCount(vk_shader::MAX_SAMPLERS as usize);
            let ctrl_table = self
                .dev
                .dev
                .newArgumentTableWithDescriptor_error(&atd)
                .map_err(|e| format!("tess control argument table: {e}"))?;
            unsafe {
                ctrl_table.setAddress_atIndex(state_addr, vk_tess::STATE);
                ctrl_table.setAddress_atIndex(verts_addr, vk_tess::VERTICES);
                ctrl_table.setAddress_atIndex(patches_addr, vk_tess::PATCHES);
                ctrl_table.setAddress_atIndex(factors_addr, vk_tess::FACTORS);
            }
            self.bind_tess_stage_resources(&ctrl_table, &ctrl_layout.resources, "TCS")?;
            {
                let ActiveEncoder::Compute(ref e) = self.enc else {
                    unreachable!();
                };
                e.setComputePipelineState(&t.ctrl_pso);
                e.setArgumentTable(Some(&ctrl_table));
                e.dispatchThreadgroups_threadsPerThreadgroup(
                    MTLSize {
                        width: draw.patch_count as usize,
                        height: 1,
                        depth: 1,
                    },
                    MTLSize {
                        width: draw.threads_per_patch.max(1) as usize,
                        height: 1,
                        depth: 1,
                    },
                );
            }
            self.scratch.keep.tables.push(ctrl_table);

            let spacing_code = draw.spacing.code();
            if let Some((mask, dst)) = self.active_pstats_addr() {
                if mask & VK_QUERY_PIPELINE_STATISTIC_CLIPPING_PRIMITIVES_BIT != 0 && !discard {
                    let is_quad = draw.domain == vk_tess::Domain::Quad;
                    let is_cw = draw.order == vk_tess::Order::Cw;
                    let counts_bytes = (draw.patch_count as usize)
                        .checked_mul(4)
                        .ok_or("tess clip-stats counts buffer overflow")?;
                    let (counts_buf, counts_off) = self.scratch.alloc_zeroed_buf(counts_bytes)?;
                    let counts_addr = counts_buf.gpuAddress().wrapping_add(counts_off as u64);
                    let (offsets_buf, offsets_off) = self.scratch.alloc_zeroed_buf(counts_bytes)?;
                    let offsets_addr = offsets_buf.gpuAddress().wrapping_add(offsets_off as u64);
                    let (totals_buf, totals_off) = self.scratch.alloc_zeroed_buf(8)?;
                    let totals_addr = totals_buf.gpuAddress().wrapping_add(totals_off as u64);
                    let count_params = TessCountParams {
                        factors_addr,
                        counts_addr,
                        offsets_addr,
                        totals_addr,
                        patch_count: draw.patch_count,
                        is_quad: u32::from(is_quad),
                        spacing: spacing_code,
                        _pad: 0,
                    };
                    self.compute_dispatch_barrier();
                    self.dispatch_util_1d(
                        "vk_tess_count",
                        struct_bytes(&count_params),
                        draw.patch_count,
                    )?;
                    self.compute_dispatch_barrier();
                    self.encode_prefix_scan(
                        counts_addr,
                        offsets_addr,
                        draw.patch_count,
                        0,
                        1,
                        1,
                        totals_addr,
                    )?;
                    let max_tris_per_patch: u32 = match (is_quad, spacing_code == 2) {
                        (true, false) => 8192,
                        (true, true) => 7938,
                        (false, false) => 6144,
                        (false, true) => 5953,
                    };
                    let inline_max = draw
                        .patch_count
                        .checked_mul(max_tris_per_patch)
                        .filter(|&mt| {
                            mt > 0
                                && draw.patch_count <= 65_536
                                && (mt as usize).checked_mul(96).is_some_and(|b| {
                                    b <= self.dev.profile.tess_inline_scratch_budget
                                })
                        });
                    if let Some(max_tris) = inline_max {
                        // Zero-stall GPU-only indirect tessellation clip-stats path.
                        let eval_cs_pso = t.eval_cs_pipeline(self.dev)?;
                        let clip_tg = self.util_indirect_tg("vk_pstats_clip_prims")?;
                        let buf_bytes = (max_tris as usize) * 3 * 16;
                        let coords_addr = self.scratch.alloc_zeroed(buf_bytes)?;
                        let pos_addr = self.scratch.alloc_zeroed(buf_bytes)?;
                        let fm_entry = TessGeomFieldMap {
                            src_slot: 0,
                            dst_word: 0,
                            lanes: 4,
                            _pad: 0,
                        };
                        let field_map_addr = self.scratch.alloc_addr(struct_bytes(&fm_entry))?;
                        let eval_params = TessEvalParams {
                            coords_addr,
                            field_map_addr,
                            out_words_addr: pos_addr,
                            vertex_count: 0,
                            dst_stride: 4,
                            field_count: 1,
                            _pad: 0,
                        };
                        let eval_params_addr =
                            self.scratch.alloc_addr(struct_bytes(&eval_params))?;
                        let eval_ind_addr = self.scratch.alloc_zeroed(12)?;
                        let clip_ind_addr = self.scratch.alloc_zeroed(12)?;
                        let prep = TessPrepareIndirectParams {
                            totals_addr,
                            eval_params_addr,
                            eval_ind_addr,
                            expand_ind_addr: 0,
                            clip_ind_addr,
                            pstats_dst: 0,
                            invocations: 1,
                            geom_tg: 1,
                            util_tg: clip_tg,
                            write_pstats: 0,
                        };
                        self.dispatch_util_1d("vk_tess_prepare_indirect", struct_bytes(&prep), 1)?;
                        let emit_params = TessEmitParams {
                            factors_addr,
                            counts_addr,
                            offsets_addr,
                            out_coords_addr: coords_addr,
                            patch_count: draw.patch_count,
                            is_quad: u32::from(is_quad),
                            is_cw: u32::from(is_cw),
                            spacing: spacing_code,
                        };
                        self.dispatch_util_1d(
                            "vk_tess_emit",
                            struct_bytes(&emit_params),
                            draw.patch_count,
                        )?;
                        let eval_table = self
                            .dev
                            .dev
                            .newArgumentTableWithDescriptor_error(&atd)
                            .map_err(|e| format!("tess clip-stats eval table: {e}"))?;
                        unsafe {
                            eval_table.setAddress_atIndex(state_addr, vk_tess::STATE);
                            eval_table.setAddress_atIndex(eval_params_addr, TESS_EVAL_PARAMS_SLOT);
                            eval_table.setAddress_atIndex(patches_addr, vk_tess::PATCHES);
                        }
                        self.bind_tess_stage_resources(
                            &eval_table,
                            &eval_layout.resources,
                            "TES",
                        )?;
                        self.compute_dispatch_barrier();
                        {
                            let ActiveEncoder::Compute(ref e) = self.enc else {
                                unreachable!();
                            };
                            e.setComputePipelineState(eval_cs_pso);
                            e.setArgumentTable(Some(&eval_table));
                            unsafe {
                                e.dispatchThreadgroupsWithIndirectBuffer_threadsPerThreadgroup(
                                    eval_ind_addr,
                                    MTLSize {
                                        width: 64,
                                        height: 1,
                                        depth: 1,
                                    },
                                );
                            }
                        }
                        self.compute_dispatch_barrier();
                        let cp = PstatsClipPrimsParams {
                            dst,
                            pos_addr,
                            prim_count: 0,
                            arity: 3,
                            stride_words: 4,
                            depth_clamp: u32::from(!depth_clip),
                            count_addr: totals_addr,
                        };
                        self.dispatch_util_indirect(
                            "vk_pstats_clip_prims",
                            struct_bytes(&cp),
                            clip_ind_addr,
                            clip_tg,
                        )?;
                        self.scratch.keep.tables.push(eval_table);
                        self.compute_dispatch_barrier();
                    } else {
                        self.scratch.keep.pipelines.push(Arc::clone(&pipe_arc));
                        self.end_encoder();
                        self.flush_pending_queries()?;
                        self.end_encoder();
                        let rset = self.scratch.take_for_flush();
                        self.bridge
                            .flush_and_wait(self.cb, rset, self.scratch.keep)?;
                        self.pending_queue_barrier = true;
                        self.paused_render = true;
                        self.retain_active_pstats();
                        {
                            let fresh_rset = self.scratch.ensure_residency()?;
                            for b in [
                                &state_buf,
                                &patches_buf,
                                &factors_buf,
                                &counts_buf,
                                &offsets_buf,
                            ] {
                                fresh_rset.addAllocation(ProtocolObject::from_ref(&**b));
                            }
                        }
                        for b in [&state_buf, &patches_buf, &factors_buf, &counts_buf, &offsets_buf]
                        {
                            self.scratch.keep.scratch.push(b.clone());
                        }
                        self.scratch.keep.pipelines.push(Arc::clone(&pipe_arc));
                        let (total_tris, overflow) = unsafe {
                            let p = (totals_buf.contents().as_ptr() as *const u8).add(totals_off)
                                as *const u32;
                            (rd(p), rd(p.add(1)))
                        };
                        if overflow != 0 {
                            return Err("tess clip-stats triangle count overflow".into());
                        }
                        if total_tris > 0 {
                            let eval_cs_pso = t.eval_cs_pipeline(self.dev)?;
                            let total_verts = total_tris
                                .checked_mul(3)
                                .ok_or("tess clip-stats vertex count overflow")?;
                            let buf_bytes = (total_verts as usize)
                                .checked_mul(16)
                                .ok_or("tess clip-stats buffer overflow")?;
                            let coords_addr = self.scratch.alloc_zeroed(buf_bytes)?;
                            let pos_addr = self.scratch.alloc_zeroed(buf_bytes)?;
                            let fm_entry = TessGeomFieldMap {
                                src_slot: 0,
                                dst_word: 0,
                                lanes: 4,
                                _pad: 0,
                            };
                            let field_map_addr = self.scratch.alloc_addr(struct_bytes(&fm_entry))?;
                            let eval_params = TessEvalParams {
                                coords_addr,
                                field_map_addr,
                                out_words_addr: pos_addr,
                                vertex_count: total_verts,
                                dst_stride: 4,
                                field_count: 1,
                                _pad: 0,
                            };
                            let eval_params_addr =
                                self.scratch.alloc_addr(struct_bytes(&eval_params))?;
                            let eval_table = self
                                .dev
                                .dev
                                .newArgumentTableWithDescriptor_error(&atd)
                                .map_err(|e| format!("tess clip-stats eval table: {e}"))?;
                            unsafe {
                                eval_table.setAddress_atIndex(state_addr, vk_tess::STATE);
                                eval_table
                                    .setAddress_atIndex(eval_params_addr, TESS_EVAL_PARAMS_SLOT);
                                eval_table.setAddress_atIndex(patches_addr, vk_tess::PATCHES);
                            }
                            self.bind_tess_stage_resources(
                                &eval_table,
                                &eval_layout.resources,
                                "TES",
                            )?;
                            let emit_params = TessEmitParams {
                                factors_addr,
                                counts_addr,
                                offsets_addr,
                                out_coords_addr: coords_addr,
                                patch_count: draw.patch_count,
                                is_quad: u32::from(is_quad),
                                is_cw: u32::from(is_cw),
                                spacing: spacing_code,
                            };
                            self.dispatch_util_1d(
                                "vk_tess_emit",
                                struct_bytes(&emit_params),
                                draw.patch_count,
                            )?;
                            self.compute_dispatch_barrier();
                            {
                                let ActiveEncoder::Compute(ref e) = self.enc else {
                                    unreachable!();
                                };
                                e.setComputePipelineState(eval_cs_pso);
                                e.setArgumentTable(Some(&eval_table));
                                e.dispatchThreadgroups_threadsPerThreadgroup(
                                    MTLSize {
                                        width: (total_verts as usize).div_ceil(64).max(1),
                                        height: 1,
                                        depth: 1,
                                    },
                                    MTLSize {
                                        width: 64,
                                        height: 1,
                                        depth: 1,
                                    },
                                );
                            }
                            self.compute_dispatch_barrier();
                            let cp = PstatsClipPrimsParams {
                                dst,
                                pos_addr,
                                prim_count: total_tris,
                                arity: 3,
                                stride_words: 4,
                                depth_clamp: u32::from(!depth_clip),
                                count_addr: 0,
                            };
                            self.dispatch_util_1d(
                                "vk_pstats_clip_prims",
                                struct_bytes(&cp),
                                total_tris,
                            )?;
                            self.scratch.keep.tables.push(eval_table);
                            self.compute_dispatch_barrier();
                        }
                    }
                }
            }

            let mut eval_res: Vec<Mtl3Res> = Vec::new();
            for res in &eval_layout.resources {
                match res.kind {
                    vk_tess::ResourceKind::Push => {
                        let n = (res.bytes as usize).clamp(4, self.push_constants.len());
                        let slice = self.push_constants[..n].to_vec();
                        let (b, off) = self.scratch.alloc_bytes(&slice)?;
                        eval_res.push(Mtl3Res::Buf(res.slot as usize, b, off));
                    }
                    vk_tess::ResourceKind::Uniform => {
                        let [set, binding] = res.descriptor.ok_or("missing TES descriptor")?;
                        let val = self
                            .graphics_desc
                            .sets
                            .get(&set)
                            .and_then(|s| s.entries.get(&(binding, 0)))
                            .cloned();
                        let dyn_off = self
                            .graphics_desc
                            .dynamic_offsets
                            .get(&(set, binding))
                            .copied()
                            .unwrap_or(0);
                        let Some(DescriptorValue::Buffer { buffer, offset, .. }) = val else {
                            return Err(format!("TES missing uniform set={set} binding={binding}"));
                        };
                        let bound = buffer.binding().ok_or("unbound TES uniform buffer")?.clone();
                        eval_res.push(Mtl3Res::Buf(
                            res.slot as usize,
                            bound.mtl,
                            (bound.offset + offset + dyn_off) as usize,
                        ));
                        self.scratch.keep.buffers.push(buffer);
                    }
                    vk_tess::ResourceKind::Texture2d => {
                        let [set, binding] = res.descriptor.ok_or("missing TES descriptor")?;
                        let val = self
                            .graphics_desc
                            .sets
                            .get(&set)
                            .and_then(|s| s.entries.get(&(binding, 0)))
                            .cloned();
                        let Some(DescriptorValue::Image { view: Some(v), .. }) = val else {
                            return Err(format!("TES missing texture set={set} binding={binding}"));
                        };
                        eval_res.push(Mtl3Res::Tex(res.slot as usize, v.texture.clone()));
                        self.scratch.keep.views.push(v);
                    }
                    vk_tess::ResourceKind::Sampler => {
                        let [set, binding] = res.descriptor.ok_or("missing TES descriptor")?;
                        let val = self
                            .graphics_desc
                            .sets
                            .get(&set)
                            .and_then(|s| s.entries.get(&(binding, 0)))
                            .cloned();
                        let Some(DescriptorValue::Image {
                            sampler: Some(s), ..
                        }) = val
                        else {
                            return Err(format!("TES missing sampler set={set} binding={binding}"));
                        };
                        eval_res.push(Mtl3Res::Samp(res.slot as usize, s.mtl.clone()));
                        self.scratch.keep.samplers.push(s);
                    }
                }
            }

            let mut fs_res: Vec<Mtl3Res> = Vec::new();
            if let Some(ref fm) = t.fs_meta {
                let mut sizes = if fm.sizes_words > 0 {
                    vec![0u32; fm.sizes_words as usize]
                } else {
                    Vec::new()
                };
                for fr in &fm.resources {
                    let val = self
                        .graphics_desc
                        .sets
                        .get(&fr.set)
                        .and_then(|s| s.entries.get(&(fr.binding, 0)))
                        .cloned();
                    let dyn_off = self
                        .graphics_desc
                        .dynamic_offsets
                        .get(&(fr.set, fr.binding))
                        .copied()
                        .unwrap_or(0);
                    match (fr.kind, val) {
                        (
                            ResourceKind::Buffer,
                            Some(DescriptorValue::Buffer {
                                buffer,
                                offset,
                                range,
                            }),
                        ) => {
                            let bound =
                                buffer.binding().ok_or("unbound tess FS buffer")?.clone();
                            let total_off = offset.saturating_add(dyn_off);
                            let visible = if range == VK_WHOLE_SIZE {
                                buffer.size.saturating_sub(total_off)
                            } else {
                                range.min(buffer.size.saturating_sub(total_off))
                            };
                            if let Some(idx) = fr.size_index {
                                if let Some(slot) = sizes.get_mut(idx as usize) {
                                    *slot = visible.min(u32::MAX as u64) as u32;
                                }
                            }
                            fs_res.push(Mtl3Res::Buf(
                                fr.slot as usize,
                                bound.mtl,
                                (bound.offset + total_off) as usize,
                            ));
                            self.scratch.keep.buffers.push(buffer);
                        }
                        (
                            ResourceKind::Texture,
                            Some(DescriptorValue::Image { view: Some(v), .. }),
                        ) => {
                            fs_res.push(Mtl3Res::Tex(fr.slot as usize, v.texture.clone()));
                            self.scratch.keep.views.push(v);
                        }
                        (
                            ResourceKind::Sampler,
                            Some(DescriptorValue::Image {
                                sampler: Some(s), ..
                            }),
                        ) => {
                            fs_res.push(Mtl3Res::Samp(fr.slot as usize, s.mtl.clone()));
                            self.scratch.keep.samplers.push(s);
                        }
                        (
                            ResourceKind::CombinedImageSampler,
                            Some(DescriptorValue::Image { view, sampler }),
                        ) => {
                            if let Some(v) = view {
                                fs_res.push(Mtl3Res::Tex(fr.slot as usize, v.texture.clone()));
                                self.scratch.keep.views.push(v);
                            }
                            if let (Some(s), Some(ss)) = (sampler, fr.sampler_slot) {
                                fs_res.push(Mtl3Res::Samp(ss as usize, s.mtl.clone()));
                                self.scratch.keep.samplers.push(s);
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(da) = fm.descriptor_arrays().map_err(|e| e.to_string())? {
                    let snapshot = self.build_descriptor_array_snapshot(&da, false, &mut sizes)?;
                    for (slot, buf) in snapshot.table_buffers() {
                        fs_res.push(Mtl3Res::Buf(slot as usize, buf.clone(), 0));
                    }
                    self.scratch.keep.array_snapshots.push(snapshot);
                }
                if let Some(pc_size) = fm.push_constant_size {
                    let n = (pc_size as usize).min(self.push_constants.len());
                    let slice = self.push_constants[..n].to_vec();
                    let (b, off) = self.scratch.alloc_bytes(&slice)?;
                    fs_res.push(Mtl3Res::Buf(
                        vk_shader::PUSH_CONSTANT_BUFFER as usize,
                        b,
                        off,
                    ));
                }
                if !sizes.is_empty() {
                    let bytes: Vec<u8> = sizes.iter().flat_map(|w| w.to_le_bytes()).collect();
                    let (b, off) = self.scratch.alloc_bytes(&bytes)?;
                    fs_res.push(Mtl3Res::Buf(vk_shader::SIZES_BUFFER as usize, b, off));
                }
            }

            let frag_slot = self.active_frag_stats_slot();
            let use_frag_stats = frag_slot.is_some()
                && t.fs_meta.is_some()
                && should_draw
                && !t.raster.rasterizer_discard;
            if use_frag_stats {
                if let Some((pool, fbuf, foff, _)) = frag_slot {
                    fs_res.push(Mtl3Res::Buf(STATS_BUFFER as usize, fbuf, foff));
                    retain_query_pool(&mut self.scratch.keep, &pool);
                }
            }

            if let Some(ref d) = dss {
                self.scratch.keep.dss.push(d.clone());
            }
            match &saved_render {
                SavedRenderTarget::Subpass { framebuffer, .. } => {
                    for v in &framebuffer.attachments {
                        self.scratch.keep.views.push(Arc::clone(v));
                    }
                }
                SavedRenderTarget::Dynamic {
                    colors,
                    depth,
                    stencil,
                    ..
                } => {
                    for c in colors {
                        if let Some(ref v) = c.view {
                            self.scratch.keep.views.push(Arc::clone(v));
                        }
                        if let Some(ref rv) = c.resolve_view {
                            self.scratch.keep.views.push(Arc::clone(rv));
                        }
                    }
                    for att in [depth, stencil].into_iter().flatten() {
                        if let Some(ref v) = att.view {
                            self.scratch.keep.views.push(Arc::clone(v));
                        }
                    }
                }
            }
            self.scratch.keep.pipelines.push(Arc::clone(&pipe_arc));
            if let Some((mask, dst)) = self.active_pstats_addr() {
                let mut d = [0u64; 11];
                d[0] = u64::from(used_verts);
                d[1] = u64::from(draw.patch_count);
                d[2] = u64::from(used_verts);
                d[8] = u64::from(draw.patch_count);
                self.record_pstat_const(d);
                if mask
                    & (VK_QUERY_PIPELINE_STATISTIC_TESSELLATION_EVALUATION_SHADER_INVOCATIONS_BIT
                        | VK_QUERY_PIPELINE_STATISTIC_CLIPPING_INVOCATIONS_BIT)
                    != 0
                {
                    self.pending_pstat_ops.push(PstatOp::Tess {
                        dst,
                        factors_addr,
                        patch_count: draw.patch_count,
                        is_quad: draw.domain == vk_tess::Domain::Quad,
                        clip: !discard,
                        spacing: spacing_code,
                    });
                }
            }
            self.retain_active_pstats();
            self.end_encoder();
            self.flush_pending_queries()?;
            self.end_encoder();

            let eval_pso = if use_frag_stats {
                t.stats_eval_pso(self.dev)?.clone()
            } else {
                t.eval_pso.clone()
            };
            let has_depth = self.has_depth_att;
            let saved_ref = &saved_render;
            let dss_ref = &dss;
            let rset = self.scratch.take_for_flush();
            let mut run = |mcb: &ProtocolObject<dyn MTLCommandBuffer>| -> Result<(), String> {
                if !should_draw {
                    return Ok(());
                }
                let pass = MTLRenderPassDescriptor::new();
                match saved_ref {
                    SavedRenderTarget::Subpass {
                        render_pass,
                        framebuffer,
                        subpass,
                        ..
                    } => {
                        let sp = render_pass
                            .subpasses
                            .get(*subpass)
                            .ok_or("invalid subpass index")?;
                        for (i, &att_idx) in sp.color_attachments.iter().enumerate().take(8) {
                            if att_idx == VK_ATTACHMENT_UNUSED {
                                continue;
                            }
                            let view = framebuffer
                                .attachments
                                .get(att_idx as usize)
                                .ok_or("bad fb attachment")?;
                            let ca =
                                unsafe { pass.colorAttachments().objectAtIndexedSubscript(i) };
                            ca.setTexture(Some(&view.texture));
                            ca.setLoadAction(MTLLoadAction::Load);
                            let res_idx = sp
                                .resolve_attachments
                                .get(i)
                                .copied()
                                .unwrap_or(VK_ATTACHMENT_UNUSED);
                            if res_idx != VK_ATTACHMENT_UNUSED {
                                if let Some(rv) = framebuffer.attachments.get(res_idx as usize) {
                                    ca.setResolveTexture(Some(&rv.texture));
                                    ca.setStoreAction(MTLStoreAction::StoreAndMultisampleResolve);
                                } else {
                                    ca.setStoreAction(MTLStoreAction::Store);
                                }
                            } else {
                                ca.setStoreAction(MTLStoreAction::Store);
                            }
                        }
                        if let Some(ds_idx) = sp.depth_stencil_attachment {
                            if ds_idx != VK_ATTACHMENT_UNUSED {
                                let desc = render_pass
                                    .attachments
                                    .get(ds_idx as usize)
                                    .ok_or("bad ds attachment")?;
                                let view = framebuffer
                                    .attachments
                                    .get(ds_idx as usize)
                                    .ok_or("bad fb ds attachment")?;
                                if vk_is_depth_format(desc.format) {
                                    let da = pass.depthAttachment();
                                    da.setTexture(Some(&view.texture));
                                    da.setLoadAction(MTLLoadAction::Load);
                                    da.setStoreAction(MTLStoreAction::Store);
                                }
                                if vk_is_stencil_format(desc.format) {
                                    let sa = pass.stencilAttachment();
                                    sa.setTexture(Some(&view.texture));
                                    sa.setLoadAction(MTLLoadAction::Load);
                                    sa.setStoreAction(MTLStoreAction::Store);
                                }
                            }
                        }
                        pass.setRenderTargetWidth(framebuffer.width.max(1) as usize);
                        pass.setRenderTargetHeight(framebuffer.height.max(1) as usize);
                        if framebuffer.layers > 1 {
                            pass.setRenderTargetArrayLength(framebuffer.layers as usize);
                        }
                    }
                    SavedRenderTarget::Dynamic {
                        layer_count,
                        colors,
                        depth,
                        stencil,
                        ..
                    } => {
                        for (i, c) in colors.iter().enumerate().take(8) {
                            let Some(ref view) = c.view else { continue };
                            let ca =
                                unsafe { pass.colorAttachments().objectAtIndexedSubscript(i) };
                            ca.setTexture(Some(&view.texture));
                            ca.setLoadAction(MTLLoadAction::Load);
                            if let Some(ref rv) = c.resolve_view {
                                ca.setResolveTexture(Some(&rv.texture));
                                ca.setStoreAction(MTLStoreAction::StoreAndMultisampleResolve);
                            } else {
                                ca.setStoreAction(MTLStoreAction::Store);
                            }
                        }
                        if let Some(Some(ref view)) = depth.as_ref().map(|d| &d.view) {
                            let da = pass.depthAttachment();
                            da.setTexture(Some(&view.texture));
                            da.setLoadAction(MTLLoadAction::Load);
                            da.setStoreAction(MTLStoreAction::Store);
                        }
                        if let Some(Some(ref view)) = stencil.as_ref().map(|s| &s.view) {
                            let sa = pass.stencilAttachment();
                            sa.setTexture(Some(&view.texture));
                            sa.setLoadAction(MTLLoadAction::Load);
                            sa.setStoreAction(MTLStoreAction::Store);
                        }
                        pass.setRenderTargetWidth(rt_w as usize);
                        pass.setRenderTargetHeight(rt_h as usize);
                        if *layer_count > 1 {
                            pass.setRenderTargetArrayLength(*layer_count as usize);
                        }
                    }
                }
                let re = mcb
                    .renderCommandEncoderWithDescriptor(&pass)
                    .ok_or("failed to create Metal 3 render encoder for tessellation")?;
                re.setRenderPipelineState(&eval_pso);
                re.setViewport(mtl_vp);
                re.setScissorRect(mtl_sc);
                re.setCullMode(vk_cull_mode(cull));
                re.setFrontFacingWinding(vk_front_face(ff));
                re.setDepthClipMode(if depth_clip {
                    MTLDepthClipMode::Clip
                } else {
                    MTLDepthClipMode::Clamp
                });
                re.setTriangleFillMode(if poly_mode == 1 {
                    MTLTriangleFillMode::Lines
                } else {
                    MTLTriangleFillMode::Fill
                });
                if has_depth {
                    re.setDepthBias_slopeScale_clamp(bias_c, bias_s, bias_cl);
                }
                re.setBlendColorRed_green_blue_alpha(bc[0], bc[1], bc[2], bc[3]);
                if let Some(ref d) = dss_ref {
                    re.setDepthStencilState(Some(d));
                }
                re.setStencilFrontReferenceValue_backReferenceValue(st_front, st_back);
                unsafe {
                    re.setVertexBuffer_offset_atIndex(Some(&state_buf), state_off, vk_tess::STATE);
                    re.setVertexBuffer_offset_atIndex(
                        Some(&patches_buf),
                        patches_off,
                        vk_tess::PATCHES,
                    );
                    for item in &eval_res {
                        match item {
                            Mtl3Res::Buf(s, b, off) => {
                                re.setVertexBuffer_offset_atIndex(Some(b), *off, *s)
                            }
                            Mtl3Res::Tex(s, tex) => re.setVertexTexture_atIndex(Some(tex), *s),
                            Mtl3Res::Samp(s, smp) => {
                                re.setVertexSamplerState_atIndex(Some(smp), *s)
                            }
                        }
                    }
                    for item in &fs_res {
                        match item {
                            Mtl3Res::Buf(s, b, off) => {
                                re.setFragmentBuffer_offset_atIndex(Some(b), *off, *s)
                            }
                            Mtl3Res::Tex(s, tex) => re.setFragmentTexture_atIndex(Some(tex), *s),
                            Mtl3Res::Samp(s, smp) => {
                                re.setFragmentSamplerState_atIndex(Some(smp), *s)
                            }
                        }
                    }
                    re.setTessellationFactorBuffer_offset_instanceStride(
                        Some(&factors_buf),
                        factors_off,
                        0,
                    );
                    re.drawPatches_patchStart_patchCount_patchIndexBuffer_patchIndexBufferOffset_instanceCount_baseInstance(
                        draw.state[1] as usize,
                        0,
                        draw.patch_count as usize,
                        None,
                        0,
                        1,
                        0,
                    );
                }
                re.endEncoding();
                Ok(())
            };
            self.bridge
                .flush_and_run_mtl3(self.cb, rset, self.scratch.keep, &mut run)?;
            self.pending_queue_barrier = true;
            self.paused_render = true;
            self.retain_active_pstats();
        }
        Ok(())
    }

    fn exec_tess_geom_draw(
        &mut self,
        count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
        indexed: Option<(Arc<VkBufferObj>, u64, u32, i32)>,
    ) -> Result<(), String> {
        self.ensure_ycbcr_for_desc(VK_PIPELINE_BIND_POINT_GRAPHICS)?;
        let Some(pipe_arc) = self.graphics_pipe.clone() else {
            return Err("tess+geom draw without bound pipeline".into());
        };
        let VkPipelineObj::TessGeom(ref tg) = *pipe_arc else {
            return Err("bound pipeline is not a tess+geom pipeline".into());
        };
        let tg: &TessGeomPipelineData = tg;
        let input_points = if tg.raster.dynamic_mask & DYN_PATCH_CONTROL_POINTS != 0 {
            self.dyn_state
                .patch_control_points
                .unwrap_or(tg.patch_control_points)
        } else {
            tg.patch_control_points
        };
        if !(1..=32).contains(&input_points) {
            return Err(format!("invalid tessellation patchControlPoints {input_points}"));
        }
        let patch_count = count / input_points;
        if patch_count == 0 {
            return Ok(());
        }
        let used_verts = patch_count * input_points;
        let draw = tg
            .tess_iface
            .draw(patch_count, input_points)
            .map_err(|e| e.to_string())?;
        let ctrl_layout = tg
            .tess_iface
            .control
            .as_ref()
            .ok_or("tess+geom pipeline missing control layout")?;
        let eval_layout = tg
            .tess_iface
            .evaluation
            .as_ref()
            .ok_or("tess+geom pipeline missing evaluation layout")?;
        let is_quad = draw.domain == vk_tess::Domain::Quad;
        let is_cw = draw.order == vk_tess::Order::Cw;
        let out_prim = match tg.geom_iface.modes.output {
            vk_geom::Output::Points => MTLPrimitiveType::Point,
            vk_geom::Output::LineStrip => MTLPrimitiveType::Line,
            vk_geom::Output::TriangleStrip => MTLPrimitiveType::Triangle,
        };
        let discard = if tg.raster.dynamic_mask & DYN_RASTERIZER_DISCARD_ENABLE != 0 {
            self.dyn_state
                .rasterizer_discard
                .unwrap_or(tg.raster.rasterizer_discard)
        } else {
            tg.raster.rasterizer_discard
        };

        let attrs =
            self.resolve_tess_vs_attrs(&tg.vs_iface.inputs, &tg.vertex_bindings, &tg.vertex_attrs);
        let state_bytes: Vec<u8> = draw.state.iter().flat_map(|w| w.to_le_bytes()).collect();
        let field_map_bytes: &[u8] = unsafe {
            std::slice::from_raw_parts(
                tg.field_map.as_ptr() as *const u8,
                std::mem::size_of_val(tg.field_map.as_slice()),
            )
        };

        for inst in 0..instance_count {
            self.pause_render_encoder();
            let (state_buf, state_off) = self.scratch.alloc_bytes(&state_bytes)?;
            let state_addr = state_buf.gpuAddress().wrapping_add(state_off as u64);
            let in_addr = if !attrs.is_empty() {
                let bytes = (used_verts as usize) * (tg.vs_iface.in_words as usize) * 4;
                self.scratch.alloc_zeroed(bytes)?
            } else {
                0
            };
            let (verts_buf, verts_off) = self.scratch.alloc_zeroed_buf(draw.vertex_bytes)?;
            let verts_addr = verts_buf.gpuAddress().wrapping_add(verts_off as u64);
            let (patches_buf, patches_off) = self.scratch.alloc_zeroed_buf(draw.patch_bytes)?;
            let patches_addr = patches_buf.gpuAddress().wrapping_add(patches_off as u64);
            let (factors_buf, factors_off) = self.scratch.alloc_zeroed_buf(draw.factor_bytes)?;
            let factors_addr = factors_buf.gpuAddress().wrapping_add(factors_off as u64);
            let counts_bytes = (draw.patch_count as usize)
                .checked_mul(4)
                .ok_or("tess+geom counts buffer overflow")?;
            let (counts_buf, counts_off) = self.scratch.alloc_zeroed_buf(counts_bytes)?;
            let counts_addr = counts_buf.gpuAddress().wrapping_add(counts_off as u64);
            let (offsets_buf, offsets_off) = self.scratch.alloc_zeroed_buf(counts_bytes)?;
            let offsets_addr = offsets_buf.gpuAddress().wrapping_add(offsets_off as u64);
            let (totals_buf, totals_off) = self.scratch.alloc_zeroed_buf(8)?;
            let totals_addr = totals_buf.gpuAddress().wrapping_add(totals_off as u64);

            self.unpack_vertices(
                &attrs,
                in_addr,
                used_verts,
                tg.vs_iface.in_words,
                10,
                first_vertex,
                first_instance.wrapping_add(inst),
                indexed.as_ref(),
            )?;

            let vs_params: [u32; 5] = [
                used_verts,
                first_vertex,
                first_instance.wrapping_add(inst),
                tg.vs_iface.in_words,
                draw.input_slots,
            ];
            let vs_params_addr = self.scratch.alloc_addr(struct_bytes(&vs_params))?;
            let vs_table = self.build_argument_table(&tg.vs_meta, false, &[])?;
            unsafe {
                vs_table.setAddress_atIndex(vs_params_addr, TESS_VS_PARAMS_SLOT as usize);
                if in_addr != 0 {
                    vs_table.setAddress_atIndex(in_addr, TESS_VS_IN_SLOT as usize);
                }
                vs_table.setAddress_atIndex(verts_addr, TESS_VS_OUT_SLOT as usize);
            }
            self.ensure_compute()?;
            {
                let ActiveEncoder::Compute(ref e) = self.enc else {
                    unreachable!();
                };
                e.setComputePipelineState(&tg.vs_pso);
                e.setArgumentTable(Some(&vs_table));
                e.dispatchThreadgroups_threadsPerThreadgroup(
                    MTLSize {
                        width: (used_verts as usize).div_ceil(64).max(1),
                        height: 1,
                        depth: 1,
                    },
                    MTLSize {
                        width: 64,
                        height: 1,
                        depth: 1,
                    },
                );
            }
            self.compute_dispatch_barrier();

            let atd = MTL4ArgumentTableDescriptor::new();
            atd.setInitializeBindings(true);
            atd.setMaxBufferBindCount(31);
            atd.setMaxTextureBindCount(vk_shader::MAX_TEXTURES as usize);
            atd.setMaxSamplerStateBindCount(vk_shader::MAX_SAMPLERS as usize);
            let ctrl_table = self
                .dev
                .dev
                .newArgumentTableWithDescriptor_error(&atd)
                .map_err(|e| format!("tess+geom control argument table: {e}"))?;
            unsafe {
                ctrl_table.setAddress_atIndex(state_addr, vk_tess::STATE);
                ctrl_table.setAddress_atIndex(verts_addr, vk_tess::VERTICES);
                ctrl_table.setAddress_atIndex(patches_addr, vk_tess::PATCHES);
                ctrl_table.setAddress_atIndex(factors_addr, vk_tess::FACTORS);
            }
            self.bind_tess_stage_resources(&ctrl_table, &ctrl_layout.resources, "TCS")?;
            {
                let ActiveEncoder::Compute(ref e) = self.enc else {
                    unreachable!();
                };
                e.setComputePipelineState(&tg.ctrl_pso);
                e.setArgumentTable(Some(&ctrl_table));
                e.dispatchThreadgroups_threadsPerThreadgroup(
                    MTLSize {
                        width: draw.patch_count as usize,
                        height: 1,
                        depth: 1,
                    },
                    MTLSize {
                        width: draw.threads_per_patch.max(1) as usize,
                        height: 1,
                        depth: 1,
                    },
                );
            }
            self.scratch.keep.tables.push(ctrl_table);
            self.compute_dispatch_barrier();

            let spacing_code = draw.spacing.code();
            let count_params = TessCountParams {
                factors_addr,
                counts_addr,
                offsets_addr,
                totals_addr,
                patch_count: draw.patch_count,
                is_quad: u32::from(is_quad),
                spacing: spacing_code,
                _pad: 0,
            };
            self.dispatch_util_1d(
                "vk_tess_count",
                struct_bytes(&count_params),
                draw.patch_count,
            )?;
            self.compute_dispatch_barrier();
            self.encode_prefix_scan(
                counts_addr,
                offsets_addr,
                draw.patch_count,
                0,
                1,
                1,
                totals_addr,
            )?;

            let max_tris_per_patch: u32 = match (is_quad, spacing_code == 2) {
                (true, false) => 8192,
                (true, true) => 7938,
                (false, false) => 6144,
                (false, true) => 5953,
            };
            let inline_plan = draw.patch_count.checked_mul(max_tris_per_patch).and_then(|mt| {
                if mt == 0 || draw.patch_count > 65_536 {
                    return None;
                }
                let tv = mt.checked_mul(3)?;
                let cb = (tv as usize).checked_mul(16)?;
                let p = tg.geom_iface.plan(mt).ok()?;
                if p.threads > 65_536 {
                    return None;
                }
                let total_b = cb
                    .checked_add(p.bytes[0] as usize)?
                    .checked_add(p.bytes[1] as usize)?
                    .checked_add((p.bytes[2] as usize).checked_mul(2)?)?
                    .checked_add(p.bytes[3] as usize)?
                    .checked_add((p.threads as usize).checked_mul(4)?)?;
                (total_b <= self.dev.profile.tess_inline_scratch_budget).then_some((tv, cb, p))
            });
            let (is_inline, total_verts, coords_bytes, plan) = if let Some((tv, cb, p)) =
                inline_plan
            {
                self.scratch.keep.pipelines.push(Arc::clone(&pipe_arc));
                (true, tv, cb, p)
            } else {
                self.scratch.keep.pipelines.push(Arc::clone(&pipe_arc));
                self.end_encoder();
                self.flush_pending_queries()?;
                self.end_encoder();
                let rset = self.scratch.take_for_flush();
                self.bridge
                    .flush_and_wait(self.cb, rset, self.scratch.keep)?;
                self.pending_queue_barrier = true;
                self.paused_render = true;
                self.retain_active_pstats();

                let (total_tris, overflow) = unsafe {
                    let p =
                        (totals_buf.contents().as_ptr() as *const u8).add(totals_off) as *const u32;
                    (rd(p), rd(p.add(1)))
                };
                if overflow != 0 {
                    return Err("tess+geom tessellated triangle count overflow".into());
                }
                if total_tris == 0 {
                    let mut d = [0u64; 11];
                    d[0] = u64::from(used_verts);
                    d[1] = u64::from(draw.patch_count);
                    d[2] = u64::from(used_verts);
                    d[8] = u64::from(draw.patch_count);
                    self.record_pstat_const(d);
                    continue;
                }
                let tv = total_tris
                    .checked_mul(3)
                    .ok_or("tess+geom tessellated vertex count overflow")?;
                let cb = (tv as usize)
                    .checked_mul(16)
                    .ok_or("tess+geom tess coord buffer overflow")?;
                let p = tg.geom_iface.plan(total_tris).map_err(|e| e.to_string())?;

                // Re-attach stage-1 scratch buffers to the fresh command buffer's residency set.
                {
                    let fresh_rset = self.scratch.ensure_residency()?;
                    for b in [&state_buf, &patches_buf, &factors_buf, &counts_buf, &offsets_buf] {
                        fresh_rset.addAllocation(ProtocolObject::from_ref(&**b));
                    }
                }
                for b in [&state_buf, &patches_buf, &factors_buf, &counts_buf, &offsets_buf] {
                    self.scratch.keep.scratch.push(b.clone());
                }
                self.scratch.keep.pipelines.push(Arc::clone(&pipe_arc));
                (false, tv, cb, p)
            };

            let coords_addr = self.scratch.alloc_zeroed(coords_bytes)?;
            let geom_in_addr = self.scratch.alloc_zeroed(plan.bytes[0] as usize)?;
            let geom_vert_addr = self.scratch.alloc_zeroed(plan.bytes[1] as usize)?;
            let geom_idx_addr = self.scratch.alloc_zeroed(plan.bytes[2] as usize)?;
            let geom_draw_addr = self.scratch.alloc_zeroed(plan.bytes[3] as usize)?;
            let field_map_addr = self.scratch.alloc_addr(field_map_bytes)?;
            let eval_params = TessEvalParams {
                coords_addr,
                field_map_addr,
                out_words_addr: geom_in_addr,
                vertex_count: if is_inline { 0 } else { total_verts },
                dst_stride: tg.geom_iface.input.words,
                field_count: tg.field_map.len() as u32,
                _pad: 0,
            };
            let eval_params_addr = self.scratch.alloc_addr(struct_bytes(&eval_params))?;
            let user_addrs = self.resolve_geom_bindings(&tg.geom_iface.bindings)?;

            let eval_table = self
                .dev
                .dev
                .newArgumentTableWithDescriptor_error(&atd)
                .map_err(|e| format!("tess+geom eval argument table: {e}"))?;
            unsafe {
                eval_table.setAddress_atIndex(state_addr, vk_tess::STATE);
                eval_table.setAddress_atIndex(eval_params_addr, TESS_EVAL_PARAMS_SLOT);
                eval_table.setAddress_atIndex(patches_addr, vk_tess::PATCHES);
            }
            self.bind_tess_stage_resources(&eval_table, &eval_layout.resources, "TES")?;

            let frag_slot = self.active_frag_stats_slot();
            let use_frag_stats = frag_slot.is_some()
                && tg.render_pso.is_some()
                && !discard
                && !tg.raster.rasterizer_discard;
            let g_max_bufs = if use_frag_stats {
                (4 + tg.geom_iface.bindings.len()).max(STATS_BUFFER as usize + 1)
            } else {
                (4 + tg.geom_iface.bindings.len()).max(4)
            };
            let g_atd = MTL4ArgumentTableDescriptor::new();
            g_atd.setInitializeBindings(true);
            g_atd.setMaxBufferBindCount(g_max_bufs);
            let geom_table = self
                .dev
                .dev
                .newArgumentTableWithDescriptor_error(&g_atd)
                .map_err(|e| format!("tess+geom geometry argument table: {e}"))?;
            unsafe {
                geom_table.setAddress_atIndex(geom_in_addr, 0);
                geom_table.setAddress_atIndex(geom_vert_addr, 1);
                geom_table.setAddress_atIndex(geom_idx_addr, 2);
                geom_table.setAddress_atIndex(geom_draw_addr, 3);
                for &(slot, addr) in &user_addrs {
                    geom_table.setAddress_atIndex(addr, slot);
                }
                if use_frag_stats {
                    if let Some((_, _, _, faddr)) = &frag_slot {
                        geom_table.setAddress_atIndex(*faddr, STATS_BUFFER as usize);
                    }
                }
            }

            let pstats = self.active_pstats_addr();
            let expand_tg = self
                .dev
                .profile
                .geom_expand_tg_for(plan.threads, tg.expand_pso.maxTotalThreadsPerThreadgroup());
            let invocations = tg.geom_iface.modes.invocations;
            let out_arity = tg.geom_iface.modes.output.arity();
            let ind_addrs = if is_inline {
                let eval_ind_addr = self.scratch.alloc_zeroed(12)?;
                let expand_ind_addr = self.scratch.alloc_zeroed(24)?;
                let prep = TessPrepareIndirectParams {
                    totals_addr,
                    eval_params_addr,
                    eval_ind_addr,
                    expand_ind_addr,
                    clip_ind_addr: 0,
                    pstats_dst: pstats.map_or(0, |(_, d)| d),
                    invocations,
                    geom_tg: expand_tg as u32,
                    util_tg: 1,
                    write_pstats: u32::from(pstats.is_some()),
                };
                self.dispatch_util_1d("vk_tess_prepare_indirect", struct_bytes(&prep), 1)?;
                Some((eval_ind_addr, expand_ind_addr))
            } else {
                None
            };

            let emit_params = TessEmitParams {
                factors_addr,
                counts_addr,
                offsets_addr,
                out_coords_addr: coords_addr,
                patch_count: draw.patch_count,
                is_quad: u32::from(is_quad),
                is_cw: u32::from(is_cw),
                spacing: spacing_code,
            };
            self.dispatch_util_1d(
                "vk_tess_emit",
                struct_bytes(&emit_params),
                draw.patch_count,
            )?;
            self.compute_dispatch_barrier();
            {
                let ActiveEncoder::Compute(ref e) = self.enc else {
                    unreachable!();
                };
                e.setComputePipelineState(&tg.eval_cs_pso);
                e.setArgumentTable(Some(&eval_table));
                if let Some((eval_ind_addr, _)) = ind_addrs {
                    unsafe {
                        e.dispatchThreadgroupsWithIndirectBuffer_threadsPerThreadgroup(
                            eval_ind_addr,
                            MTLSize {
                                width: 64,
                                height: 1,
                                depth: 1,
                            },
                        );
                    }
                } else {
                    e.dispatchThreadgroups_threadsPerThreadgroup(
                        MTLSize {
                            width: (total_verts as usize).div_ceil(64).max(1),
                            height: 1,
                            depth: 1,
                        },
                        MTLSize {
                            width: 64,
                            height: 1,
                            depth: 1,
                        },
                    );
                }
            }
            self.compute_dispatch_barrier();
            {
                let ActiveEncoder::Compute(ref e) = self.enc else {
                    unreachable!();
                };
                e.setComputePipelineState(&tg.expand_pso);
                e.setArgumentTable(Some(&geom_table));
                if let Some((_, expand_ind_addr)) = ind_addrs {
                    e.dispatchThreadsWithIndirectBuffer(expand_ind_addr);
                } else {
                    e.dispatchThreads_threadsPerThreadgroup(
                        MTLSize {
                            width: plan.threads as usize,
                            height: 1,
                            depth: 1,
                        },
                        MTLSize {
                            width: expand_tg,
                            height: 1,
                            depth: 1,
                        },
                    );
                }
            }
            let want_clip = pstats.is_some_and(|(m, _)| {
                m & VK_QUERY_PIPELINE_STATISTIC_CLIPPING_PRIMITIVES_BIT != 0
            }) && !discard
                && tg.render_pso.is_some();
            let do_compact = tg.render_pso.is_some() && !discard && (is_inline || plan.threads > 1);
            let compacted = if do_compact {
                let clip_tg = if want_clip {
                    Some(self.util_indirect_tg("vk_pstats_clip_geom")?)
                } else {
                    None
                };
                self.compute_dispatch_barrier();
                let (cd, ci, cind) = self.compact_geometry_draws(
                    geom_draw_addr,
                    geom_idx_addr,
                    plan.bytes[2] as usize,
                    plan.threads,
                    if is_inline { totals_addr } else { 0 },
                    invocations,
                    out_arity,
                    clip_tg,
                )?;
                Some((cd, ci, clip_tg.map(|tg_w| (cind, tg_w))))
            } else {
                None
            };
            self.end_encoder();
            if let Some((mask, dst)) = pstats {
                let mut d = [0u64; 11];
                d[0] = u64::from(used_verts);
                d[1] = u64::from(draw.patch_count);
                d[2] = u64::from(used_verts);
                d[8] = u64::from(draw.patch_count);
                if !is_inline {
                    d[3] = u64::from(plan.threads);
                    d[9] = u64::from(total_verts);
                }
                self.record_pstat_const(d);
                if mask
                    & (VK_QUERY_PIPELINE_STATISTIC_GEOMETRY_SHADER_PRIMITIVES_BIT
                        | VK_QUERY_PIPELINE_STATISTIC_CLIPPING_INVOCATIONS_BIT)
                    != 0
                {
                    let (src_draw, compact) = match compacted {
                        Some((cd, _, _)) => (cd, true),
                        None => (geom_draw_addr, false),
                    };
                    self.pending_pstat_ops.push(PstatOp::GeomPrims {
                        dst,
                        draw_addr: src_draw,
                        threads: plan.threads,
                        out_arity,
                        clip: !discard && tg.render_pso.is_some(),
                        compact,
                    });
                }
                if want_clip {
                    if let Some(pos_word_off) = programs::geom_position_word_offset(&tg.geom_iface)
                    {
                        let (src_draw, src_idx, compact_indirect) = match compacted {
                            Some((cd, ci, cind)) => (cd, ci, cind),
                            None => (geom_draw_addr, geom_idx_addr, None),
                        };
                        self.pending_pstat_ops.push(PstatOp::ClipGeom {
                            dst,
                            vert_addr: geom_vert_addr,
                            idx_addr: src_idx,
                            draw_addr: src_draw,
                            threads: plan.threads,
                            pos_word_off,
                            vert_stride: tg.geom_iface.vertex.words,
                            out_arity,
                            depth_clamp: self.current_depth_clamp(&tg.raster),
                            compact_indirect,
                        });
                    }
                }
            }
            self.resume_render_encoder()?;
            if let Some(ref rpso) = tg.render_pso {
                let rpso_ref = if use_frag_stats {
                    tg.stats_render_pso(self.dev)?
                } else {
                    rpso
                };
                if self.apply_raster_state(rpso_ref, &tg.raster)? {
                    if let Some((compact_draw_addr, compact_idx_addr, _)) = compacted {
                        let render_table = self
                            .dev
                            .dev
                            .newArgumentTableWithDescriptor_error(&g_atd)
                            .map_err(|e| format!("tess+geom render argument table: {e}"))?;
                        unsafe {
                            render_table.setAddress_atIndex(geom_vert_addr, 1);
                            render_table.setAddress_atIndex(compact_idx_addr, 2);
                            for &(slot, addr) in &user_addrs {
                                render_table.setAddress_atIndex(addr, slot);
                            }
                            if use_frag_stats {
                                if let Some((_, _, _, faddr)) = &frag_slot {
                                    render_table.setAddress_atIndex(*faddr, STATS_BUFFER as usize);
                                }
                            }
                        }
                        let ActiveEncoder::Render(ref e, _, _) = self.enc else {
                            unreachable!();
                        };
                        e.setArgumentTable_atStages(
                            &render_table,
                            MTLRenderStages::Vertex | MTLRenderStages::Fragment,
                        );
                        e.drawPrimitives_indirectBuffer(out_prim, compact_draw_addr);
                        self.scratch.keep.tables.push(render_table);
                    } else {
                        let ActiveEncoder::Render(ref e, _, _) = self.enc else {
                            unreachable!();
                        };
                        e.setArgumentTable_atStages(
                            &geom_table,
                            MTLRenderStages::Vertex | MTLRenderStages::Fragment,
                        );
                        for t in 0..plan.threads {
                            e.drawPrimitives_indirectBuffer(
                                out_prim,
                                geom_draw_addr.wrapping_add(24 * u64::from(t)),
                            );
                        }
                    }
                }
            }
            self.scratch.keep.tables.push(eval_table);
            self.scratch.keep.tables.push(geom_table);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn exec_trace_rays(
        &mut self,
        rgen: VkStridedDeviceAddressRegionKHR,
        miss: VkStridedDeviceAddressRegionKHR,
        hit: VkStridedDeviceAddressRegionKHR,
        call: VkStridedDeviceAddressRegionKHR,
        dims: (u32, u32, u32),
        indirect_addr: Option<u64>,
        buffers: &[Arc<VkBufferObj>],
    ) -> Result<(), String> {
        if indirect_addr.is_none() && (dims.0 == 0 || dims.1 == 0 || dims.2 == 0) {
            return Ok(());
        }
        let Some(pipe_arc) = self.ray_tracing_pipe.clone() else {
            return Err("vkCmdTraceRays without bound ray tracing pipeline".into());
        };
        let VkPipelineObj::RayTracing(ref rt) = *pipe_arc else {
            return Err("bound pipeline is not a ray tracing pipeline".into());
        };
        let rt: &RayTracingPipelineData = rt;
        if rt.passes.is_empty() {
            return Ok(());
        }
        self.ensure_ycbcr_for_desc(VK_PIPELINE_BIND_POINT_RAY_TRACING_KHR)?;

        let mut selected: Option<usize> = if rt.passes.len() == 1 {
            Some(0)
        } else if rgen.device_address != 0 {
            let mut found = None;
            for b in buffers {
                if let Some(bound) = b.binding() {
                    let base = bound.mtl.gpuAddress().wrapping_add(bound.offset);
                    if rgen.device_address >= base
                        && rgen.device_address.saturating_add(8) <= base.saturating_add(b.size)
                        && bound.mtl.storageMode() == MTLStorageMode::Shared
                    {
                        let rel = (rgen.device_address - base) as usize;
                        let ptr = unsafe {
                            (bound.mtl.contents().as_ptr() as *const u8)
                                .add(bound.offset as usize + rel)
                        };
                        let magic = unsafe { rd(ptr as *const u32) };
                        let grp = unsafe { rd(ptr.add(4) as *const u32) };
                        if magic == RAY_HANDLE_MAGIC {
                            found = rt.passes.iter().position(|p| p.raygen_group == grp);
                        }
                        break;
                    }
                }
            }
            found
        } else {
            None
        };
        let multi_gpu = rt.passes.len() > 1 && selected.is_none();
        if !multi_gpu && selected.is_none() {
            selected = Some(0);
        }

        let regions = [rgen, miss, hit, call];
        let pass_indices: Vec<usize> = if let Some(idx) = selected {
            vec![idx]
        } else {
            (0..rt.passes.len()).collect()
        };

        for p_idx in pass_indices {
            let pass = &rt.passes[p_idx];
            let plan = &pass.iface;
            let status_addr = self.scratch.alloc_zeroed(8)?;
            let (phys_addr, phys_len) = if plan.physical_reads {
                let mut spans: Vec<u64> = Vec::with_capacity(buffers.len() * 2);
                for b in buffers {
                    if let Some(addr) = b.gpu_address() {
                        if addr != 0 && b.size > 0 {
                            spans.push(addr);
                            spans.push(b.size);
                            self.scratch.keep.buffers.push(Arc::clone(b));
                        }
                    }
                }
                if spans.is_empty() {
                    (0u64, 0u64)
                } else {
                    let bytes: Vec<u8> = spans.iter().flat_map(|w| w.to_le_bytes()).collect();
                    (self.scratch.alloc_addr(&bytes)?, (spans.len() / 2) as u64)
                }
            } else {
                (0u64, 0u64)
            };

            let (rec_addr, rec_len) = if plan.record_min_bytes.iter().any(|&n| n != 0) {
                let mut spans: Vec<u64> = Vec::with_capacity(pass.record_slots.len() * 2);
                for (&(kind, slot), &min_b) in
                    pass.record_slots.iter().zip(&plan.record_min_bytes)
                {
                    let reg = regions[kind as usize];
                    let stride = if reg.stride == 0 { reg.size } else { reg.stride };
                    let off = u64::from(slot).saturating_mul(stride);
                    let avail = if reg.device_address != 0
                        && stride > RAY_GROUP_HANDLE_SIZE as u64
                        && off.saturating_add(stride) <= reg.size
                    {
                        stride - RAY_GROUP_HANDLE_SIZE as u64
                    } else {
                        0
                    };
                    if avail >= u64::from(min_b) && avail > 0 {
                        spans.push(
                            reg.device_address
                                .wrapping_add(off)
                                .wrapping_add(RAY_GROUP_HANDLE_SIZE as u64),
                        );
                        spans.push(avail);
                    } else if min_b == 0 {
                        spans.push(0);
                        spans.push(0);
                    } else {
                        return Err(format!(
                            "ray tracing SBT region {kind} slot {slot} missing {min_b}-byte record data"
                        ));
                    }
                }
                let bytes: Vec<u8> = spans.iter().flat_map(|w| w.to_le_bytes()).collect();
                (
                    self.scratch.alloc_addr(&bytes)?,
                    pass.record_slots.len() as u64,
                )
            } else {
                (0u64, 0u64)
            };

            let mut words: Vec<u64> = Vec::with_capacity(plan.argument_words as usize);
            words.extend_from_slice(&[
                status_addr,
                phys_addr,
                phys_len,
                rec_addr,
                rec_len,
                0,
                0,
                u64::from(dims.0) | (u64::from(dims.1) << 32),
                u64::from(dims.2),
            ]);
            for b in &plan.bindings {
                match b.kind {
                    vk_ray::Kind::Push => {
                        let n = (b.min_bytes as usize).clamp(4, self.push_constants.len());
                        let slice = self.push_constants[..n].to_vec();
                        let addr = self.scratch.alloc_addr(&slice)?;
                        words.push(addr);
                        words.push(n as u64);
                    }
                    vk_ray::Kind::Uniform | vk_ray::Kind::Storage => {
                        let set = b.set.ok_or("ray buffer binding missing set")?;
                        let binding = b.binding.ok_or("ray buffer binding missing binding")?;
                        let val = self
                            .ray_tracing_desc
                            .sets
                            .get(&set)
                            .and_then(|s| s.entries.get(&(binding, 0)))
                            .cloned();
                        let dyn_off = self
                            .ray_tracing_desc
                            .dynamic_offsets
                            .get(&(set, binding))
                            .copied()
                            .unwrap_or(0);
                        let Some(DescriptorValue::Buffer {
                            buffer,
                            offset,
                            range,
                        }) = val
                        else {
                            return Err(format!(
                                "ray pipeline missing buffer set={set} binding={binding}"
                            ));
                        };
                        let total_off = offset.saturating_add(dyn_off);
                        let visible = if range == VK_WHOLE_SIZE {
                            buffer.size.saturating_sub(total_off)
                        } else {
                            range.min(buffer.size.saturating_sub(total_off))
                        };
                        if visible < u64::from(b.min_bytes) {
                            return Err(format!(
                                "ray buffer set={set} binding={binding} shorter than {} bytes",
                                b.min_bytes
                            ));
                        }
                        let addr = buffer
                            .gpu_address()
                            .ok_or("unbound ray buffer")?
                            .wrapping_add(total_off);
                        words.push(addr);
                        words.push(visible);
                        self.scratch.keep.buffers.push(buffer);
                    }
                    vk_ray::Kind::Scene => {
                        let set = b.set.ok_or("ray scene binding missing set")?;
                        let binding = b.binding.ok_or("ray scene binding missing binding")?;
                        let val = self
                            .ray_tracing_desc
                            .sets
                            .get(&set)
                            .and_then(|s| s.entries.get(&(binding, 0)))
                            .cloned();
                        let Some(DescriptorValue::AccelerationStructure(as_obj)) = val else {
                            return Err(format!(
                                "ray pipeline missing TLAS set={set} binding={binding}"
                            ));
                        };
                        let hdr_addr = as_obj
                            .header_gpu_address()
                            .ok_or("unbound or BLAS acceleration structure bound as TLAS")?;
                        let inst_cnt = as_obj
                            .instance_count
                            .load(std::sync::atomic::Ordering::Acquire)
                            as u64;
                        let scene_words: [u64; 9] = [
                            as_obj.resource_id,
                            hdr_addr.wrapping_add(64),
                            0,
                            0,
                            0,
                            0,
                            0,
                            0,
                            inst_cnt,
                        ];
                        let scene_addr = self.scratch.alloc_addr(struct_bytes(&scene_words))?;
                        words.push(scene_addr);
                        self.scratch.keep.accel_structs.push(as_obj);
                    }
                    vk_ray::Kind::Texture | vk_ray::Kind::StorageImage => {
                        let set = b.set.ok_or("ray image binding missing set")?;
                        let binding = b.binding.ok_or("ray image binding missing binding")?;
                        for elem in 0..b.count {
                            let val = self
                                .ray_tracing_desc
                                .sets
                                .get(&set)
                                .and_then(|s| s.entries.get(&(binding, elem)))
                                .cloned();
                            let Some(DescriptorValue::Image { view: Some(v), .. }) = val else {
                                return Err(format!(
                                    "ray pipeline missing image set={set} binding={binding}[{elem}]"
                                ));
                            };
                            let id = unsafe {
                                std::mem::transmute::<MTLResourceID, u64>(
                                    v.texture.gpuResourceID(),
                                )
                            };
                            words.push(id);
                            self.scratch.keep.views.push(v);
                        }
                    }
                    vk_ray::Kind::Sampler => {
                        let set = b.set.ok_or("ray sampler binding missing set")?;
                        let binding = b.binding.ok_or("ray sampler binding missing binding")?;
                        for elem in 0..b.count {
                            let val = self
                                .ray_tracing_desc
                                .sets
                                .get(&set)
                                .and_then(|s| s.entries.get(&(binding, elem)))
                                .cloned();
                            let Some(DescriptorValue::Image {
                                sampler: Some(s), ..
                            }) = val
                            else {
                                return Err(format!(
                                    "ray pipeline missing sampler set={set} binding={binding}[{elem}]"
                                ));
                            };
                            let id = unsafe {
                                std::mem::transmute::<MTLResourceID, u64>(s.mtl.gpuResourceID())
                            };
                            words.push(id);
                            self.scratch.keep.samplers.push(s);
                        }
                    }
                }
            }
            let args_bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
            let args_addr = self.scratch.alloc_addr(&args_bytes)?;

            let atd = MTL4ArgumentTableDescriptor::new();
            atd.setInitializeBindings(true);
            atd.setMaxBufferBindCount(1);
            let table = self
                .dev
                .dev
                .newArgumentTableWithDescriptor_error(&atd)
                .map_err(|e| format!("ray argument table: {e}"))?;
            unsafe { table.setAddress_atIndex(args_addr, 0) };

            if indirect_addr.is_some() || multi_gpu {
                let out_grid_addr = self.scratch.alloc_zeroed(24)?;
                let prof = self.dev.profile;
                let max_tg = pass
                    .pso
                    .maxTotalThreadsPerThreadgroup()
                    .clamp(1, u32::MAX as usize) as u32;
                let params = PatchRayIndirectParams {
                    indirect_addr: indirect_addr.unwrap_or(0),
                    args_addr,
                    out_grid_addr,
                    rgen_addr: if multi_gpu { rgen.device_address } else { 0 },
                    want_group: pass.raygen_group,
                    inline_x: dims.0,
                    inline_y: dims.1,
                    inline_z: dims.2,
                    tile_x: prof.ray_tile_2d[0],
                    tile_y: prof.ray_tile_2d[1],
                    max_tg,
                    _pad: 0,
                };
                self.dispatch_util_1d("vk_patch_ray_indirect", struct_bytes(&params), 1)?;
                let ActiveEncoder::Compute(ref e) = self.enc else {
                    unreachable!();
                };
                e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                    MTLStages::Dispatch,
                    MTLStages::Dispatch,
                    MTL4VisibilityOptions::Device,
                );
                e.setComputePipelineState(&pass.pso);
                e.setArgumentTable(Some(&table));
                e.dispatchThreadsWithIndirectBuffer(out_grid_addr);
            } else {
                let (tx, ty, tz) = self
                    .dev
                    .profile
                    .ray_tile_for(dims, pass.pso.maxTotalThreadsPerThreadgroup());
                self.ensure_compute()?;
                let ActiveEncoder::Compute(ref e) = self.enc else {
                    unreachable!();
                };
                e.setComputePipelineState(&pass.pso);
                e.setArgumentTable(Some(&table));
                e.dispatchThreads_threadsPerThreadgroup(
                    MTLSize {
                        width: dims.0 as usize,
                        height: dims.1 as usize,
                        depth: dims.2 as usize,
                    },
                    MTLSize {
                        width: tx as usize,
                        height: ty as usize,
                        depth: tz as usize,
                    },
                );
            }
            self.scratch.keep.tables.push(table);
        }
        for b in buffers {
            let Some(base) = b.gpu_address() else { continue };
            let end = base.saturating_add(b.size);
            let touches = regions
                .iter()
                .any(|rg| rg.device_address != 0 && rg.device_address >= base && rg.device_address < end)
                || indirect_addr.is_some_and(|a| a != 0 && a >= base && a < end);
            if touches {
                self.scratch.keep.buffers.push(Arc::clone(b));
            }
        }
        self.scratch.keep.pipelines.push(pipe_arc);
        Ok(())
    }

    fn prepare_dispatch(&mut self) -> Result<(Arc<VkPipelineObj>, MTLSize), String> {
        let Some(pipe_arc) = self.compute_pipe.clone() else {
            return Err("dispatch without bound compute pipeline".into());
        };
        let VkPipelineObj::Compute(ref c) = *pipe_arc else {
            return Err("bound pipeline is not compute".into());
        };
        let c: &ComputePipelineData = c;
        self.ensure_ycbcr_for_desc(VK_PIPELINE_BIND_POINT_COMPUTE)?;
        self.ensure_compute()?;
        let table = self.build_argument_table(&c.meta, true, &[])?;
        let ActiveEncoder::Compute(ref e) = self.enc else {
            unreachable!();
        };
        e.setComputePipelineState(&c.pso);
        e.setArgumentTable(Some(&table));
        for &(idx, len) in &c.meta.threadgroup {
            unsafe {
                e.setThreadgroupMemoryLength_atIndex(len as usize, idx as usize);
            }
        }
        let [tx, ty, tz] = c.meta.workgroup_size;
        self.scratch.keep.pipelines.push(Arc::clone(&pipe_arc));
        Ok((
            pipe_arc,
            MTLSize {
                width: tx as usize,
                height: ty as usize,
                depth: tz as usize,
            },
        ))
    }

    fn exec_list(&mut self, cmds: &[Cmd]) -> Result<(), String> {
        for (cmd_idx, cmd) in cmds.iter().enumerate() {
            match cmd {
                Cmd::BindPipeline {
                    bind_point,
                    pipeline,
                } => match *bind_point {
                    VK_PIPELINE_BIND_POINT_COMPUTE => self.compute_pipe = Some(Arc::clone(pipeline)),
                    VK_PIPELINE_BIND_POINT_RAY_TRACING_KHR => {
                        self.ray_tracing_pipe = Some(Arc::clone(pipeline));
                    }
                    _ => self.graphics_pipe = Some(Arc::clone(pipeline)),
                },
                Cmd::BindDescriptorSets {
                    bind_point,
                    first_set,
                    sets,
                    dynamic_offsets,
                } => {
                    let target = match *bind_point {
                        VK_PIPELINE_BIND_POINT_COMPUTE => &mut self.compute_desc,
                        VK_PIPELINE_BIND_POINT_RAY_TRACING_KHR => &mut self.ray_tracing_desc,
                        _ => &mut self.graphics_desc,
                    };
                    for (i, set) in sets.iter().enumerate() {
                        let set_idx = *first_set + i as u32;
                        let snap = set.entries.lock().unwrap().clone();
                        target.sets.insert(
                            set_idx,
                            BoundDescriptorSet {
                                set: Arc::clone(set),
                                entries: snap,
                            },
                        );
                        target.dynamic_offsets.retain(|&(s, _), _| s != set_idx);
                    }
                    for (&k, &v) in dynamic_offsets {
                        target.dynamic_offsets.insert(k, v);
                    }
                }
                Cmd::PushConstants { offset, data } => {
                    let off = *offset as usize;
                    if off < self.push_constants.len() {
                        let n = data.len().min(self.push_constants.len() - off);
                        self.push_constants[off..off + n].copy_from_slice(&data[..n]);
                    }
                }
                Cmd::BindVertexBuffers { first, buffers } => {
                    for (i, b) in buffers.iter().enumerate() {
                        let slot = *first + i as u32;
                        if let Some((buf, off)) = b {
                            self.vertex_buffers.insert(slot, (Arc::clone(buf), *off));
                        } else {
                            self.vertex_buffers.remove(&slot);
                        }
                    }
                }
                Cmd::BindIndexBuffer {
                    buffer,
                    offset,
                    index_type,
                } => {
                    self.index_buffer = Some((Arc::clone(buffer), *offset, *index_type));
                }
                Cmd::SetViewport { first, viewports } => {
                    let end = *first as usize + viewports.len();
                    if self.dyn_state.viewports.len() < end {
                        self.dyn_state.viewports.resize(end, VkViewport::default());
                    }
                    for (i, &v) in viewports.iter().enumerate() {
                        self.dyn_state.viewports[*first as usize + i] = v;
                    }
                }
                Cmd::SetScissor { first, scissors } => {
                    let end = *first as usize + scissors.len();
                    if self.dyn_state.scissors.len() < end {
                        self.dyn_state.scissors.resize(end, VkRect2D::default());
                    }
                    for (i, &s) in scissors.iter().enumerate() {
                        self.dyn_state.scissors[*first as usize + i] = s;
                    }
                }
                Cmd::SetCullMode(m) => self.dyn_state.cull_mode = Some(*m),
                Cmd::SetFrontFace(f) => self.dyn_state.front_face = Some(*f),
                Cmd::SetPrimitiveTopology(t) => self.dyn_state.topology = Some(*t),
                Cmd::SetDepthBias {
                    constant,
                    clamp,
                    slope,
                } => self.dyn_state.depth_bias = Some((*constant, *clamp, *slope)),
                Cmd::SetDepthBiasEnable(b) => self.dyn_state.depth_bias_enable = Some(*b),
                Cmd::SetDepthTestEnable(b) => self.dyn_state.depth_test = Some(*b),
                Cmd::SetDepthWriteEnable(b) => self.dyn_state.depth_write = Some(*b),
                Cmd::SetDepthCompareOp(o) => self.dyn_state.depth_compare = Some(*o),
                Cmd::SetStencilTestEnable(b) => self.dyn_state.stencil_test = Some(*b),
                Cmd::SetStencilReference {
                    face_mask,
                    reference,
                } => {
                    if face_mask & 1 != 0 {
                        self.dyn_state.stencil_ref_front = Some(*reference);
                    }
                    if face_mask & 2 != 0 {
                        self.dyn_state.stencil_ref_back = Some(*reference);
                    }
                }
                Cmd::SetBlendConstants(c) => self.dyn_state.blend_constants = Some(*c),
                Cmd::SetRasterizerDiscard(b) => self.dyn_state.rasterizer_discard = Some(*b),
                Cmd::SetPatchControlPoints(n) => self.dyn_state.patch_control_points = Some(*n),
                Cmd::SetPolygonMode(m) => self.dyn_state.polygon_mode = Some(*m),
                Cmd::SetDepthClampEnable(b) => self.dyn_state.depth_clamp = Some(*b),
                Cmd::SetDepthClipEnable(b) => self.dyn_state.depth_clip = Some(*b),
                Cmd::SetDepthBounds { min, max } => self.dyn_state.depth_bounds = Some((*min, *max)),
                Cmd::SetDepthBoundsTestEnable(b) => self.dyn_state.depth_bounds_test = Some(*b),
                Cmd::SetStencilOp {
                    face_mask,
                    fail_op,
                    pass_op,
                    depth_fail_op,
                    compare_op,
                } => {
                    if face_mask & 1 != 0 {
                        self.dyn_state.stencil_op_front =
                            Some((*fail_op, *pass_op, *depth_fail_op, *compare_op));
                    }
                    if face_mask & 2 != 0 {
                        self.dyn_state.stencil_op_back =
                            Some((*fail_op, *pass_op, *depth_fail_op, *compare_op));
                    }
                }
                Cmd::BeginRenderPass {
                    render_pass,
                    framebuffer,
                    render_area,
                    clears,
                } => {
                    let occ = find_first_occlusion_query(&cmds[cmd_idx + 1..], true);
                    let force_store = pass_may_pause(&cmds[cmd_idx + 1..], true)
                        || self.desc_has_ycbcr(false)
                        || self.active_pstats_addr().is_some_and(|(m, _)| {
                            m & VK_QUERY_PIPELINE_STATISTIC_CLIPPING_PRIMITIVES_BIT != 0
                        })
                        || matches!(
                            self.graphics_pipe.as_deref(),
                            Some(
                                VkPipelineObj::Geometry(_)
                                    | VkPipelineObj::Tessellation(_)
                                    | VkPipelineObj::TessGeom(_),
                            )
                        );
                    self.paused_render = false;
                    self.open_render_subpass(
                        render_pass,
                        framebuffer,
                        0,
                        clears,
                        occ.clone(),
                        false,
                        force_store,
                    )?;
                    self.saved_render = Some(SavedRenderTarget::Subpass {
                        render_pass: Arc::clone(render_pass),
                        framebuffer: Arc::clone(framebuffer),
                        subpass: 0,
                        force_store,
                        occ,
                    });
                    self.active_rp = Some(ActiveRenderPass {
                        render_pass: Arc::clone(render_pass),
                        framebuffer: Arc::clone(framebuffer),
                        subpass: 0,
                        render_area: *render_area,
                        clears: clears.clone(),
                    });
                }
                Cmd::NextSubpass => {
                    if let Some(mut arp) = self.active_rp.take() {
                        arp.subpass += 1;
                        let _ = arp.render_area;
                        let occ = find_first_occlusion_query(&cmds[cmd_idx + 1..], true);
                        let force_store = pass_may_pause(&cmds[cmd_idx + 1..], true)
                            || self.desc_has_ycbcr(false)
                            || self.active_pstats_addr().is_some_and(|(m, _)| {
                                m & VK_QUERY_PIPELINE_STATISTIC_CLIPPING_PRIMITIVES_BIT != 0
                            })
                            || matches!(
                                self.graphics_pipe.as_deref(),
                                Some(
                                VkPipelineObj::Geometry(_)
                                    | VkPipelineObj::Tessellation(_)
                                    | VkPipelineObj::TessGeom(_),
                            )
                            );
                        self.paused_render = false;
                        self.open_render_subpass(
                            &arp.render_pass,
                            &arp.framebuffer,
                            arp.subpass,
                            &arp.clears,
                            occ.clone(),
                            false,
                            force_store,
                        )?;
                        self.saved_render = Some(SavedRenderTarget::Subpass {
                            render_pass: Arc::clone(&arp.render_pass),
                            framebuffer: Arc::clone(&arp.framebuffer),
                            subpass: arp.subpass,
                            force_store,
                            occ,
                        });
                        self.active_rp = Some(arp);
                    }
                }
                Cmd::EndRenderPass => {
                    self.end_encoder();
                    self.flush_pending_queries()?;
                    self.active_rp = None;
                    self.saved_render = None;
                    self.paused_render = false;
                }
                Cmd::BeginRendering {
                    render_area,
                    layer_count,
                    colors,
                    depth,
                    stencil,
                } => {
                    let occ = find_first_occlusion_query(&cmds[cmd_idx + 1..], false);
                    let force_store = pass_may_pause(&cmds[cmd_idx + 1..], false)
                        || self.desc_has_ycbcr(false)
                        || self.active_pstats_addr().is_some_and(|(m, _)| {
                            m & VK_QUERY_PIPELINE_STATISTIC_CLIPPING_PRIMITIVES_BIT != 0
                        })
                        || matches!(
                            self.graphics_pipe.as_deref(),
                            Some(
                                VkPipelineObj::Geometry(_)
                                    | VkPipelineObj::Tessellation(_)
                                    | VkPipelineObj::TessGeom(_),
                            )
                        );
                    self.paused_render = false;
                    self.open_dynamic_rendering(
                        *render_area,
                        *layer_count,
                        colors,
                        depth.as_ref(),
                        stencil.as_ref(),
                        occ.clone(),
                        false,
                        force_store,
                    )?;
                    self.saved_render = Some(SavedRenderTarget::Dynamic {
                        render_area: *render_area,
                        layer_count: *layer_count,
                        colors: colors.clone(),
                        depth: depth.clone(),
                        stencil: stencil.clone(),
                        force_store,
                        occ,
                    });
                }
                Cmd::EndRendering => {
                    self.end_encoder();
                    self.flush_pending_queries()?;
                    self.saved_render = None;
                    self.paused_render = false;
                }
                Cmd::Draw {
                    vertex_count,
                    instance_count,
                    first_vertex,
                    first_instance,
                } => {
                    if *vertex_count == 0 || *instance_count == 0 {
                        continue;
                    }
                    if matches!(self.graphics_pipe.as_deref(), Some(VkPipelineObj::Geometry(_))) {
                        self.exec_geometry_draw(
                            *vertex_count,
                            *instance_count,
                            *first_vertex,
                            *first_instance,
                            None,
                        )?;
                        continue;
                    }
                    if matches!(
                        self.graphics_pipe.as_deref(),
                        Some(VkPipelineObj::Tessellation(_))
                    ) {
                        self.exec_tessellation_draw(
                            *vertex_count,
                            *instance_count,
                            *first_vertex,
                            *first_instance,
                            None,
                        )?;
                        continue;
                    }
                    if matches!(
                        self.graphics_pipe.as_deref(),
                        Some(VkPipelineObj::TessGeom(_))
                    ) {
                        self.exec_tess_geom_draw(
                            *vertex_count,
                            *instance_count,
                            *first_vertex,
                            *first_instance,
                            None,
                        )?;
                        continue;
                    }
                    if let Some((topology, discard)) = self.current_graphics_topology_and_discard() {
                        if let Some((prims, _)) =
                            programs::primitive_count_and_arity(topology, *vertex_count)
                        {
                            let vc = u64::from(*vertex_count) * u64::from(*instance_count);
                            let pc = u64::from(prims) * u64::from(*instance_count);
                            let mut d = [0u64; 11];
                            d[0] = vc;
                            d[1] = pc;
                            d[2] = vc;
                            if !discard {
                                d[5] = pc;
                            }
                            self.record_pstat_const(d);
                        }
                    }
                    self.exec_graphics_clip_stats(
                        *vertex_count,
                        *instance_count,
                        *first_vertex,
                        *first_instance,
                        None,
                    )?;
                    if let Some((prim, _)) = self.prepare_draw()? {
                        let ActiveEncoder::Render(ref e, _, _) = self.enc else {
                            unreachable!();
                        };
                        unsafe {
                            e.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                                prim,
                                *first_vertex as usize,
                                *vertex_count as usize,
                                *instance_count as usize,
                                *first_instance as usize,
                            );
                        }
                    }
                }
                Cmd::DrawIndexed {
                    index_count,
                    instance_count,
                    first_index,
                    vertex_offset,
                    first_instance,
                } => {
                    if *index_count == 0 || *instance_count == 0 {
                        continue;
                    }
                    let Some((ib, ib_off, idx_ty)) = self.index_buffer.clone() else {
                        return Err("vkCmdDrawIndexed without bound index buffer".into());
                    };
                    if matches!(self.graphics_pipe.as_deref(), Some(VkPipelineObj::Geometry(_))) {
                        let elem_sz = if idx_ty == 1 { 4u64 } else { 2u64 };
                        self.exec_geometry_draw(
                            *index_count,
                            *instance_count,
                            0,
                            *first_instance,
                            Some((ib, ib_off + *first_index as u64 * elem_sz, idx_ty, *vertex_offset)),
                        )?;
                        continue;
                    }
                    if matches!(
                        self.graphics_pipe.as_deref(),
                        Some(VkPipelineObj::Tessellation(_))
                    ) {
                        let elem_sz = if idx_ty == 1 { 4u64 } else { 2u64 };
                        self.exec_tessellation_draw(
                            *index_count,
                            *instance_count,
                            *vertex_offset as u32,
                            *first_instance,
                            Some((ib, ib_off + *first_index as u64 * elem_sz, idx_ty, *vertex_offset)),
                        )?;
                        continue;
                    }
                    if matches!(
                        self.graphics_pipe.as_deref(),
                        Some(VkPipelineObj::TessGeom(_))
                    ) {
                        let elem_sz = if idx_ty == 1 { 4u64 } else { 2u64 };
                        self.exec_tess_geom_draw(
                            *index_count,
                            *instance_count,
                            *vertex_offset as u32,
                            *first_instance,
                            Some((ib, ib_off + *first_index as u64 * elem_sz, idx_ty, *vertex_offset)),
                        )?;
                        continue;
                    }
                    if let Some((topology, discard)) = self.current_graphics_topology_and_discard() {
                        if let Some((prims, _)) =
                            programs::primitive_count_and_arity(topology, *index_count)
                        {
                            let vc = u64::from(*index_count) * u64::from(*instance_count);
                            let pc = u64::from(prims) * u64::from(*instance_count);
                            let mut d = [0u64; 11];
                            d[0] = vc;
                            d[1] = pc;
                            d[2] = vc;
                            if !discard {
                                d[5] = pc;
                            }
                            self.record_pstat_const(d);
                        }
                    }
                    {
                        let elem_sz = if idx_ty == 1 { 4u64 } else { 2u64 };
                        let idx_info = (
                            Arc::clone(&ib),
                            ib_off.saturating_add(*first_index as u64 * elem_sz),
                            idx_ty,
                            *vertex_offset,
                        );
                        self.exec_graphics_clip_stats(
                            *index_count,
                            *instance_count,
                            0,
                            *first_instance,
                            Some(&idx_info),
                        )?;
                    }
                    if let Some((prim, _)) = self.prepare_draw()? {
                        let (mtl_ty, elem_sz): (MTLIndexType, u64) = if idx_ty == 1 {
                            (MTLIndexType::UInt32, 4)
                        } else {
                            (MTLIndexType::UInt16, 2)
                        };
                        let byte_off = ib_off.saturating_add(*first_index as u64 * elem_sz);
                        let avail = ib.size.saturating_sub(byte_off) as usize;
                        let addr = ib
                            .gpu_address()
                            .ok_or("unbound index buffer")?
                            .wrapping_add(byte_off);
                        let ActiveEncoder::Render(ref e, _, _) = self.enc else {
                            unreachable!();
                        };
                        unsafe {
                            e.drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferLength_instanceCount_baseVertex_baseInstance(
                                prim,
                                *index_count as usize,
                                mtl_ty,
                                addr,
                                avail,
                                *instance_count as usize,
                                *vertex_offset as isize,
                                *first_instance as usize,
                            );
                        }
                        self.scratch.keep.buffers.push(ib);
                    }
                }
                Cmd::DrawIndirect {
                    buffer,
                    offset,
                    draw_count,
                    stride,
                } => {
                    if *draw_count == 0 {
                        continue;
                    }
                    if let (Some((mask, dst)), Some((topology, discard))) = (
                        self.active_pstats_addr(),
                        self.current_graphics_topology_and_discard(),
                    ) {
                        if mask
                            & (VK_QUERY_PIPELINE_STATISTIC_INPUT_ASSEMBLY_VERTICES_BIT
                                | VK_QUERY_PIPELINE_STATISTIC_INPUT_ASSEMBLY_PRIMITIVES_BIT
                                | VK_QUERY_PIPELINE_STATISTIC_VERTEX_SHADER_INVOCATIONS_BIT
                                | VK_QUERY_PIPELINE_STATISTIC_CLIPPING_INVOCATIONS_BIT)
                            != 0
                        {
                            let base = buffer.gpu_address().ok_or("unbound indirect buffer")?;
                            self.pending_pstat_ops.push(PstatOp::IndirectDraw {
                                dst,
                                src: base.wrapping_add(*offset),
                                draw_count: *draw_count,
                                stride: *stride,
                                topology,
                                clip: !discard,
                            });
                            self.scratch.keep.buffers.push(Arc::clone(buffer));
                        }
                        if mask & VK_QUERY_PIPELINE_STATISTIC_CLIPPING_PRIMITIVES_BIT != 0
                            && !discard
                        {
                            let total_bytes = (*draw_count as usize - 1)
                                .checked_mul(*stride as usize)
                                .and_then(|n| n.checked_add(16))
                                .ok_or("indirect draw clip-stats size overflow")?;
                            if offset.saturating_add(total_bytes as u64) <= buffer.size {
                                let sb = buffer.binding().ok_or("unbound indirect buffer")?;
                                self.pause_render_encoder();
                                let (rb, rb_off) = self.scratch.alloc_zeroed_buf(total_bytes)?;
                                self.ensure_compute()?;
                                if let ActiveEncoder::Compute(ref e) = self.enc {
                                    unsafe {
                                        e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                                            &sb.mtl,
                                            (sb.offset + *offset) as usize,
                                            &rb,
                                            rb_off,
                                            total_bytes,
                                        );
                                    }
                                }
                                self.scratch.keep.buffers.push(Arc::clone(buffer));
                                self.end_encoder();
                                self.flush_pending_queries()?;
                                self.end_encoder();
                                let rset = self.scratch.take_for_flush();
                                self.bridge.flush_and_wait(self.cb, rset, self.scratch.keep)?;
                                self.pending_queue_barrier = true;
                                self.paused_render = true;
                                self.retain_active_pstats();
                                for i in 0..*draw_count as usize {
                                    let (vc, ic, fv, fi) = unsafe {
                                        let p = (rb.contents().as_ptr() as *const u8)
                                            .add(rb_off + i * (*stride as usize))
                                            as *const u32;
                                        (rd(p), rd(p.add(1)), rd(p.add(2)), rd(p.add(3)))
                                    };
                                    self.exec_graphics_clip_stats(vc, ic, fv, fi, None)?;
                                }
                            }
                        }
                    }
                    if let Some((prim, _)) = self.prepare_draw()? {
                        let base = buffer.gpu_address().ok_or("unbound indirect buffer")?;
                        let ActiveEncoder::Render(ref e, _, _) = self.enc else {
                            unreachable!();
                        };
                        for i in 0..*draw_count as u64 {
                            let addr = base.wrapping_add(*offset + i * (*stride as u64));
                            e.drawPrimitives_indirectBuffer(prim, addr);
                        }
                        self.scratch.keep.buffers.push(Arc::clone(buffer));
                    }
                }
                Cmd::DrawIndexedIndirect {
                    buffer,
                    offset,
                    draw_count,
                    stride,
                } => {
                    if *draw_count == 0 {
                        continue;
                    }
                    let Some((ib, ib_off, idx_ty)) = self.index_buffer.clone() else {
                        return Err("vkCmdDrawIndexedIndirect without bound index buffer".into());
                    };
                    if let (Some((mask, dst)), Some((topology, discard))) = (
                        self.active_pstats_addr(),
                        self.current_graphics_topology_and_discard(),
                    ) {
                        if mask
                            & (VK_QUERY_PIPELINE_STATISTIC_INPUT_ASSEMBLY_VERTICES_BIT
                                | VK_QUERY_PIPELINE_STATISTIC_INPUT_ASSEMBLY_PRIMITIVES_BIT
                                | VK_QUERY_PIPELINE_STATISTIC_VERTEX_SHADER_INVOCATIONS_BIT
                                | VK_QUERY_PIPELINE_STATISTIC_CLIPPING_INVOCATIONS_BIT)
                            != 0
                        {
                            let base = buffer.gpu_address().ok_or("unbound indirect buffer")?;
                            self.pending_pstat_ops.push(PstatOp::IndirectDraw {
                                dst,
                                src: base.wrapping_add(*offset),
                                draw_count: *draw_count,
                                stride: *stride,
                                topology,
                                clip: !discard,
                            });
                            self.scratch.keep.buffers.push(Arc::clone(buffer));
                        }
                        if mask & VK_QUERY_PIPELINE_STATISTIC_CLIPPING_PRIMITIVES_BIT != 0
                            && !discard
                        {
                            let total_bytes = (*draw_count as usize - 1)
                                .checked_mul(*stride as usize)
                                .and_then(|n| n.checked_add(20))
                                .ok_or("indexed indirect draw clip-stats size overflow")?;
                            if offset.saturating_add(total_bytes as u64) <= buffer.size {
                                let sb = buffer.binding().ok_or("unbound indirect buffer")?;
                                self.pause_render_encoder();
                                let (rb, rb_off) = self.scratch.alloc_zeroed_buf(total_bytes)?;
                                self.ensure_compute()?;
                                if let ActiveEncoder::Compute(ref e) = self.enc {
                                    unsafe {
                                        e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                                            &sb.mtl,
                                            (sb.offset + *offset) as usize,
                                            &rb,
                                            rb_off,
                                            total_bytes,
                                        );
                                    }
                                }
                                self.scratch.keep.buffers.push(Arc::clone(buffer));
                                self.end_encoder();
                                self.flush_pending_queries()?;
                                self.end_encoder();
                                let rset = self.scratch.take_for_flush();
                                self.bridge.flush_and_wait(self.cb, rset, self.scratch.keep)?;
                                self.pending_queue_barrier = true;
                                self.paused_render = true;
                                self.retain_active_pstats();
                                let elem_sz = if idx_ty == 1 { 4u64 } else { 2u64 };
                                for i in 0..*draw_count as usize {
                                    let (ic_idx, ic, fi_idx, v_off, f_inst) = unsafe {
                                        let p = (rb.contents().as_ptr() as *const u8)
                                            .add(rb_off + i * (*stride as usize))
                                            as *const u32;
                                        (
                                            rd(p),
                                            rd(p.add(1)),
                                            rd(p.add(2)),
                                            rd(p.add(3)) as i32,
                                            rd(p.add(4)),
                                        )
                                    };
                                    let idx_info = (
                                        Arc::clone(&ib),
                                        ib_off.saturating_add(fi_idx as u64 * elem_sz),
                                        idx_ty,
                                        v_off,
                                    );
                                    self.exec_graphics_clip_stats(
                                        ic_idx,
                                        ic,
                                        0,
                                        f_inst,
                                        Some(&idx_info),
                                    )?;
                                }
                            }
                        }
                    }
                    if let Some((prim, _)) = self.prepare_draw()? {
                        let mtl_ty = if idx_ty == 1 {
                            MTLIndexType::UInt32
                        } else {
                            MTLIndexType::UInt16
                        };
                        let ib_addr = ib
                            .gpu_address()
                            .ok_or("unbound index buffer")?
                            .wrapping_add(ib_off);
                        let ib_len = ib.size.saturating_sub(ib_off) as usize;
                        let base = buffer.gpu_address().ok_or("unbound indirect buffer")?;
                        let ActiveEncoder::Render(ref e, _, _) = self.enc else {
                            unreachable!();
                        };
                        for i in 0..*draw_count as u64 {
                            let addr = base.wrapping_add(*offset + i * (*stride as u64));
                            unsafe {
                                e.drawIndexedPrimitives_indexType_indexBuffer_indexBufferLength_indirectBuffer(
                                    prim, mtl_ty, ib_addr, ib_len, addr,
                                );
                            }
                        }
                        self.scratch.keep.buffers.push(ib);
                        self.scratch.keep.buffers.push(Arc::clone(buffer));
                    }
                }
                Cmd::DrawMeshTasks { x, y, z } => {
                    if *x == 0 || *y == 0 || *z == 0 {
                        continue;
                    }
                    if let Some((obj_t, mesh_t)) = self.prepare_mesh_draw()? {
                        let ActiveEncoder::Render(ref e, _, _) = self.enc else {
                            unreachable!();
                        };
                        e.drawMeshThreadgroups_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(
                            MTLSize {
                                width: *x as usize,
                                height: *y as usize,
                                depth: *z as usize,
                            },
                            obj_t,
                            mesh_t,
                        );
                    }
                }
                Cmd::DrawMeshTasksIndirect {
                    buffer,
                    offset,
                    draw_count,
                    stride,
                } => {
                    if *draw_count == 0 {
                        continue;
                    }
                    if let Some((obj_t, mesh_t)) = self.prepare_mesh_draw()? {
                        let base = buffer.gpu_address().ok_or("unbound indirect mesh buffer")?;
                        let ActiveEncoder::Render(ref e, _, _) = self.enc else {
                            unreachable!();
                        };
                        for i in 0..*draw_count as u64 {
                            let addr = base.wrapping_add(*offset + i * (*stride as u64));
                            e.drawMeshThreadgroupsWithIndirectBuffer_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(
                                addr, obj_t, mesh_t,
                            );
                        }
                        self.scratch.keep.buffers.push(Arc::clone(buffer));
                    }
                }
                Cmd::DrawMeshTasksIndirectCount {
                    buffer,
                    offset,
                    count_buffer,
                    count_offset,
                    max_draw_count,
                    stride,
                } => {
                    if *max_draw_count == 0 {
                        continue;
                    }
                    let count_base = count_buffer
                        .gpu_address()
                        .ok_or("unbound indirect count buffer")?;
                    let Some(end) = count_offset.checked_add(4) else {
                        return Err("indirect mesh count offset overflow".into());
                    };
                    if end > count_buffer.size {
                        return Err("indirect mesh count offset out of bounds".into());
                    }
                    let base = buffer.gpu_address().ok_or("unbound indirect mesh buffer")?;
                    let avail_bytes = buffer.size.saturating_sub(*offset);
                    let max_fitting = if avail_bytes < 12 {
                        0u32
                    } else if *stride == 0 {
                        1u32
                    } else {
                        (1 + (avail_bytes - 12) / (*stride as u64)).min(u32::MAX as u64) as u32
                    };
                    let effective_max = (*max_draw_count).min(max_fitting);
                    if effective_max == 0 {
                        continue;
                    }
                    let scratch_bytes = (effective_max as usize)
                        .checked_mul(12)
                        .ok_or("indirect mesh scratch overflow")?;
                    let dst_addr = self.scratch.alloc_zeroed(scratch_bytes)?;
                    self.pause_render_encoder();
                    let params = ClampMeshIndirectParams {
                        src_addr: base.wrapping_add(*offset),
                        dst_addr,
                        count_addr: count_base.wrapping_add(*count_offset),
                        max_draws: effective_max,
                        stride: *stride,
                    };
                    self.dispatch_util_1d(
                        "vk_clamp_mesh_indirect",
                        struct_bytes(&params),
                        effective_max,
                    )?;
                    self.end_encoder();
                    self.resume_render_encoder()?;
                    if let Some((obj_t, mesh_t)) = self.prepare_mesh_draw()? {
                        let ActiveEncoder::Render(ref e, _, _) = self.enc else {
                            unreachable!();
                        };
                        for i in 0..effective_max as u64 {
                            let addr = dst_addr.wrapping_add(i * 12);
                            e.drawMeshThreadgroupsWithIndirectBuffer_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(
                                addr, obj_t, mesh_t,
                            );
                        }
                        self.scratch.keep.buffers.push(Arc::clone(buffer));
                        self.scratch.keep.buffers.push(Arc::clone(count_buffer));
                    }
                }
                Cmd::Dispatch { x, y, z } => {
                    if *x == 0 || *y == 0 || *z == 0 {
                        continue;
                    }
                    let (_p, threads) = self.prepare_dispatch()?;
                    let ActiveEncoder::Compute(ref e) = self.enc else {
                        unreachable!();
                    };
                    e.dispatchThreadgroups_threadsPerThreadgroup(
                        MTLSize {
                            width: *x as usize,
                            height: *y as usize,
                            depth: *z as usize,
                        },
                        threads,
                    );
                    if self.active_pstats.is_some() {
                        let wg = (threads.width as u64)
                            .wrapping_mul(threads.height as u64)
                            .wrapping_mul(threads.depth as u64);
                        let mut d = [0u64; 11];
                        d[10] = u64::from(*x)
                            .wrapping_mul(u64::from(*y))
                            .wrapping_mul(u64::from(*z))
                            .wrapping_mul(wg);
                        self.record_pstat_const(d);
                    }
                }
                Cmd::DispatchIndirect { buffer, offset } => {
                    let (_p, threads) = self.prepare_dispatch()?;
                    let addr = buffer
                        .gpu_address()
                        .ok_or("unbound indirect dispatch buffer")?
                        .wrapping_add(*offset);
                    let ActiveEncoder::Compute(ref e) = self.enc else {
                        unreachable!();
                    };
                    unsafe {
                        e.dispatchThreadgroupsWithIndirectBuffer_threadsPerThreadgroup(
                            addr, threads,
                        );
                    }
                    if let Some((mask, dst)) = self.active_pstats_addr() {
                        if mask & VK_QUERY_PIPELINE_STATISTIC_COMPUTE_SHADER_INVOCATIONS_BIT != 0 {
                            let wg_total = (threads.width as u64)
                                .wrapping_mul(threads.height as u64)
                                .wrapping_mul(threads.depth as u64);
                            let p = PstatsIndirectDispatchParams {
                                dst,
                                src: addr,
                                wg_total,
                            };
                            self.compute_dispatch_barrier();
                            self.dispatch_util_1d(
                                "vk_pstats_add_indirect_dispatch",
                                struct_bytes(&p),
                                1,
                            )?;
                            self.compute_dispatch_barrier();
                        }
                    }
                    self.scratch.keep.buffers.push(Arc::clone(buffer));
                }
                Cmd::TraceRays {
                    rgen,
                    miss,
                    hit,
                    call,
                    w,
                    h,
                    d,
                    buffers,
                } => {
                    self.exec_trace_rays(*rgen, *miss, *hit, *call, (*w, *h, *d), None, buffers)?;
                }
                Cmd::TraceRaysIndirect {
                    rgen,
                    miss,
                    hit,
                    call,
                    indirect_addr,
                    buffers,
                } => {
                    self.exec_trace_rays(
                        *rgen,
                        *miss,
                        *hit,
                        *call,
                        (0, 0, 0),
                        Some(*indirect_addr),
                        buffers,
                    )?;
                }
                Cmd::CopyBuffer { src, dst, regions } => {
                    self.ensure_compute()?;
                    let sb = src.binding().ok_or("unbound copy src buffer")?;
                    let db = dst.binding().ok_or("unbound copy dst buffer")?;
                    let ActiveEncoder::Compute(ref e) = self.enc else {
                        unreachable!();
                    };
                    for r in regions {
                        if r.size == 0 {
                            continue;
                        }
                        unsafe {
                            e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                                &sb.mtl,
                                (sb.offset + r.src_offset) as usize,
                                &db.mtl,
                                (db.offset + r.dst_offset) as usize,
                                r.size as usize,
                            );
                        }
                    }
                    self.scratch.keep.buffers.push(Arc::clone(src));
                    self.scratch.keep.buffers.push(Arc::clone(dst));
                }
                Cmd::CopyImage { src, dst, regions } => {
                    self.ensure_compute()?;
                    let ActiveEncoder::Compute(ref e) = self.enc else {
                        unreachable!();
                    };
                    for r in regions {
                        let st = if src.is_ycbcr() {
                            let p = crate::resource::ycbcr_plane_index(r.src_subresource.aspect_mask)
                                .unwrap_or(0);
                            src.plane_mtl(p).ok_or("unbound YCbCr copy src plane")?
                        } else {
                            src.mtl().ok_or("unbound copy src image")?
                        };
                        let dt = if dst.is_ycbcr() {
                            let p = crate::resource::ycbcr_plane_index(r.dst_subresource.aspect_mask)
                                .unwrap_or(0);
                            dst.plane_mtl(p).ok_or("unbound YCbCr copy dst plane")?
                        } else {
                            dst.mtl().ok_or("unbound copy dst image")?
                        };
                        let sdiv = vk_ycbcr_format_info(src.format)
                            .filter(|yi| yi.plane_count == 1)
                            .map_or(1, |yi| yi.planes[0].div_x);
                        let ddiv = vk_ycbcr_format_info(dst.format)
                            .filter(|yi| yi.plane_count == 1)
                            .map_or(1, |yi| yi.planes[0].div_x);
                        let layers = r
                            .src_subresource
                            .layer_count
                            .min(r.dst_subresource.layer_count);
                        for l in 0..layers {
                            unsafe {
                                e.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                                    st,
                                    (r.src_subresource.base_array_layer + l) as usize,
                                    r.src_subresource.mip_level as usize,
                                    MTLOrigin {
                                        x: (r.src_offset.x.max(0) as u32 / sdiv) as usize,
                                        y: r.src_offset.y.max(0) as usize,
                                        z: r.src_offset.z.max(0) as usize,
                                    },
                                    MTLSize {
                                        width: r.extent.width.div_ceil(sdiv) as usize,
                                        height: r.extent.height as usize,
                                        depth: r.extent.depth as usize,
                                    },
                                    dt,
                                    (r.dst_subresource.base_array_layer + l) as usize,
                                    r.dst_subresource.mip_level as usize,
                                    MTLOrigin {
                                        x: (r.dst_offset.x.max(0) as u32 / ddiv) as usize,
                                        y: r.dst_offset.y.max(0) as usize,
                                        z: r.dst_offset.z.max(0) as usize,
                                    },
                                );
                            }
                        }
                    }
                    if dst.is_ycbcr() {
                        dst.mark_ycbcr_dirty();
                        self.resolved_ycbcr.clear();
                    }
                    self.scratch.keep.images.push(Arc::clone(src));
                    self.scratch.keep.images.push(Arc::clone(dst));
                }
                Cmd::CopyBufferToImage { src, dst, regions } => {
                    self.ensure_compute()?;
                    let sb = src.binding().ok_or("unbound copy src buffer")?;
                    let yi = vk_ycbcr_format_info(dst.format);
                    let ActiveEncoder::Compute(ref e) = self.enc else {
                        unreachable!();
                    };
                    for r in regions {
                        let (dt, bpb, bw, bh, x_div) = if let Some(info) = yi {
                            let p = crate::resource::ycbcr_plane_index(
                                r.image_subresource.aspect_mask,
                            )
                            .unwrap_or(0);
                            if p >= info.plane_count {
                                return Err("invalid YCbCr plane in copyBufferToImage".into());
                            }
                            let pl = info.planes[p];
                            let tex = dst
                                .plane_mtl(p)
                                .ok_or("unbound YCbCr plane in copyBufferToImage")?;
                            if info.plane_count == 1 {
                                (tex, pl.bpb, pl.div_x, 1, pl.div_x)
                            } else {
                                (tex, pl.bpb, 1, 1, 1)
                            }
                        } else {
                            let dt = dst.mtl().ok_or("unbound copy dst image")?;
                            let (bpb, bw, bh) = vk_format_block_info(dst.format)
                                .ok_or("unsupported format in copyBufferToImage")?;
                            (dt, bpb, bw, bh, 1)
                        };
                        let row_px = if r.buffer_row_length != 0 {
                            r.buffer_row_length
                        } else {
                            r.image_extent.width
                        };
                        let img_h = if r.buffer_image_height != 0 {
                            r.buffer_image_height
                        } else {
                            r.image_extent.height
                        };
                        let bpr = (row_px.div_ceil(bw) as usize) * bpb as usize;
                        let bpi = bpr * (img_h.div_ceil(bh) as usize);
                        let opts = blit_option_for_aspect(r.image_subresource.aspect_mask, dst.format);
                        for l in 0..r.image_subresource.layer_count {
                            unsafe {
                                e.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin_options(
                                    &sb.mtl,
                                    (sb.offset + r.buffer_offset) as usize + l as usize * bpi * r.image_extent.depth as usize,
                                    bpr,
                                    bpi,
                                    MTLSize {
                                        width: r.image_extent.width.div_ceil(x_div) as usize,
                                        height: r.image_extent.height as usize,
                                        depth: r.image_extent.depth as usize,
                                    },
                                    dt,
                                    (r.image_subresource.base_array_layer + l) as usize,
                                    r.image_subresource.mip_level as usize,
                                    MTLOrigin {
                                        x: (r.image_offset.x.max(0) as u32 / x_div) as usize,
                                        y: r.image_offset.y.max(0) as usize,
                                        z: r.image_offset.z.max(0) as usize,
                                    },
                                    opts,
                                );
                            }
                        }
                    }
                    if dst.is_ycbcr() {
                        dst.mark_ycbcr_dirty();
                        self.resolved_ycbcr.clear();
                    }
                    self.scratch.keep.buffers.push(Arc::clone(src));
                    self.scratch.keep.images.push(Arc::clone(dst));
                }
                Cmd::CopyImageToBuffer { src, dst, regions } => {
                    self.ensure_compute()?;
                    let db = dst.binding().ok_or("unbound copy dst buffer")?;
                    let yi = vk_ycbcr_format_info(src.format);
                    let ActiveEncoder::Compute(ref e) = self.enc else {
                        unreachable!();
                    };
                    for r in regions {
                        let (st, bpb, bw, bh, x_div) = if let Some(info) = yi {
                            let p = crate::resource::ycbcr_plane_index(
                                r.image_subresource.aspect_mask,
                            )
                            .unwrap_or(0);
                            if p >= info.plane_count {
                                return Err("invalid YCbCr plane in copyImageToBuffer".into());
                            }
                            let pl = info.planes[p];
                            let tex = src
                                .plane_mtl(p)
                                .ok_or("unbound YCbCr plane in copyImageToBuffer")?;
                            if info.plane_count == 1 {
                                (tex, pl.bpb, pl.div_x, 1, pl.div_x)
                            } else {
                                (tex, pl.bpb, 1, 1, 1)
                            }
                        } else {
                            let st = src.mtl().ok_or("unbound copy src image")?;
                            let (bpb, bw, bh) = vk_format_block_info(src.format)
                                .ok_or("unsupported format in copyImageToBuffer")?;
                            (st, bpb, bw, bh, 1)
                        };
                        let row_px = if r.buffer_row_length != 0 {
                            r.buffer_row_length
                        } else {
                            r.image_extent.width
                        };
                        let img_h = if r.buffer_image_height != 0 {
                            r.buffer_image_height
                        } else {
                            r.image_extent.height
                        };
                        let bpr = (row_px.div_ceil(bw) as usize) * bpb as usize;
                        let bpi = bpr * (img_h.div_ceil(bh) as usize);
                        let opts = blit_option_for_aspect(r.image_subresource.aspect_mask, src.format);
                        for l in 0..r.image_subresource.layer_count {
                            unsafe {
                                e.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage_options(
                                    st,
                                    (r.image_subresource.base_array_layer + l) as usize,
                                    r.image_subresource.mip_level as usize,
                                    MTLOrigin {
                                        x: (r.image_offset.x.max(0) as u32 / x_div) as usize,
                                        y: r.image_offset.y.max(0) as usize,
                                        z: r.image_offset.z.max(0) as usize,
                                    },
                                    MTLSize {
                                        width: r.image_extent.width.div_ceil(x_div) as usize,
                                        height: r.image_extent.height as usize,
                                        depth: r.image_extent.depth as usize,
                                    },
                                    &db.mtl,
                                    (db.offset + r.buffer_offset) as usize + l as usize * bpi * r.image_extent.depth as usize,
                                    bpr,
                                    bpi,
                                    opts,
                                );
                            }
                        }
                    }
                    self.scratch.keep.images.push(Arc::clone(src));
                    self.scratch.keep.buffers.push(Arc::clone(dst));
                }
                Cmd::BlitImage {
                    src,
                    dst,
                    regions,
                    filter,
                } => {
                    let st = src.mtl().ok_or("unbound blit src image")?.clone();
                    let dt = dst.mtl().ok_or("unbound blit dst image")?.clone();
                    let same_tex = Arc::ptr_eq(src, dst);
                    let linear = *filter == 1;
                    let kind = if vk_is_depth_format(src.format) {
                        SampleKind::Depth
                    } else if vk_is_uint_format(src.format) {
                        SampleKind::Uint
                    } else if vk_is_sint_format(src.format) {
                        SampleKind::Sint
                    } else {
                        SampleKind::Float
                    };
                    for r in regions {
                        let sw = (r.src_offsets[1].x - r.src_offsets[0].x).unsigned_abs();
                        let sh = (r.src_offsets[1].y - r.src_offsets[0].y).unsigned_abs();
                        let sz = (r.src_offsets[1].z - r.src_offsets[0].z).unsigned_abs();
                        let dw = (r.dst_offsets[1].x - r.dst_offsets[0].x).unsigned_abs();
                        let dh = (r.dst_offsets[1].y - r.dst_offsets[0].y).unsigned_abs();
                        let dz = (r.dst_offsets[1].z - r.dst_offsets[0].z).unsigned_abs();
                        if sw == 0 || sh == 0 || sz == 0 || dw == 0 || dh == 0 || dz == 0 {
                            continue;
                        }
                        let flip_x = (r.src_offsets[1].x < r.src_offsets[0].x)
                            != (r.dst_offsets[1].x < r.dst_offsets[0].x);
                        let flip_y = (r.src_offsets[1].y < r.src_offsets[0].y)
                            != (r.dst_offsets[1].y < r.dst_offsets[0].y);
                        let flip_z = (r.src_offsets[1].z < r.src_offsets[0].z)
                            != (r.dst_offsets[1].z < r.dst_offsets[0].z);
                        let layers = r
                            .src_subresource
                            .layer_count
                            .min(r.dst_subresource.layer_count);
                        if st.pixelFormat() == dt.pixelFormat()
                            && sw == dw
                            && sh == dh
                            && sz == dz
                            && !flip_x
                            && !flip_y
                            && !flip_z
                            && !(same_tex
                                && r.src_subresource.mip_level == r.dst_subresource.mip_level)
                        {
                            self.ensure_compute()?;
                            let ActiveEncoder::Compute(ref e) = self.enc else {
                                unreachable!();
                            };
                            let sx = r.src_offsets[0].x.min(r.src_offsets[1].x).max(0) as usize;
                            let sy = r.src_offsets[0].y.min(r.src_offsets[1].y).max(0) as usize;
                            let sz0 = r.src_offsets[0].z.min(r.src_offsets[1].z).max(0) as usize;
                            let dx = r.dst_offsets[0].x.min(r.dst_offsets[1].x).max(0) as usize;
                            let dy = r.dst_offsets[0].y.min(r.dst_offsets[1].y).max(0) as usize;
                            let dz0 = r.dst_offsets[0].z.min(r.dst_offsets[1].z).max(0) as usize;
                            for l in 0..layers {
                                unsafe {
                                    e.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                                        &st,
                                        (r.src_subresource.base_array_layer + l) as usize,
                                        r.src_subresource.mip_level as usize,
                                        MTLOrigin { x: sx, y: sy, z: sz0 },
                                        MTLSize {
                                            width: sw as usize,
                                            height: sh as usize,
                                            depth: sz as usize,
                                        },
                                        &dt,
                                        (r.dst_subresource.base_array_layer + l) as usize,
                                        r.dst_subresource.mip_level as usize,
                                        MTLOrigin { x: dx, y: dy, z: dz0 },
                                    );
                                }
                            }
                            continue;
                        }
                        if !dt.usage().contains(MTLTextureUsage::RenderTarget)
                            || !st.usage().contains(MTLTextureUsage::ShaderRead)
                        {
                            return Err("vkCmdBlitImage requires ShaderRead on src and RenderTarget on dst".into());
                        }
                        let src_mip = r.src_subresource.mip_level as usize;
                        let dst_mip = r.dst_subresource.mip_level as usize;
                        let src_mw = (st.width() >> src_mip).max(1);
                        let src_mh = (st.height() >> src_mip).max(1);
                        let src_md = (st.depth() >> src_mip).max(1);
                        let dst_mw = (dt.width() >> dst_mip).max(1);
                        let dst_mh = (dt.height() >> dst_mip).max(1);

                        // If aliasing the exact same mip level, stage through a private copy.
                        let sample_tex: Retained<ProtocolObject<dyn MTLTexture>> =
                            if same_tex && src_mip == dst_mip {
                                let td = MTLTextureDescriptor::new();
                                td.setTextureType(st.textureType());
                                td.setPixelFormat(st.pixelFormat());
                                unsafe {
                                    td.setWidth(src_mw);
                                    td.setHeight(src_mh);
                                    td.setDepth(src_md);
                                    td.setMipmapLevelCount(1);
                                    td.setArrayLength(st.arrayLength());
                                }
                                td.setStorageMode(MTLStorageMode::Private);
                                td.setUsage(MTLTextureUsage::ShaderRead);
                                let tmp = self
                                    .dev
                                    .dev
                                    .newTextureWithDescriptor(&td)
                                    .ok_or("vkCmdBlitImage temp texture allocation failed")?;
                                self.scratch
                                    .ensure_residency()?
                                    .addAllocation(ProtocolObject::from_ref(&*tmp));
                                self.ensure_compute()?;
                                let ActiveEncoder::Compute(ref e) = self.enc else {
                                    unreachable!();
                                };
                                let total_slices = if matches!(
                                    st.textureType(),
                                    MTLTextureType::TypeCube | MTLTextureType::TypeCubeArray
                                ) {
                                    st.arrayLength() * 6
                                } else {
                                    st.arrayLength()
                                };
                                for sl in 0..total_slices {
                                    unsafe {
                                        e.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                                            &st,
                                            sl,
                                            src_mip,
                                            MTLOrigin { x: 0, y: 0, z: 0 },
                                            MTLSize {
                                                width: src_mw,
                                                height: src_mh,
                                                depth: src_md,
                                            },
                                            &tmp,
                                            sl,
                                            0,
                                            MTLOrigin { x: 0, y: 0, z: 0 },
                                        );
                                    }
                                }
                                self.scratch.keep.temp_textures.push(tmp.clone());
                                tmp
                            } else {
                                st.clone()
                            };
                        let effective_src_mip = if same_tex && src_mip == dst_mip {
                            0
                        } else {
                            src_mip
                        };
                        let (dim, sample_view): (SrcDim, Retained<ProtocolObject<dyn MTLTexture>>) =
                            match sample_tex.textureType() {
                                MTLTextureType::Type2D => (SrcDim::D2, sample_tex),
                                MTLTextureType::Type2DArray => (SrcDim::D2Array, sample_tex),
                                MTLTextureType::TypeCube | MTLTextureType::TypeCubeArray => {
                                    let slices = sample_tex.arrayLength() * 6;
                                    let view = unsafe {
                                        sample_tex.newTextureViewWithPixelFormat_textureType_levels_slices(
                                            sample_tex.pixelFormat(),
                                            MTLTextureType::Type2DArray,
                                            NSRange {
                                                location: 0,
                                                length: sample_tex.mipmapLevelCount(),
                                            },
                                            NSRange {
                                                location: 0,
                                                length: slices,
                                            },
                                        )
                                    }
                                    .ok_or("failed to create 2DArray view for cube blit")?;
                                    self.scratch.keep.temp_textures.push(view.clone());
                                    (SrcDim::D2Array, view)
                                }
                                MTLTextureType::Type3D => (SrcDim::D3, sample_tex),
                                other => {
                                    return Err(format!(
                                        "unsupported vkCmdBlitImage source texture type {other:?}"
                                    ));
                                }
                            };
                        let (pso, depth_dss) = blit::pipeline_for(
                            self.dev,
                            dim,
                            kind,
                            linear,
                            dt.pixelFormat(),
                            dt.sampleCount(),
                        )?;
                        let (mut u0, mut u1) = (
                            r.src_offsets[0].x as f32 / src_mw as f32,
                            r.src_offsets[1].x as f32 / src_mw as f32,
                        );
                        let (mut v0, mut v1) = (
                            r.src_offsets[0].y as f32 / src_mh as f32,
                            r.src_offsets[1].y as f32 / src_mh as f32,
                        );
                        if r.dst_offsets[1].x < r.dst_offsets[0].x {
                            std::mem::swap(&mut u0, &mut u1);
                        }
                        if r.dst_offsets[1].y < r.dst_offsets[0].y {
                            std::mem::swap(&mut v0, &mut v1);
                        }
                        let dx0 = r.dst_offsets[0].x.min(r.dst_offsets[1].x).max(0) as usize;
                        let dy0 = r.dst_offsets[0].y.min(r.dst_offsets[1].y).max(0) as usize;
                        let dw_u = (dw as usize).min(dst_mw.saturating_sub(dx0));
                        let dh_u = (dh as usize).min(dst_mh.saturating_sub(dy0));
                        if dw_u == 0 || dh_u == 0 {
                            continue;
                        }
                        let full_cover = dx0 == 0 && dy0 == 0 && dw_u == dst_mw && dh_u == dst_mh;
                        let load_act = if full_cover {
                            MTLLoadAction::DontCare
                        } else {
                            MTLLoadAction::Load
                        };
                        let is_3d_dst = dt.textureType() == MTLTextureType::Type3D;
                        let z_start = r.dst_offsets[0].z.min(r.dst_offsets[1].z).max(0) as usize;
                        let z_count = if is_3d_dst { dz as usize } else { 1 };
                        let (mut sz_a, mut sz_b) =
                            (r.src_offsets[0].z as f32, r.src_offsets[1].z as f32);
                        if r.dst_offsets[1].z < r.dst_offsets[0].z {
                            std::mem::swap(&mut sz_a, &mut sz_b);
                        }

                        self.end_encoder();
                        for l in 0..layers {
                            for zi in 0..z_count {
                                let t_z = (zi as f32 + 0.5) / (z_count as f32);
                                let slice_z = (sz_a + (sz_b - sz_a) * t_z) / (src_md as f32);
                                let params = BlitParams {
                                    uv_rect: [u0, v0, u1 - u0, v1 - v0],
                                    slice_or_z: slice_z,
                                    mip: effective_src_mip as f32,
                                    layer: r.src_subresource.base_array_layer + l,
                                    _pad: 0,
                                };
                                let p_addr = self.scratch.alloc_addr(params.as_bytes())?;
                                let atd = MTL4ArgumentTableDescriptor::new();
                                atd.setMaxBufferBindCount(1);
                                atd.setMaxTextureBindCount(1);
                                let table = self
                                    .dev
                                    .dev
                                    .newArgumentTableWithDescriptor_error(&atd)
                                    .map_err(|e| format!("blit arg table: {e}"))?;
                                unsafe {
                                    table.setAddress_atIndex(p_addr, 0);
                                    table.setTexture_atIndex(sample_view.gpuResourceID(), 0);
                                }
                                let pass = MTL4RenderPassDescriptor::new();
                                if kind == SampleKind::Depth {
                                    let da = pass.depthAttachment();
                                    da.setTexture(Some(&dt));
                                    da.setLevel(dst_mip);
                                    da.setSlice((r.dst_subresource.base_array_layer + l) as usize);
                                    da.setLoadAction(load_act);
                                    da.setStoreAction(MTLStoreAction::Store);
                                    if vk_is_stencil_format(dst.format) {
                                        let sa = pass.stencilAttachment();
                                        sa.setTexture(Some(&dt));
                                        sa.setLevel(dst_mip);
                                        sa.setSlice(
                                            (r.dst_subresource.base_array_layer + l) as usize,
                                        );
                                        sa.setLoadAction(MTLLoadAction::Load);
                                        sa.setStoreAction(MTLStoreAction::Store);
                                    }
                                } else {
                                    let ca = unsafe {
                                        pass.colorAttachments().objectAtIndexedSubscript(0)
                                    };
                                    ca.setTexture(Some(&dt));
                                    ca.setLevel(dst_mip);
                                    ca.setSlice((r.dst_subresource.base_array_layer + l) as usize);
                                    if is_3d_dst {
                                        ca.setDepthPlane(z_start + zi);
                                    }
                                    ca.setLoadAction(load_act);
                                    ca.setStoreAction(MTLStoreAction::Store);
                                }
                                pass.setRenderTargetWidth(dst_mw);
                                pass.setRenderTargetHeight(dst_mh);
                                let re = self
                                    .cb
                                    .renderCommandEncoderWithDescriptor(&pass)
                                    .ok_or("vkCmdBlitImage render encoder failed")?;
                                if self.pending_queue_barrier {
                                    re.barrierAfterQueueStages_beforeStages_visibilityOptions(
                                        MTLStages::All,
                                        RENDER_STAGES,
                                        MTL4VisibilityOptions::Device,
                                    );
                                    self.pending_queue_barrier = false;
                                }
                                re.setRenderPipelineState(&pso);
                                if let Some(ref dss) = depth_dss {
                                    re.setDepthStencilState(Some(dss));
                                }
                                re.setViewport(MTLViewport {
                                    originX: dx0 as f64,
                                    originY: dy0 as f64,
                                    width: dw_u as f64,
                                    height: dh_u as f64,
                                    znear: 0.0,
                                    zfar: 1.0,
                                });
                                re.setScissorRect(MTLScissorRect {
                                    x: dx0,
                                    y: dy0,
                                    width: dw_u,
                                    height: dh_u,
                                });
                                re.setArgumentTable_atStages(
                                    &table,
                                    MTLRenderStages::Vertex.union(MTLRenderStages::Fragment),
                                );
                                unsafe {
                                    re.drawPrimitives_vertexStart_vertexCount(
                                        MTLPrimitiveType::Triangle,
                                        0,
                                        3,
                                    );
                                }
                                re.endEncoding();
                                self.pending_queue_barrier = true;
                                self.scratch.keep.tables.push(table);
                            }
                        }
                        self.scratch.keep.raw_pipelines.push(pso);
                    }
                    self.scratch.keep.images.push(Arc::clone(src));
                    self.scratch.keep.images.push(Arc::clone(dst));
                }
                Cmd::ResolveImage { src, dst, regions } => {
                    let st = src.mtl().ok_or("unbound resolve src image")?.clone();
                    let dt = dst.mtl().ok_or("unbound resolve dst image")?.clone();
                    if st.sampleCount() <= 1 {
                        return Err("vkCmdResolveImage requires multisampled source image".into());
                    }
                    self.end_encoder();
                    for r in regions {
                        if r.extent.width == 0 || r.extent.height == 0 || r.extent.depth == 0 {
                            continue;
                        }
                        let src_mip = r.src_subresource.mip_level as usize;
                        let dst_mip = r.dst_subresource.mip_level as usize;
                        let src_mw = (st.width() >> src_mip).max(1);
                        let src_mh = (st.height() >> src_mip).max(1);
                        let dst_mw = (dt.width() >> dst_mip).max(1);
                        let dst_mh = (dt.height() >> dst_mip).max(1);
                        let layers = r
                            .src_subresource
                            .layer_count
                            .min(r.dst_subresource.layer_count);
                        let whole = r.src_offset.x == 0
                            && r.src_offset.y == 0
                            && r.dst_offset.x == 0
                            && r.dst_offset.y == 0
                            && r.extent.width as usize == src_mw
                            && r.extent.height as usize == src_mh
                            && src_mw == dst_mw
                            && src_mh == dst_mh;
                        for l in 0..layers {
                            let src_layer = (r.src_subresource.base_array_layer + l) as usize;
                            let dst_layer = (r.dst_subresource.base_array_layer + l) as usize;
                            let target_tex = if whole {
                                dt.clone()
                            } else {
                                let td = MTLTextureDescriptor::new();
                                td.setTextureType(MTLTextureType::Type2D);
                                td.setPixelFormat(st.pixelFormat());
                                unsafe {
                                    td.setWidth(src_mw);
                                    td.setHeight(src_mh);
                                }
                                td.setStorageMode(MTLStorageMode::Private);
                                td.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
                                let tmp = self
                                    .dev
                                    .dev
                                    .newTextureWithDescriptor(&td)
                                    .ok_or("vkCmdResolveImage temp texture allocation failed")?;
                                self.scratch
                                    .ensure_residency()?
                                    .addAllocation(ProtocolObject::from_ref(&*tmp));
                                self.scratch.keep.temp_textures.push(tmp.clone());
                                tmp
                            };
                            self.end_encoder();
                            let pass = MTL4RenderPassDescriptor::new();
                            if vk_is_depth_format(src.format) {
                                let da = pass.depthAttachment();
                                da.setTexture(Some(&st));
                                da.setLevel(src_mip);
                                da.setSlice(src_layer);
                                da.setLoadAction(MTLLoadAction::Load);
                                da.setResolveTexture(Some(&target_tex));
                                da.setResolveLevel(if whole { dst_mip } else { 0 });
                                da.setResolveSlice(if whole { dst_layer } else { 0 });
                                da.setStoreAction(MTLStoreAction::StoreAndMultisampleResolve);
                            } else {
                                let ca =
                                    unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
                                ca.setTexture(Some(&st));
                                ca.setLevel(src_mip);
                                ca.setSlice(src_layer);
                                ca.setLoadAction(MTLLoadAction::Load);
                                ca.setResolveTexture(Some(&target_tex));
                                ca.setResolveLevel(if whole { dst_mip } else { 0 });
                                ca.setResolveSlice(if whole { dst_layer } else { 0 });
                                ca.setStoreAction(MTLStoreAction::StoreAndMultisampleResolve);
                            }
                            pass.setRenderTargetWidth(src_mw);
                            pass.setRenderTargetHeight(src_mh);
                            let re = self
                                .cb
                                .renderCommandEncoderWithDescriptor(&pass)
                                .ok_or("vkCmdResolveImage render encoder failed")?;
                            if self.pending_queue_barrier {
                                re.barrierAfterQueueStages_beforeStages_visibilityOptions(
                                    MTLStages::All,
                                    RENDER_STAGES,
                                    MTL4VisibilityOptions::Device,
                                );
                                self.pending_queue_barrier = false;
                            }
                            re.endEncoding();
                            self.pending_queue_barrier = true;
                            if !whole {
                                self.ensure_compute()?;
                                let ActiveEncoder::Compute(ref e) = self.enc else {
                                    unreachable!();
                                };
                                unsafe {
                                    e.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                                        &target_tex,
                                        0,
                                        0,
                                        MTLOrigin {
                                            x: r.src_offset.x.max(0) as usize,
                                            y: r.src_offset.y.max(0) as usize,
                                            z: 0,
                                        },
                                        MTLSize {
                                            width: r.extent.width as usize,
                                            height: r.extent.height as usize,
                                            depth: 1,
                                        },
                                        &dt,
                                        dst_layer,
                                        dst_mip,
                                        MTLOrigin {
                                            x: r.dst_offset.x.max(0) as usize,
                                            y: r.dst_offset.y.max(0) as usize,
                                            z: r.dst_offset.z.max(0) as usize,
                                        },
                                    );
                                }
                            }
                        }
                    }
                    self.scratch.keep.images.push(Arc::clone(src));
                    self.scratch.keep.images.push(Arc::clone(dst));
                }
                Cmd::ResetQueryPool { pool, first, count } => {
                    let end = first.saturating_add(*count).min(pool.count);
                    if *first >= end {
                        continue;
                    }
                    self.end_encoder();
                    self.flush_pending_queries()?;
                    self.ensure_compute()?;
                    let ActiveEncoder::Compute(ref e) = self.enc else {
                        unreachable!();
                    };
                    unsafe {
                        e.fillBuffer_range_value(
                            &pool.availability,
                            NSRange {
                                location: *first as usize * 8,
                                length: (end - *first) as usize * 8,
                            },
                            0,
                        );
                    }
                    match &pool.backing {
                        QueryBacking::Occlusion { chunks } => {
                            let mut q = *first;
                            while q < end {
                                let idx = (q / crate::query::MAX_VIS_CHUNK_ENTRIES) as usize;
                                let local = (q % crate::query::MAX_VIS_CHUNK_ENTRIES) as usize;
                                let take = (end - q)
                                    .min(crate::query::MAX_VIS_CHUNK_ENTRIES - local as u32)
                                    as usize;
                                unsafe {
                                    e.fillBuffer_range_value(
                                        &chunks[idx],
                                        NSRange {
                                            location: local * 8,
                                            length: take * 8,
                                        },
                                        0,
                                    );
                                }
                                q += take as u32;
                            }
                        }
                        QueryBacking::Timestamp { results, .. }
                        | QueryBacking::CompactedSize { results } => unsafe {
                            e.fillBuffer_range_value(
                                results,
                                NSRange {
                                    location: *first as usize * 8,
                                    length: (end - *first) as usize * 8,
                                },
                                0,
                            );
                        },
                        QueryBacking::PipelineStatistics { results, .. } => unsafe {
                            let stride = PIPELINE_STAT_SLOTS as usize * 8;
                            e.fillBuffer_range_value(
                                results,
                                NSRange {
                                    location: *first as usize * stride,
                                    length: (end - *first) as usize * stride,
                                },
                                0,
                            );
                        },
                    }
                    retain_query_pool(&mut self.scratch.keep, pool);
                }
                Cmd::BeginQuery { pool, query, flags } => {
                    if pool.query_type == VK_QUERY_TYPE_OCCLUSION {
                        if let Some((chunk_idx, _, local)) = pool.occlusion_chunk(*query) {
                            let key = (Arc::as_ptr(pool) as usize, chunk_idx);
                            if self.active_vis_chunk == Some(key) {
                                if let ActiveEncoder::Render(ref e, _, _) = self.enc {
                                    let mode = if flags & VK_QUERY_CONTROL_PRECISE_BIT != 0 {
                                        MTLVisibilityResultMode::Counting
                                    } else {
                                        MTLVisibilityResultMode::Boolean
                                    };
                                    unsafe {
                                        e.setVisibilityResultMode_offset(mode, local as usize * 8);
                                    }
                                }
                            } else {
                                log::warn!(
                                    target: "vulkan",
                                    "vkCmdBeginQuery occlusion query {query} targets a different visibility chunk than the active render pass"
                                );
                            }
                        }
                        retain_query_pool(&mut self.scratch.keep, pool);
                    } else if pool.query_type == VK_QUERY_TYPE_PIPELINE_STATISTICS
                        && *query < pool.count
                    {
                        self.active_pstats = Some((Arc::clone(pool), *query));
                        retain_query_pool(&mut self.scratch.keep, pool);
                    }
                }
                Cmd::EndQuery { pool, query } => {
                    if pool.query_type == VK_QUERY_TYPE_OCCLUSION {
                        if let ActiveEncoder::Render(ref e, _, _) = self.enc {
                            unsafe {
                                e.setVisibilityResultMode_offset(
                                    MTLVisibilityResultMode::Disabled,
                                    0,
                                );
                            }
                        }
                        self.pending_avail.push((Arc::clone(pool), *query));
                        retain_query_pool(&mut self.scratch.keep, pool);
                    } else if pool.query_type == VK_QUERY_TYPE_PIPELINE_STATISTICS
                        && *query < pool.count
                    {
                        if self
                            .active_pstats
                            .as_ref()
                            .is_some_and(|(p, q)| Arc::ptr_eq(p, pool) && *q == *query)
                        {
                            self.active_pstats = None;
                        }
                        self.pending_avail.push((Arc::clone(pool), *query));
                        retain_query_pool(&mut self.scratch.keep, pool);
                        if !matches!(self.enc, ActiveEncoder::Render(..)) {
                            self.end_encoder();
                            self.flush_pending_queries()?;
                        }
                    }
                }
                Cmd::WriteTimestamp { pool, query, stage } => {
                    let Some((heap, local, _, _)) = pool.timestamp_slot(*query) else {
                        continue;
                    };
                    let heap = heap.clone();
                    if let ActiveEncoder::Render(ref e, _, _) = self.enc {
                        if self.render_ts_count >= 4 {
                            log::warn!(
                                target: "vulkan",
                                "more than 4 timestamps in one render pass may be dropped on Apple AGX"
                            );
                        }
                        let mtl_stage = if stage & (0x0000_0080 | 0x0000_0100 | 0x0000_0200 | 0x0000_0400 | 0x0000_2000) != 0 {
                            MTLRenderStages::Fragment
                        } else {
                            MTLRenderStages::Vertex
                        };
                        unsafe {
                            e.writeTimestampWithGranularity_afterStage_intoHeap_atIndex(
                                MTL4TimestampGranularity::Precise,
                                mtl_stage,
                                &heap,
                                local,
                            );
                        }
                        self.render_ts_count += 1;
                        self.encoder_had_ts = true;
                        self.pending_ts_resolves.push((Arc::clone(pool), *query));
                        self.pending_avail.push((Arc::clone(pool), *query));
                    } else {
                        // Outside a render pass (or inside compute), close the encoder first so
                        // Apple AGX never drops timestamps in empty encoders or past 4/encoder.
                        self.end_encoder();
                        unsafe {
                            self.cb.writeTimestampIntoHeap_atIndex(&heap, local);
                        }
                        self.pending_ts_resolves.push((Arc::clone(pool), *query));
                        self.pending_avail.push((Arc::clone(pool), *query));
                        self.flush_pending_queries()?;
                    }
                    retain_query_pool(&mut self.scratch.keep, pool);
                }
                Cmd::CopyQueryPoolResults {
                    pool,
                    first,
                    count,
                    dst,
                    dst_offset,
                    stride,
                    flags,
                } => {
                    if *count == 0 {
                        continue;
                    }
                    self.end_encoder();
                    self.flush_pending_queries()?;
                    self.end_encoder();
                    self.ensure_compute()?;
                    let db = dst.binding().ok_or("unbound copyQueryPoolResults dst buffer")?;
                    let is_64 = flags & VK_QUERY_RESULT_64_BIT != 0;
                    let with_avail = flags & VK_QUERY_RESULT_WITH_AVAILABILITY_BIT != 0;
                    let elem = if is_64 { 8usize } else { 4usize };
                    let val_count = pool.values_per_query();
                    let step = if *stride == 0 {
                        (elem * (val_count + usize::from(with_avail))) as u64
                    } else {
                        *stride
                    };
                    let ActiveEncoder::Compute(ref e) = self.enc else {
                        unreachable!();
                    };
                    for i in 0..*count {
                        let q = *first + i;
                        if q >= pool.count {
                            break;
                        }
                        let d_off = (db.offset + *dst_offset + i as u64 * step) as usize;
                        match &pool.backing {
                            QueryBacking::PipelineStatistics { mask, results } => {
                                let base_off = q as usize * PIPELINE_STAT_SLOTS as usize * 8;
                                let mut out_idx = 0usize;
                                for bit in 0..PIPELINE_STAT_SLOTS {
                                    if (mask & (1 << bit)) != 0 {
                                        unsafe {
                                            e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                                                results,
                                                base_off + bit as usize * 8,
                                                &db.mtl,
                                                d_off + out_idx * elem,
                                                elem,
                                            );
                                        }
                                        out_idx += 1;
                                    }
                                }
                            }
                            _ => {
                                let Some((src_buf, src_off)) = pool.result_buffer_and_offset(q)
                                else {
                                    break;
                                };
                                unsafe {
                                    e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                                        src_buf, src_off, &db.mtl, d_off, elem,
                                    );
                                }
                            }
                        }
                        if with_avail {
                            unsafe {
                                e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                                    &pool.availability,
                                    q as usize * 8,
                                    &db.mtl,
                                    d_off + val_count * elem,
                                    elem,
                                );
                            }
                        }
                    }
                    retain_query_pool(&mut self.scratch.keep, pool);
                    self.scratch.keep.buffers.push(Arc::clone(dst));
                }
                Cmd::BuildAccelerationStructures(builds) => {
                    for b in builds {
                        let (desc, scratch_len) = match raytracing::prepare_build(
                            self.dev,
                            b,
                            |len| self.scratch.alloc_zeroed(len),
                        )? {
                            PreparedBuild::Blas { desc, scratch_len } => (desc, scratch_len),
                            PreparedBuild::Tlas(prep) => {
                                if prep.chunks.is_empty() {
                                    let params = RtInstancesParams {
                                        src: 0,
                                        dst: 0,
                                        header: prep.header_addr,
                                        tlas_id: prep.tlas_id,
                                        null_blas_id: prep.null_blas_id,
                                        dst_offset: 0,
                                        count: 0,
                                        init_header: 1,
                                        pointers: 0,
                                    };
                                    self.dispatch_util_1d(
                                        "vk_rt_instances",
                                        struct_bytes(&params),
                                        1,
                                    )?;
                                } else {
                                    for (ci, ch) in prep.chunks.iter().enumerate() {
                                        let params = RtInstancesParams {
                                            src: ch.src_addr,
                                            dst: prep.dst_instances_addr,
                                            header: prep.header_addr,
                                            tlas_id: prep.tlas_id,
                                            null_blas_id: prep.null_blas_id,
                                            dst_offset: ch.dst_offset,
                                            count: ch.count,
                                            init_header: u32::from(ci == 0),
                                            pointers: u32::from(ch.array_of_pointers),
                                        };
                                        self.dispatch_util_1d(
                                            "vk_rt_instances",
                                            struct_bytes(&params),
                                            ch.count,
                                        )?;
                                    }
                                }
                                let ActiveEncoder::Compute(ref e) = self.enc else {
                                    unreachable!();
                                };
                                e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                                    MTLStages::Dispatch,
                                    MTLStages::AccelerationStructure | MTLStages::Dispatch,
                                    MTL4VisibilityOptions::Device,
                                );
                                (prep.desc, prep.scratch_len)
                            }
                        };
                        self.scratch.keep.buffers.extend(b.buffers.iter().cloned());
                        self.ensure_compute()?;
                        let ActiveEncoder::Compute(ref e) = self.enc else {
                            unreachable!();
                        };
                        let srange = MTL4BufferRange {
                            bufferAddress: b.scratch_addr,
                            length: scratch_len,
                        };
                        if b.mode == VK_BUILD_ACCELERATION_STRUCTURE_MODE_UPDATE_KHR {
                            if let Some(ref src) = b.src {
                                unsafe {
                                    e.refitAccelerationStructure_descriptor_destination_scratchBuffer(
                                        &src.mtl,
                                        &desc,
                                        Some(&b.dst.mtl),
                                        srange,
                                    );
                                }
                            } else {
                                unsafe {
                                    e.buildAccelerationStructure_descriptor_scratchBuffer(
                                        &b.dst.mtl, &desc, srange,
                                    );
                                }
                            }
                        } else {
                            unsafe {
                                e.buildAccelerationStructure_descriptor_scratchBuffer(
                                    &b.dst.mtl, &desc, srange,
                                );
                            }
                        }
                        self.scratch.keep.accel_structs.push(Arc::clone(&b.dst));
                        if let Some(ref s) = b.src {
                            self.scratch.keep.accel_structs.push(Arc::clone(s));
                        }
                        self.end_encoder();
                    }
                }
                Cmd::CopyAccelerationStructure { src, dst, compact } => {
                    self.ensure_compute()?;
                    let ActiveEncoder::Compute(ref e) = self.enc else {
                        unreachable!();
                    };
                    if *compact {
                        unsafe {
                            e.copyAndCompactAccelerationStructure_toAccelerationStructure(
                                &src.mtl, &dst.mtl,
                            );
                        }
                    } else {
                        unsafe {
                            e.copyAccelerationStructure_toAccelerationStructure(&src.mtl, &dst.mtl);
                        }
                    }
                    self.scratch.keep.accel_structs.push(Arc::clone(src));
                    self.scratch.keep.accel_structs.push(Arc::clone(dst));
                    self.end_encoder();
                }
                Cmd::WriteAccelerationStructuresProperties {
                    sources,
                    query_type,
                    pool,
                    first_query,
                } => {
                    if *query_type != VK_QUERY_TYPE_ACCELERATION_STRUCTURE_COMPACTED_SIZE_KHR {
                        return Err(format!(
                            "unsupported acceleration structure query type {query_type}"
                        ));
                    }
                    self.ensure_compute()?;
                    let ActiveEncoder::Compute(ref e) = self.enc else {
                        unreachable!();
                    };
                    for (i, src) in sources.iter().enumerate() {
                        let q = *first_query + i as u32;
                        let Some((buf, off)) = pool.result_buffer_and_offset(q) else {
                            break;
                        };
                        unsafe {
                            e.writeCompactedAccelerationStructureSize_toBuffer(
                                &src.mtl,
                                MTL4BufferRange {
                                    bufferAddress: buf.gpuAddress().wrapping_add(off as u64),
                                    length: 8,
                                },
                            );
                        }
                        self.pending_avail.push((Arc::clone(pool), q));
                        self.scratch.keep.accel_structs.push(Arc::clone(src));
                    }
                    retain_query_pool(&mut self.scratch.keep, pool);
                    self.end_encoder();
                    self.flush_pending_queries()?;
                }
                Cmd::FillBuffer {
                    dst,
                    offset,
                    size,
                    data,
                } => {
                    let db = dst.binding().ok_or("unbound fill dst buffer")?;
                    let len = if *size == VK_WHOLE_SIZE {
                        dst.size.saturating_sub(*offset)
                    } else {
                        (*size).min(dst.size.saturating_sub(*offset))
                    } as usize;
                    if len == 0 {
                        continue;
                    }
                    let bytes = data.to_le_bytes();
                    if bytes[0] == bytes[1] && bytes[1] == bytes[2] && bytes[2] == bytes[3] {
                        self.ensure_compute()?;
                        let ActiveEncoder::Compute(ref e) = self.enc else {
                            unreachable!();
                        };
                        unsafe {
                            e.fillBuffer_range_value(
                                &db.mtl,
                                NSRange {
                                    location: (db.offset + *offset) as usize,
                                    length: len,
                                },
                                bytes[0],
                            );
                        }
                    } else {
                        let mut fill = vec![0u8; len];
                        for chunk in fill.chunks_exact_mut(4) {
                            chunk.copy_from_slice(&bytes);
                        }
                        let (sbuf, soff) = self.scratch.alloc_bytes(&fill)?;
                        self.ensure_compute()?;
                        let ActiveEncoder::Compute(ref e) = self.enc else {
                            unreachable!();
                        };
                        unsafe {
                            e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                                &sbuf,
                                soff,
                                &db.mtl,
                                (db.offset + *offset) as usize,
                                len,
                            );
                        }
                    }
                    self.scratch.keep.buffers.push(Arc::clone(dst));
                }
                Cmd::UpdateBuffer { dst, offset, data } => {
                    if data.is_empty() {
                        continue;
                    }
                    let db = dst.binding().ok_or("unbound update dst buffer")?;
                    let (sbuf, soff) = self.scratch.alloc_bytes(data)?;
                    self.ensure_compute()?;
                    let ActiveEncoder::Compute(ref e) = self.enc else {
                        unreachable!();
                    };
                    unsafe {
                        e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                            &sbuf,
                            soff,
                            &db.mtl,
                            (db.offset + *offset) as usize,
                            data.len(),
                        );
                    }
                    self.scratch.keep.buffers.push(Arc::clone(dst));
                }
                Cmd::ClearColorImage {
                    image,
                    clear,
                    ranges,
                } => {
                    self.end_encoder();
                    let tex = image.mtl().ok_or("unbound clear color image")?;
                    for r in ranges {
                        let levels = if r.level_count == VK_REMAINING_MIP_LEVELS {
                            image.mip_levels.saturating_sub(r.base_mip_level)
                        } else {
                            r.level_count
                        };
                        let layers = if r.layer_count == VK_REMAINING_ARRAY_LAYERS {
                            image.array_layers.saturating_sub(r.base_array_layer)
                        } else {
                            r.layer_count
                        };
                        for mip in r.base_mip_level..r.base_mip_level + levels {
                            for layer in r.base_array_layer..r.base_array_layer + layers {
                                let pass = MTL4RenderPassDescriptor::new();
                                let ca = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
                                ca.setTexture(Some(tex));
                                ca.setLevel(mip as usize);
                                ca.setSlice(layer as usize);
                                ca.setLoadAction(MTLLoadAction::Clear);
                                ca.setStoreAction(MTLStoreAction::Store);
                                ca.setClearColor(MTLClearColor {
                                    red: clear[0] as f64,
                                    green: clear[1] as f64,
                                    blue: clear[2] as f64,
                                    alpha: clear[3] as f64,
                                });
                                if let Some(re) = self.cb.renderCommandEncoderWithDescriptor(&pass) {
                                    re.endEncoding();
                                }
                            }
                        }
                    }
                    self.pending_queue_barrier = true;
                    self.scratch.keep.images.push(Arc::clone(image));
                }
                Cmd::ClearDepthStencilImage {
                    image,
                    depth,
                    stencil,
                    ranges,
                } => {
                    self.end_encoder();
                    let tex = image.mtl().ok_or("unbound clear ds image")?;
                    for r in ranges {
                        let levels = if r.level_count == VK_REMAINING_MIP_LEVELS {
                            image.mip_levels.saturating_sub(r.base_mip_level)
                        } else {
                            r.level_count
                        };
                        let layers = if r.layer_count == VK_REMAINING_ARRAY_LAYERS {
                            image.array_layers.saturating_sub(r.base_array_layer)
                        } else {
                            r.layer_count
                        };
                        for mip in r.base_mip_level..r.base_mip_level + levels {
                            for layer in r.base_array_layer..r.base_array_layer + layers {
                                let pass = MTL4RenderPassDescriptor::new();
                                if r.aspect_mask & VK_IMAGE_ASPECT_DEPTH_BIT != 0
                                    && vk_is_depth_format(image.format)
                                {
                                    let da = pass.depthAttachment();
                                    da.setTexture(Some(tex));
                                    da.setLevel(mip as usize);
                                    da.setSlice(layer as usize);
                                    da.setLoadAction(MTLLoadAction::Clear);
                                    da.setStoreAction(MTLStoreAction::Store);
                                    da.setClearDepth(*depth as f64);
                                }
                                if r.aspect_mask & VK_IMAGE_ASPECT_STENCIL_BIT != 0
                                    && vk_is_stencil_format(image.format)
                                {
                                    let sa = pass.stencilAttachment();
                                    sa.setTexture(Some(tex));
                                    sa.setLevel(mip as usize);
                                    sa.setSlice(layer as usize);
                                    sa.setLoadAction(MTLLoadAction::Clear);
                                    sa.setStoreAction(MTLStoreAction::Store);
                                    sa.setClearStencil(*stencil);
                                }
                                if let Some(re) = self.cb.renderCommandEncoderWithDescriptor(&pass) {
                                    re.endEncoding();
                                }
                            }
                        }
                    }
                    self.pending_queue_barrier = true;
                    self.scratch.keep.images.push(Arc::clone(image));
                }
                Cmd::Barrier => {
                    self.resolved_ycbcr.clear();
                    match &self.enc {
                    ActiveEncoder::Compute(e) => {
                        e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                            COMPUTE_STAGES,
                            COMPUTE_STAGES,
                            MTL4VisibilityOptions::Device,
                        );
                    }
                    ActiveEncoder::Render(e, _, _) => {
                        e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                            RENDER_STAGES,
                            RENDER_STAGES,
                            MTL4VisibilityOptions::Device,
                        );
                    }
                    ActiveEncoder::None => {
                        self.pending_queue_barrier = true;
                    }
                }
                }
                Cmd::SetEvent(ev) => ev.set(),
                Cmd::ResetEvent(ev) => ev.reset(),
                Cmd::ExecuteCommands(lists) => {
                    for sub in lists {
                        self.exec_list(sub)?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn blit_option_for_aspect(aspect: u32, format: u32) -> MTLBlitOption {
    if vk_is_depth_format(format) && vk_is_stencil_format(format) {
        if aspect == VK_IMAGE_ASPECT_DEPTH_BIT {
            return MTLBlitOption::DepthFromDepthStencil;
        }
        if aspect == VK_IMAGE_ASPECT_STENCIL_BIT {
            return MTLBlitOption::StencilFromDepthStencil;
        }
    }
    MTLBlitOption::None
}

pub fn replay_into_metal(
    dev: &'static Device,
    cb: &mut Retained<ProtocolObject<dyn MTL4CommandBuffer>>,
    batches: &[Vec<Cmd>],
    keep: &mut SubmissionKeepAlive,
    bridge: &mut dyn Mtl3Bridge,
) -> Result<(), String> {
    let mut enc = Encoder {
        dev,
        cb,
        bridge,
        scratch: UploadScratch::new(dev, keep),
        enc: ActiveEncoder::None,
        pending_queue_barrier: true,
        compute_pipe: None,
        graphics_pipe: None,
        ray_tracing_pipe: None,
        compute_desc: DescriptorBindState::default(),
        graphics_desc: DescriptorBindState::default(),
        ray_tracing_desc: DescriptorBindState::default(),
        push_constants: [0u8; 4096],
        vertex_buffers: HashMap::new(),
        index_buffer: None,
        dyn_state: DynamicState::default(),
        active_rp: None,
        saved_render: None,
        paused_render: false,
        has_depth_att: false,
        has_stencil_att: false,
        active_vis_chunk: None,
        active_pstats: None,
        encoder_had_ts: false,
        render_ts_count: 0,
        pending_ts_resolves: Vec::new(),
        pending_pstat_ops: Vec::new(),
        pending_avail: Vec::new(),
        resolved_ycbcr: HashSet::new(),
    };
    let res = (|| {
        for batch in batches {
            enc.exec_list(batch)?;
            enc.end_encoder();
            enc.flush_pending_queries()?;
            enc.end_encoder();
        }
        Ok(())
    })();
    enc.end_encoder();
    if let Some(rset) = enc.scratch.finish() {
        cb.useResidencySet(&rset);
        keep.residency = Some(rset);
    }
    res
}
