//! Vulkan command pools, CPU-recorded command buffers, and Metal 4 replay encoder.
//!
//! Recording commands into a lightweight `Vec<Cmd>` decouples Vulkan's arbitrary
//! bind/state order, reusable command buffers, secondary execution, and mixed
//! render/compute/copy passes from Metal 4 encoder lifetimes. At `vkQueueSubmit`,
//! [`replay_into_metal`] lowers the stream cleanly into one `MTL4CommandBuffer`
//! with a single shared bump-allocated scratch buffer for push constants, runtime
//! array size tables, and `vkCmdUpdateBuffer`.

use crate::blit::{self, BlitParams, SampleKind, SrcDim};
use crate::descriptor::{DescriptorValue, VkDescriptorSetObj};
use crate::format::*;
use crate::pipeline::{
    ComputePipelineData, DepthStencilCfg, GraphicsPipelineData, GraphicsRasterState,
    MeshPipelineData, VkFramebufferObj, VkPipelineObj, VkRenderPassObj,
};
use crate::query::{QueryBacking, VkQueryPoolObj};
use crate::raytracing::{self, RecordedAsBuild, VkAccelerationStructureObj};
use crate::resource::{VkBufferObj, VkImageObj, VkImageViewObj, VkSamplerObj};
use crate::sync::VkEventObj;
use crate::vk::*;
use dxil_metal::spirv_metal::extensions::arrays;
use dxil_metal::spirv_metal::vulkan::{self as vk_shader, ResourceKind, StageMetadata};
use metal_core::Device;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSRange;
use objc2_metal::*;
use std::collections::{BTreeSet, HashMap};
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

struct Encoder<'a> {
    dev: &'static Device,
    cb: &'a ProtocolObject<dyn MTL4CommandBuffer>,
    scratch: UploadScratch<'a>,
    enc: ActiveEncoder,
    pending_queue_barrier: bool,
    compute_pipe: Option<Arc<VkPipelineObj>>,
    graphics_pipe: Option<Arc<VkPipelineObj>>,
    compute_desc: DescriptorBindState,
    graphics_desc: DescriptorBindState,
    push_constants: [u8; 4096],
    vertex_buffers: HashMap<u32, (Arc<VkBufferObj>, u64)>,
    index_buffer: Option<(Arc<VkBufferObj>, u64, u32)>,
    dyn_state: DynamicState,
    active_rp: Option<ActiveRenderPass>,
    has_depth_att: bool,
    has_stencil_att: bool,
    active_vis_chunk: Option<(usize, usize)>,
    encoder_had_ts: bool,
    render_ts_count: u32,
    pending_ts_resolves: Vec<(Arc<VkQueryPoolObj>, u32)>,
    pending_avail: Vec<(Arc<VkQueryPoolObj>, u32)>,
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

impl<'a> Encoder<'a> {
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

