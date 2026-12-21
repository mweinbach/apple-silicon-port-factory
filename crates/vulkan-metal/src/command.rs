//! Vulkan command pools, CPU-recorded command buffers, and Metal 4 replay encoder.
//!
//! Recording commands into a lightweight `Vec<Cmd>` decouples Vulkan's arbitrary
//! bind/state order, reusable command buffers, secondary execution, and mixed
//! render/compute/copy passes from Metal 4 encoder lifetimes. At `vkQueueSubmit`,
//! [`replay_into_metal`] lowers the stream cleanly into one `MTL4CommandBuffer`
//! with a single shared bump-allocated scratch buffer for push constants, runtime
//! array size tables, and `vkCmdUpdateBuffer`.

use crate::descriptor::{DescriptorValue, VkDescriptorSetObj};
use crate::format::*;
use crate::pipeline::{
    ComputePipelineData, DepthStencilCfg, GraphicsPipelineData, VkFramebufferObj, VkPipelineObj,
    VkRenderPassObj,
};
use crate::resource::{VkBufferObj, VkImageObj, VkImageViewObj, VkSamplerObj};
use crate::sync::VkEventObj;
use crate::vk::*;
use d3d12_metal::metal::Device;
use dxil_metal::spirv_metal::vulkan::{self as vk_shader, ResourceKind, StageMetadata};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSRange;
use objc2_metal::*;
use std::collections::HashMap;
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
    pub residency: Option<Retained<ProtocolObject<dyn MTLResidencySet>>>,
    pub tables: Vec<Retained<ProtocolObject<dyn MTL4ArgumentTable>>>,
    pub dss: Vec<Retained<ProtocolObject<dyn MTLDepthStencilState>>>,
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
            let rset = match &self.residency {
                Some(r) => r,
                None => {
                    let r = self
                        .dev
                        .dev
                        .newResidencySetWithDescriptor_error(&MTLResidencySetDescriptor::new())
                        .map_err(|e| format!("residency set: {e}"))?;
                    self.residency = Some(r);
                    self.residency.as_ref().unwrap()
                }
            };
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

#[derive(Default)]
struct DescriptorBindState {
    sets: HashMap<u32, HashMap<(u32, u32), DescriptorValue>>,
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
        }
    }
}

enum ActiveEncoder {
    None,
    Compute(Retained<ProtocolObject<dyn MTL4ComputeCommandEncoder>>),
    Render(Retained<ProtocolObject<dyn MTL4RenderCommandEncoder>>, u32, u32),
}

struct Encoder<'a> {
    dev: &'a Device,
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
}

const COMPUTE_STAGES: MTLStages = MTLStages::Dispatch.union(MTLStages::Blit);
const RENDER_STAGES: MTLStages = MTLStages::Vertex.union(MTLStages::Fragment);

