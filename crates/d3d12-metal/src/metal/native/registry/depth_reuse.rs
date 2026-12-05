//! Keep late shader reads of a copied depth texture on the original storage.
//! An overlapping full clear can move only while no operation needs the new
//! placement. The submitted steps describe the physical order.
use super::{strict_native, MtlTexture, Pins, Range, RecordedResource, Resource};
use crate::{
    metal::{
        heap::MtlHeap,
        native::{GroupKind, Input, Plan, Step},
    },
    types::{dim, heap_type, resource_flags},
};
use dxil_metal::native_dxil::ResourceKind;
use objc2::{rc::Retained, Message};
use objc2_metal::{MTLPixelFormat, MTLResource, MTLStorageMode, MTLTexture, MTLTextureType};
use std::{ptr, sync::Arc};

// Private, opaque, single-subresource D32S8 only. Reject shared, cross-adapter
// and special heaps. The only heap flags allowed restrict resource classes.
pub(super) fn placement(r: &Resource) -> Option<(Range, &MtlHeap)> {
    let d = &r.desc;
    if !matches!(d.Format, 19 | 20)
        || d.Dimension != dim::TEXTURE2D
        || d.Layout != 0
        || d.Flags != resource_flags::ALLOW_DEPTH_STENCIL
        || d.DepthOrArraySize != 1
        || d.MipLevels != 1
        || d.SampleCount != 1
        || d.SampleQuality != 0
    {
        return None;
    }
    let owner = &r.native.as_ref()?.owner;
    let p = owner.placement.as_ref()?;
    let t = r.texture()?;
    if p.heap.desc.Properties.Type != heap_type::DEFAULT
        || p.heap.desc.Flags & !0x84 != 0
        || !Arc::ptr_eq(r.placed_in.as_ref()?, &p.heap)
        || owner.flags != d.Flags
        || !ptr::eq(r.allocation(), &*owner.allocation)
        || !ptr::eq(&*t.heap()?, &*p.heap.heap)
        || t.heapOffset() as u64 != p.span.0
        || t.allocatedSize() == 0
        || t.allocatedSize() as u64 > p.span.1.checked_sub(p.span.0)?
        || t.storageMode() != MTLStorageMode::Private
        || t.pixelFormat() != MTLPixelFormat::Depth32Float_Stencil8
        || t.textureType() != MTLTextureType::Type2D
        || t.width() as u64 != d.Width
        || t.height() as u32 != d.Height
        || t.arrayLength() != 1
        || t.mipmapLevelCount() != 1
        || t.sampleCount() != 1
    {
        return None;
    }
    Some((p.range(Arc::as_ptr(owner) as usize), &p.heap.heap))
}

pub(in crate::metal::native) struct DepthOrder {
    steps: usize,
    source: RecordedResource,
    copy: RecordedResource,
    state: State,
}

enum State {
    Copied {
        range: Range,
        size: (u64, u32),
    },
    Pending {
        checks: usize,
        inputs: usize,
        target: RecordedResource,
        pass: DepthPass,
    },
}

pub(in crate::metal) struct DepthPass {
    pub texture: Retained<MtlTexture>,
    pub depth: f32,
    pub stencil: Option<u8>,
}

pub(in crate::metal) struct DepthHandoff {
    source: RecordedResource,
    target: RecordedResource,
    copy: RecordedResource,
    depth: f32,
    stencil: Option<u8>,
}

impl Plan {
    /// Called only after encoding a direct whole-texture blit. Failed,
    /// partial, staged and predicated copies cannot create this evidence.
    pub(in crate::metal) fn copied_depth(&mut self, src: &Resource, dst: &Resource) {
        self.whole_depth_copy(src, dst);
        if src.desc.Format != 19 || src.desc != dst.desc || self.pending_depth() || !strict_native()
        {
            return;
        }
        let (Some((range, heap)), Some((copy, other))) = (placement(src), placement(dst)) else {
            return;
        };
        let [.., Step::Access(d), Step::Access(s)] = self.steps.as_slice() else {
            return;
        };
        let source = RecordedResource::capture(src);
        if range.heap == copy.heap
            || ptr::eq(heap, other)
            || !s.same_registration(&source)
            || !d.same_registration(&RecordedResource::capture(dst))
        {
            return;
        }
        self.depth_order = Some(Box::new(DepthOrder {
            steps: self.steps.len(),
            source,
            copy: RecordedResource::capture(dst),
            state: State::Copied {
                range,
                size: (src.desc.Width, src.desc.Height),
            },
        }));
    }

