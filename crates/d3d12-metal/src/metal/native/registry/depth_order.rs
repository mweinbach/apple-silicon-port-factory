//! Encoders bracketing one read-only submission. Reconstruct only the
//! exact Clear/Store still proved to be the last use of the replacement.
use crate::metal::{device, queue::MtlCommandBuffer, resource::MtlTexture};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::*;

#[derive(Clone, Copy)]
pub(super) struct Values {
    pub depth: f32,
    pub stencil: u8,
}

pub(in crate::metal::native) struct Envelope {
    pub before: Retained<MtlCommandBuffer>,
    pub after: Retained<MtlCommandBuffer>,
    _allocator: Retained<ProtocolObject<dyn MTL4CommandAllocator>>,
}

// Immutable once recorded. Only retained for commit and GPU lifetime.
unsafe impl Send for Envelope {}

impl Envelope {
    pub(super) fn new(
        copy: &MtlTexture,
        src: &MtlTexture,
        target: &MtlTexture,
        values: Values,
    ) -> Result<Self, String> {
        let d = &device().ok_or("missing depth recovery device")?.dev;
        let allocator = d
            .newCommandAllocator()
            .ok_or("cannot allocate depth recovery commands")?;
        let before = d
            .newCommandBuffer()
            .ok_or("missing depth recovery prefix")?;
        let after = d
            .newCommandBuffer()
            .ok_or("missing depth recovery suffix")?;
        let visibility = MTL4VisibilityOptions::Device | MTL4VisibilityOptions::ResourceAlias;
        let all = MTLStages::All;

        before.beginCommandBufferWithAllocator(&allocator);
        let e = before
            .computeCommandEncoder()
            .ok_or("missing depth recovery blit encoder")?;
        e.barrierAfterQueueStages_beforeStages_visibilityOptions(all, all, visibility);
        unsafe { e.copyFromTexture_toTexture(copy, src) };
        e.barrierAfterStages_beforeQueueStages_visibilityOptions(all, all, visibility);
        e.endEncoding();
        before.endCommandBuffer();

        after.beginCommandBufferWithAllocator(&allocator);
        // Publish the entire preceding batch (including any tile stores
        // and temporal continuation) before touching the overlapping heap.
        let e = after
            .computeCommandEncoder()
            .ok_or("missing depth recovery ordering encoder")?;
        e.barrierAfterStages_beforeQueueStages_visibilityOptions(all, all, visibility);
        e.endEncoding();
        let rp = MTL4RenderPassDescriptor::new();
        let depth = rp.depthAttachment();
        depth.setTexture(Some(target));
        depth.setLoadAction(MTLLoadAction::Clear);
        depth.setStoreAction(MTLStoreAction::Store);
        depth.setClearDepth(f64::from(values.depth));
        let stencil = rp.stencilAttachment();
        stencil.setTexture(Some(target));
        stencil.setLoadAction(MTLLoadAction::Clear);
        stencil.setStoreAction(MTLStoreAction::Store);
        stencil.setClearStencil(u32::from(values.stencil));
        let e = after
            .renderCommandEncoderWithDescriptor(&rp)
            .ok_or("missing depth replacement encoder")?;
        e.endEncoding();
        // A subsequent encoder covers both tile stores, even though the
        // clear has no draw. Order all later access to either alias.
        let e = after
            .computeCommandEncoder()
            .ok_or("missing depth replacement ordering encoder")?;
        e.barrierAfterStages_beforeQueueStages_visibilityOptions(all, all, visibility);
        e.endEncoding();
        after.endCommandBuffer();
        Ok(Self {
            before,
            after,
            _allocator: allocator,
        })
    }
}

// With validation enabled Metal can defer a commit's feedback across a
// following queue wait. Never make that wait depend on feedback from its
// own commit. Issue a separate synchronization pass *after* the GPU-done
// signal. It has no resource accesses and supplies no execution evidence.
pub(in crate::metal::native) struct Boundary {
    pub cb: Retained<MtlCommandBuffer>,
    _allocator: Retained<ProtocolObject<dyn MTL4CommandAllocator>>,
}
unsafe impl Send for Boundary {}
impl Boundary {
    pub(super) fn new() -> Result<Self, String> {
        let d = &device().ok_or("missing depth ordering device")?.dev;
        let allocator = d
            .newCommandAllocator()
            .ok_or("missing depth ordering allocator")?;
        let cb = d
            .newCommandBuffer()
            .ok_or("missing depth ordering command buffer")?;
        cb.beginCommandBufferWithAllocator(&allocator);
        let e = cb
            .computeCommandEncoder()
            .ok_or("missing depth ordering encoder")?;
        e.barrierAfterStages_beforeQueueStages_visibilityOptions(
            MTLStages::All,
            MTLStages::All,
            MTL4VisibilityOptions::Device,
        );
        e.endEncoding();
        cb.endCommandBuffer();
        Ok(Self {
            cb,
            _allocator: allocator,
        })
    }
}