impl<'a> Encoder<'a> {
    fn end_encoder(&mut self) {
        match std::mem::replace(&mut self.enc, ActiveEncoder::None) {
            ActiveEncoder::None => {}
            ActiveEncoder::Compute(e) => {
                e.endEncoding();
                self.pending_queue_barrier = true;
            }
            ActiveEncoder::Render(e, _, _) => {
                e.endEncoding();
                self.pending_queue_barrier = true;
            }
        }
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

    fn open_render_subpass(
        &mut self,
        rp: &VkRenderPassObj,
        fb: &VkFramebufferObj,
        subpass_idx: usize,
        clears: &[ClearVal],
    ) -> Result<(), String> {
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
    ) -> Result<(), String> {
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
                .and_then(|s| s.get(&(r.binding, 0)))
                .cloned();
            let dyn_off = desc_state
                .dynamic_offsets
                .get(&(r.set, r.binding))
                .copied()
                .unwrap_or(0);
            match (r.kind, val) {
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

    fn prepare_draw(&mut self) -> Result<Option<(MTLPrimitiveType, bool)>, String> {
        let Some(pipe_arc) = self.graphics_pipe.clone() else {
            return Err("draw without bound graphics pipeline".into());
        };
        let VkPipelineObj::Graphics(ref g) = *pipe_arc else {
            return Err("bound pipeline is not graphics".into());
        };
        let g: &GraphicsPipelineData = g;
        let discard = if g.dynamic_mask & DYN_RASTERIZER_DISCARD_ENABLE != 0 {
            self.dyn_state.rasterizer_discard.unwrap_or(g.rasterizer_discard)
        } else {
            g.rasterizer_discard
        };
        let cull = if g.dynamic_mask & DYN_CULL_MODE != 0 {
            self.dyn_state.cull_mode.unwrap_or(g.cull_mode)
        } else {
            g.cull_mode
        };
        if discard || (cull & 3) == 3 {
            return Ok(None);
        }
        let topology = if g.dynamic_mask & DYN_PRIMITIVE_TOPOLOGY != 0 {
            self.dyn_state.topology.unwrap_or(g.topology)
        } else {
            g.topology
        };
        let prim = vk_topology_to_mtl(topology)
            .ok_or_else(|| format!("unsupported primitive topology {topology}"))?;

        let (rt_w, rt_h) = match &self.enc {
            ActiveEncoder::Render(_, w, h) => (*w, *h),
            _ => return Err("draw outside active render pass".into()),
        };

        let vs_table = self.build_argument_table(&g.vs_meta, false, &g.vertex_slots)?;
        let fs_table = g
            .fs_meta
            .as_ref()
            .map(|m| self.build_argument_table(m, false, &[]))
            .transpose()?;

        let vp = if g.dynamic_mask & DYN_VIEWPORT != 0 {
            self.dyn_state.viewports.first().copied()
        } else {
            g.static_viewports.first().copied()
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

        let sc = if g.dynamic_mask & DYN_SCISSOR != 0 {
            self.dyn_state.scissors.first().copied()
        } else {
            g.static_scissors.first().copied()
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
        if sw == 0 || sh == 0 || mtl_vp.width <= 0.0 || mtl_vp.height <= 0.0 {
            return Ok(None);
        }

        let ff = if g.dynamic_mask & DYN_FRONT_FACE != 0 {
            self.dyn_state.front_face.unwrap_or(g.front_face)
        } else {
            g.front_face
        };
        let bias_en = if g.dynamic_mask & DYN_DEPTH_BIAS_ENABLE != 0 {
            self.dyn_state.depth_bias_enable.unwrap_or(g.depth_bias_enable)
        } else {
            g.depth_bias_enable
        };
        let (bias_c, bias_cl, bias_s) = if bias_en {
            if g.dynamic_mask & DYN_DEPTH_BIAS != 0 {
                self.dyn_state
                    .depth_bias
                    .unwrap_or((g.depth_bias_constant, g.depth_bias_clamp, g.depth_bias_slope))
            } else {
                (g.depth_bias_constant, g.depth_bias_clamp, g.depth_bias_slope)
            }
        } else {
            (0.0, 0.0, 0.0)
        };
        let bc = if g.dynamic_mask & DYN_BLEND_CONSTANTS != 0 {
            self.dyn_state.blend_constants.unwrap_or(g.blend_constants)
        } else {
            g.blend_constants
        };

        let dyn_ds_changed = (g.dynamic_mask
            & (DYN_DEPTH_TEST_ENABLE
                | DYN_DEPTH_WRITE_ENABLE
                | DYN_DEPTH_COMPARE_OP
                | DYN_STENCIL_TEST_ENABLE))
            != 0;
        let dss = if !self.has_depth_att && !self.has_stencil_att {
            None
        } else if dyn_ds_changed {
            let mut cfg: DepthStencilCfg = g.depth_stencil;
            if g.dynamic_mask & DYN_DEPTH_TEST_ENABLE != 0 {
                cfg.depth_test = self.dyn_state.depth_test.unwrap_or(cfg.depth_test);
            }
            if g.dynamic_mask & DYN_DEPTH_WRITE_ENABLE != 0 {
                cfg.depth_write = self.dyn_state.depth_write.unwrap_or(cfg.depth_write);
            }
            if g.dynamic_mask & DYN_DEPTH_COMPARE_OP != 0 {
                cfg.depth_compare = self.dyn_state.depth_compare.unwrap_or(cfg.depth_compare);
            }
            if g.dynamic_mask & DYN_STENCIL_TEST_ENABLE != 0 {
                cfg.stencil_test = self.dyn_state.stencil_test.unwrap_or(cfg.stencil_test);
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
        } else if !self.has_depth_att && (g.depth_stencil.depth_test || g.depth_stencil.depth_write)
            || !self.has_stencil_att && g.depth_stencil.stencil_test
        {
            let mut cfg = g.depth_stencil;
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
            g.dss.clone()
        };

        let st_front = if g.dynamic_mask & DYN_STENCIL_REFERENCE != 0 {
            self.dyn_state
                .stencil_ref_front
                .unwrap_or(g.depth_stencil.front.reference)
        } else {
            g.depth_stencil.front.reference
        };
        let st_back = if g.dynamic_mask & DYN_STENCIL_REFERENCE != 0 {
            self.dyn_state
                .stencil_ref_back
                .unwrap_or(g.depth_stencil.back.reference)
        } else {
            g.depth_stencil.back.reference
        };

        let ActiveEncoder::Render(ref e, _, _) = self.enc else {
            unreachable!();
        };
        e.setRenderPipelineState(&g.pso);
        e.setViewport(mtl_vp);
        e.setScissorRect(mtl_sc);
        e.setCullMode(vk_cull_mode(cull));
        e.setFrontFacingWinding(vk_front_face(ff));
        e.setDepthClipMode(if g.depth_clamp {
            MTLDepthClipMode::Clamp
        } else {
            MTLDepthClipMode::Clip
        });
        e.setTriangleFillMode(if g.polygon_mode == 1 {
            MTLTriangleFillMode::Lines
        } else {
            MTLTriangleFillMode::Fill
        });
        e.setDepthBias_slopeScale_clamp(bias_c, bias_s, bias_cl);
        e.setBlendColorRed_green_blue_alpha(bc[0], bc[1], bc[2], bc[3]);
        if let Some(ref d) = dss {
            e.setDepthStencilState(Some(d));
        }
        e.setStencilFrontReferenceValue_backReferenceValue(st_front, st_back);
        e.setArgumentTable_atStages(&vs_table, MTLRenderStages::Vertex);
        if let Some(ref ft) = fs_table {
            e.setArgumentTable_atStages(ft, MTLRenderStages::Fragment);
        }
        self.scratch.keep.pipelines.push(Arc::clone(&pipe_arc));
        Ok(Some((prim, true)))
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
        for cmd in cmds {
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
                        target.sets.insert(set_idx, snap);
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
                Cmd::BeginRenderPass {
                    render_pass,
                    framebuffer,
                    render_area,
                    clears,
                } => {
                    self.open_render_subpass(render_pass, framebuffer, 0, clears)?;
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
                        self.open_render_subpass(
                            &arp.render_pass,
                            &arp.framebuffer,
                            arp.subpass,
                            &arp.clears,
                        )?;
                        self.active_rp = Some(arp);
                    }
                }
                Cmd::EndRenderPass => {
                    self.end_encoder();
                    self.active_rp = None;
                }
                Cmd::BeginRendering {
                    render_area,
                    layer_count,
                    colors,
                    depth,
                    stencil,
                } => {
                    self.open_dynamic_rendering(
                        *render_area,
                        *layer_count,
                        colors,
                        depth.as_ref(),
                        stencil.as_ref(),
                    )?;
                }
                Cmd::EndRendering => {
                    self.end_encoder();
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
                Cmd::BlitImage { src, dst, regions } => {
                    // Direct copy when format and dimensions match; scaling/conversion blits
                    // require a fullscreen blit pipeline (logged honestly rather than faked).
                    let st = src.mtl().ok_or("unbound blit src image")?;
                    let dt = dst.mtl().ok_or("unbound blit dst image")?;
                    if st.pixelFormat() != dt.pixelFormat() {
                        log::warn!(
                            target: "vulkan",
                            "vkCmdBlitImage format conversion ({} -> {}) is not yet implemented",
                            src.format,
                            dst.format
                        );
                        continue;
                    }
                    self.ensure_compute()?;
                    let ActiveEncoder::Compute(ref e) = self.enc else {
                        unreachable!();
                    };
                    for r in regions {
                        let sw = (r.src_offsets[1].x - r.src_offsets[0].x).unsigned_abs();
                        let sh = (r.src_offsets[1].y - r.src_offsets[0].y).unsigned_abs();
                        let dw = (r.dst_offsets[1].x - r.dst_offsets[0].x).unsigned_abs();
                        let dh = (r.dst_offsets[1].y - r.dst_offsets[0].y).unsigned_abs();
                        if sw != dw || sh != dh || sw == 0 || sh == 0 {
                            log::warn!(
                                target: "vulkan",
                                "vkCmdBlitImage scaled blit ({sw}x{sh} -> {dw}x{dh}) is not yet implemented"
                            );
                            continue;
                        }
                        let sx = r.src_offsets[0].x.min(r.src_offsets[1].x).max(0) as usize;
                        let sy = r.src_offsets[0].y.min(r.src_offsets[1].y).max(0) as usize;
                        let dx = r.dst_offsets[0].x.min(r.dst_offsets[1].x).max(0) as usize;
                        let dy = r.dst_offsets[0].y.min(r.dst_offsets[1].y).max(0) as usize;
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
                                    MTLOrigin { x: sx, y: sy, z: 0 },
                                    MTLSize {
                                        width: sw as usize,
                                        height: sh as usize,
                                        depth: 1,
                                    },
                                    dt,
                                    (r.dst_subresource.base_array_layer + l) as usize,
                                    r.dst_subresource.mip_level as usize,
                                    MTLOrigin { x: dx, y: dy, z: 0 },
                                );
                            }
                        }
                    }
                    self.scratch.keep.images.push(Arc::clone(src));
                    self.scratch.keep.images.push(Arc::clone(dst));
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
    dev: &Device,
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
    };
    let res = (|| {
        for batch in batches {
            enc.exec_list(batch)?;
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