    pub(in crate::metal) fn pending_depth(&self) -> bool {
        self.depth_order
            .as_ref()
            .is_some_and(|d| matches!(d.state, State::Pending { .. }))
    }

    // A command without a complete native placement record must not be
    // mistaken for an empty interval between the copy and the physical clear.
    pub(in crate::metal) fn opaque_depth_work(&mut self) {
        self.depth.opaque = true;
        if self.pending_depth() {
            self.error.get_or_insert_with(|| {
                "cannot defer a placed depth clear across opaque work".into()
            });
        }
        self.depth_order = None;
    }

    pub(in crate::metal) fn defer_depth(
        &mut self,
        r: &Resource,
        depth: f32,
        stencil: Option<u8>,
    ) -> bool {
        let Some(order) = self.depth_order.as_mut() else {
            return false;
        };
        let State::Copied { range, size } = order.state else {
            return false;
        };
        if self.steps.len() != order.steps || size == (r.desc.Width, r.desc.Height) {
            return false;
        }
        let Some((next, _)) = placement(r) else {
            return false;
        };
        if range.heap != next.heap || range.lo != next.lo || range.owner == next.owner {
            return false;
        }
        // Never keep a movable Resource address for a deferred operation.
        // Retaining the Metal texture for encoding does not grant admission.
        r.mark_gpu_used();
        order.state = State::Pending {
            checks: self.checks.len(),
            inputs: self.inputs.len(),
            target: RecordedResource::capture(r),
            pass: DepthPass {
                texture: r.texture().unwrap().retain(),
                depth,
                stencil,
            },
        };
        true
    }

    /// All fixed operands are known now. Mutable descriptors still go through
    /// their ordinary validation at every submission. With the source active
    /// and no intervening grant, a real target read or write must conflict.
    pub(in crate::metal) fn take_depth_pass(&mut self) -> Result<DepthPass, String> {
        let order = self
            .depth_order
            .take()
            .ok_or("missing deferred depth clear")?;
        let State::Pending {
            checks,
            inputs,
            target,
            pass,
        } = order.state
        else {
            return Err("missing deferred depth clear".into());
        };
        let handoff = DepthHandoff {
            source: order.source,
            target,
            copy: order.copy,
            depth: pass.depth,
            stencil: pass.stencil,
        };
        let touches = |r: &RecordedResource| {
            r.same_registration(&handoff.source) || r.same_registration(&handoff.target)
        };
        if self.steps[order.steps..].iter().any(|s| match s {
            Step::Access(r) => touches(r),
            Step::Group(g) => !matches!(g.kind, GroupKind::Graphics { .. } | GroupKind::Compute),
            _ => true,
        }) || self.inputs[inputs..].iter().any(|i| {
            matches!(i, Input::Attachment { resource, accesses_storage: true, .. } if touches(resource))
        }) || self.checks[checks..].iter().any(|c| c.access.kind == ResourceKind::AccelerationStructure) {
            return Err("cannot defer a placed depth clear across a storage use, barrier or incomplete operation".into());
        }
        self.steps.push(Step::DepthHandoff(Box::new(handoff)));
        Ok(pass)
    }
}

impl DepthHandoff {
    pub(in crate::metal::native) fn admit(&self, keep: &mut Pins) -> Result<(), String> {
        let before = self
            .source
            .retain(keep)?
            .ok_or("missing depth copy placement")?;
        let after = self
            .target
            .retain(keep)?
            .ok_or("missing depth clear placement")?;
        if !keep.activity.sole_depth_source(before, after) {
            return Err("overlapping placed allocations without a matching aliasing barrier for the entire depth clear".into());
        }
        // Use the normal intersection, grant consumption and indexed replay
        // invalidation. No permission survives on the bytes the clear uses.
        keep.activity.barrier(Some(before), Some(after));
        self.target.access(keep)?;
        let copy = self
            .copy
            .retain(keep)?
            .ok_or("missing independent depth copy")?;
        keep.depth
            .replace(before, copy, after, self.depth, self.stencil.unwrap_or(0))?;
        let stencil = if self.stencil.is_none() {
            " Later reads of the replacement can observe zero in its invalidated, unspecified stencil plane."
        } else {
            ""
        };
        keep.handoff_warnings.push(format!(
            "missing D3D12 aliasing barrier after whole depth copy. Compatibility ordering deferred the full clear of overlapping opaque placements [{:#x}, {:#x}) and [{:#x}, {:#x}).{stencil}",
            before.lo, before.hi, after.lo, after.hi
        ));
        Ok(())
    }
}