    fn flush_pending_queries(&mut self) -> Result<(), String> {
        if self.pending_ts_resolves.is_empty() && self.pending_avail.is_empty() {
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

    fn open_render_subpass(
        &mut self,
        rp: &VkRenderPassObj,
        fb: &VkFramebufferObj,
        subpass_idx: usize,
        clears: &[ClearVal],
        occ: Option<(Arc<VkQueryPoolObj>, u32)>,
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
            let is_first = subpass_idx == 0;
            ca.setLoadAction(if is_first {
                vk_load_op(desc.load_op)
            } else {
                MTLLoadAction::Load
            });
            let resolve_idx = sp.resolve_attachments.get(i).copied().unwrap_or(VK_ATTACHMENT_UNUSED);
            if resolve_idx != VK_ATTACHMENT_UNUSED {
                if let Some(rview) = fb.attachments.get(resolve_idx as usize) {
                    self.scratch.keep.views.push(Arc::clone(rview));
                    ca.setResolveTexture(Some(&rview.texture));
                    ca.setStoreAction(if desc.store_op == 0 {
                        MTLStoreAction::StoreAndMultisampleResolve
                    } else {
                        MTLStoreAction::MultisampleResolve
                    });
                } else {
                    ca.setStoreAction(vk_store_op(desc.store_op));
                }
            } else {
                ca.setStoreAction(if subpass_idx + 1 < rp.subpasses.len() {
                    MTLStoreAction::Store
                } else {
                    vk_store_op(desc.store_op)
                });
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
                let is_first = subpass_idx == 0;
                if vk_is_depth_format(desc.format) {
                    self.has_depth_att = true;
                    let da = pass.depthAttachment();
                    da.setTexture(Some(&view.texture));
                    da.setLoadAction(if is_first {
                        vk_load_op(desc.load_op)
                    } else {
                        MTLLoadAction::Load
                    });
                    da.setStoreAction(vk_store_op(desc.store_op));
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
                    sa.setStoreAction(vk_store_op(desc.stencil_store_op));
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

    fn open_dynamic_rendering(
        &mut self,
        render_area: VkRect2D,
        layer_count: u32,
        colors: &[DynAttachment],
        depth: Option<&DynAttachment>,
        stencil: Option<&DynAttachment>,
        occ: Option<(Arc<VkQueryPoolObj>, u32)>,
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
            ca.setLoadAction(vk_load_op(c.load_op));
            if let Some(rv) = &c.resolve_view {
                self.scratch.keep.views.push(Arc::clone(rv));
                ca.setResolveTexture(Some(&rv.texture));
                ca.setStoreAction(if c.store_op == 0 {
                    MTLStoreAction::StoreAndMultisampleResolve
                } else {
                    MTLStoreAction::MultisampleResolve
                });
            } else {
                ca.setStoreAction(vk_store_op(c.store_op));
            }
            if c.load_op == 1 {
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
                da.setLoadAction(vk_load_op(d.load_op));
                da.setStoreAction(vk_store_op(d.store_op));
                if d.load_op == 1 {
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
                sa.setLoadAction(vk_load_op(s.load_op));
                sa.setStoreAction(vk_store_op(s.store_op));
                if s.load_op == 1 {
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
                    let bs = desc_state.sets.get(&set_idx).ok_or_else(|| {
                        format!("descriptor array missing bound set {set_idx}")
                    })?;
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
                                let bound = buffer.binding().ok_or(
                                    "unbound VkBuffer referenced in descriptor array",
                                )?;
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
                da.snapshot(&self.dev.dev, &bindings)
                    .map_err(|e| format!("descriptor array snapshot: {e}"))?
            };
            snapshot
                .write_sizes(&mut sizes)
                .map_err(|e| format!("descriptor array sizes: {e}"))?;
            let rset = self.scratch.ensure_residency()?;
            snapshot.add_residency(rset);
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
        if !self.apply_raster_state(&g.pso, &g.raster)? {
            return Ok(None);
        }
        let vs_table = self.build_argument_table(&g.vs_meta, false, &g.vertex_slots)?;
        let fs_table = g
            .fs_meta
            .as_ref()
            .map(|m| self.build_argument_table(m, false, &[]))
            .transpose()?;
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
        let Some(pipe_arc) = self.graphics_pipe.clone() else {
            return Err("drawMeshTasks without bound graphics pipeline".into());
        };
        let VkPipelineObj::Mesh(ref m) = *pipe_arc else {
            return Err("bound pipeline is not a mesh pipeline".into());
        };
        let m: &MeshPipelineData = m;
        if !self.apply_raster_state(&m.pso, &m.raster)? {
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

    fn prepare_dispatch(&mut self) -> Result<(Arc<VkPipelineObj>, MTLSize), String> {
        let Some(pipe_arc) = self.compute_pipe.clone() else {
            return Err("dispatch without bound compute pipeline".into());
        };
        let VkPipelineObj::Compute(ref c) = *pipe_arc else {
            return Err("bound pipeline is not compute".into());
        };
        let c: &ComputePipelineData = c;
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
                } => {
                    if *bind_point == VK_PIPELINE_BIND_POINT_COMPUTE {
                        self.compute_pipe = Some(Arc::clone(pipeline));
                    } else {
                        self.graphics_pipe = Some(Arc::clone(pipeline));
                    }
                }
                Cmd::BindDescriptorSets {
                    bind_point,
                    first_set,
                    sets,
                    dynamic_offsets,
                } => {
                    let target = if *bind_point == VK_PIPELINE_BIND_POINT_COMPUTE {
                        &mut self.compute_desc
                    } else {
                        &mut self.graphics_desc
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
                    self.open_render_subpass(render_pass, framebuffer, 0, clears, occ)?;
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
                        self.open_render_subpass(
                            &arp.render_pass,
                            &arp.framebuffer,
                            arp.subpass,
                            &arp.clears,
                            occ,
                        )?;
                        self.active_rp = Some(arp);
                    }
                }
                Cmd::EndRenderPass => {
                    self.end_encoder();
                    self.flush_pending_queries()?;
                    self.active_rp = None;
                }
                Cmd::BeginRendering {
                    render_area,
                    layer_count,
                    colors,
                    depth,
                    stencil,
                } => {
                    let occ = find_first_occlusion_query(&cmds[cmd_idx + 1..], false);
                    self.open_dynamic_rendering(
                        *render_area,
                        *layer_count,
                        colors,
                        depth.as_ref(),
                        stencil.as_ref(),
                        occ,
                    )?;
                }
                Cmd::EndRendering => {
                    self.end_encoder();
                    self.flush_pending_queries()?;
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
                    let cb = count_buffer
                        .binding()
                        .ok_or("unbound indirect count buffer")?;
                    if cb.mtl.storageMode() != MTLStorageMode::Shared {
                        return Err(
                            "vkCmdDrawMeshTasksIndirectCountEXT requires host-visible count buffer"
                                .into(),
                        );
                    }
                    let Some(end) = count_offset.checked_add(4) else {
                        return Err("indirect mesh count offset overflow".into());
                    };
                    if end > count_buffer.size {
                        return Err("indirect mesh count offset out of bounds".into());
                    }
                    let count = unsafe {
                        std::ptr::read_unaligned(
                            (cb.mtl.contents().as_ptr() as *const u8)
                                .add((cb.offset + *count_offset) as usize)
                                .cast::<u32>(),
                        )
                    }
                    .min(*max_draw_count);
                    if count == 0 {
                        continue;
                    }
                    if let Some((obj_t, mesh_t)) = self.prepare_mesh_draw()? {
                        let base = buffer.gpu_address().ok_or("unbound indirect mesh buffer")?;
                        let ActiveEncoder::Render(ref e, _, _) = self.enc else {
                            unreachable!();
                        };
                        for i in 0..count as u64 {
                            let addr = base.wrapping_add(*offset + i * (*stride as u64));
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
                    self.scratch.keep.buffers.push(Arc::clone(buffer));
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
                    let st = src.mtl().ok_or("unbound copy src image")?;
                    let dt = dst.mtl().ok_or("unbound copy dst image")?;
                    let ActiveEncoder::Compute(ref e) = self.enc else {
                        unreachable!();
                    };
                    for r in regions {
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
                                        x: r.src_offset.x.max(0) as usize,
                                        y: r.src_offset.y.max(0) as usize,
                                        z: r.src_offset.z.max(0) as usize,
                                    },
                                    MTLSize {
                                        width: r.extent.width as usize,
                                        height: r.extent.height as usize,
                                        depth: r.extent.depth as usize,
                                    },
                                    dt,
                                    (r.dst_subresource.base_array_layer + l) as usize,
                                    r.dst_subresource.mip_level as usize,
                                    MTLOrigin {
                                        x: r.dst_offset.x.max(0) as usize,
                                        y: r.dst_offset.y.max(0) as usize,
                                        z: r.dst_offset.z.max(0) as usize,
                                    },
                                );
                            }
                        }
                    }
                    self.scratch.keep.images.push(Arc::clone(src));
                    self.scratch.keep.images.push(Arc::clone(dst));
                }
                Cmd::CopyBufferToImage { src, dst, regions } => {
                    self.ensure_compute()?;
                    let sb = src.binding().ok_or("unbound copy src buffer")?;
                    let dt = dst.mtl().ok_or("unbound copy dst image")?;
                    let (bpb, bw, bh) = vk_format_block_info(dst.format)
                        .ok_or("unsupported format in copyBufferToImage")?;
                    let ActiveEncoder::Compute(ref e) = self.enc else {
                        unreachable!();
                    };
                    for r in regions {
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
                                        width: r.image_extent.width as usize,
                                        height: r.image_extent.height as usize,
                                        depth: r.image_extent.depth as usize,
                                    },
                                    dt,
                                    (r.image_subresource.base_array_layer + l) as usize,
                                    r.image_subresource.mip_level as usize,
                                    MTLOrigin {
                                        x: r.image_offset.x.max(0) as usize,
                                        y: r.image_offset.y.max(0) as usize,
                                        z: r.image_offset.z.max(0) as usize,
                                    },
                                    opts,
                                );
                            }
                        }
                    }
                    self.scratch.keep.buffers.push(Arc::clone(src));
                    self.scratch.keep.images.push(Arc::clone(dst));
                }
                Cmd::CopyImageToBuffer { src, dst, regions } => {
                    self.ensure_compute()?;
                    let st = src.mtl().ok_or("unbound copy src image")?;
                    let db = dst.binding().ok_or("unbound copy dst buffer")?;
                    let (bpb, bw, bh) = vk_format_block_info(src.format)
                        .ok_or("unsupported format in copyImageToBuffer")?;
                    let ActiveEncoder::Compute(ref e) = self.enc else {
                        unreachable!();
                    };
                    for r in regions {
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
                                        x: r.image_offset.x.max(0) as usize,
                                        y: r.image_offset.y.max(0) as usize,
                                        z: r.image_offset.z.max(0) as usize,
                                    },
                                    MTLSize {
                                        width: r.image_extent.width as usize,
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
                    let step = if *stride == 0 {
                        (elem * if with_avail { 2 } else { 1 }) as u64
                    } else {
                        *stride
                    };
                    let ActiveEncoder::Compute(ref e) = self.enc else {
                        unreachable!();
                    };
                    for i in 0..*count {
                        let q = *first + i;
                        let Some((src_buf, src_off)) = pool.result_buffer_and_offset(q) else {
                            break;
                        };
                        let d_off = (db.offset + *dst_offset + i as u64 * step) as usize;
                        unsafe {
                            e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                                src_buf, src_off, &db.mtl, d_off, elem,
                            );
                            if with_avail {
                                e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                                    &pool.availability,
                                    q as usize * 8,
                                    &db.mtl,
                                    d_off + elem,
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
                        let (desc, scratch_len) = raytracing::prepare_build(self.dev, b, |bytes| {
                            self.scratch.alloc_addr(bytes)
                        })?;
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
                Cmd::Barrier => match &self.enc {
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
                },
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
    cb: &ProtocolObject<dyn MTL4CommandBuffer>,
    batches: &[Vec<Cmd>],
    keep: &mut SubmissionKeepAlive,
) -> Result<(), String> {
    let mut enc = Encoder {
        dev,
        cb,
        scratch: UploadScratch::new(dev, keep),
        enc: ActiveEncoder::None,
        pending_queue_barrier: true,
        compute_pipe: None,
        graphics_pipe: None,
        compute_desc: DescriptorBindState::default(),
        graphics_desc: DescriptorBindState::default(),
        push_constants: [0u8; 4096],
        vertex_buffers: HashMap::new(),
        index_buffer: None,
        dyn_state: DynamicState::default(),
        active_rp: None,
        has_depth_att: false,
        has_stencil_att: false,
        active_vis_chunk: None,
        encoder_had_ts: false,
        render_ts_count: 0,
        pending_ts_resolves: Vec::new(),
        pending_avail: Vec::new(),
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
