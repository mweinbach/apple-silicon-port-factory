//! Private inputs of the optional fragment visibility kernel. An ordinary
//! indexed draw has no such input. The render encoder still consumes the
//! original indirect record and all of the original checked directories.
use super::{Arguments, Region};
use crate::metal::{
    device,
    native::{guarded, GroupKind, Plan, Step},
    resource::{mtl_tex_id, MtlTexture},
};
use dxil_metal::native_dxil::indexed::draw::visibility::{Snapshot, ADMITTED, TAG, UNSET, VERSION};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{
    MTLDevice, MTLPixelFormat, MTLStorageMode, MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};
use std::{mem::offset_of, sync::Arc};

/// Reuse at most one full depth surface per recording. The copy is ordered
/// after every earlier reader and before this draw. A recording can have
/// only one active queue claimant, including when the list is resubmitted.
pub(in crate::metal::native) struct Image(Retained<MtlTexture>);

// SAFETY: Immutable CPU ownership, never exposed to the guest, and each
// write belongs to the exclusively claimed and ordered command buffer.
unsafe impl Send for Image {}
unsafe impl Sync for Image {}

impl Drop for Image {
    fn drop(&mut self) {
        if let Some(device) = device() {
            device.remove_resident(ProtocolObject::from_ref(&*self.0));
        }
    }
}

impl Image {
    fn new(src: &MtlTexture) -> Option<Arc<Self>> {
        let device = device()?;
        let desc = MTLTextureDescriptor::new();
        desc.setPixelFormat(MTLPixelFormat::Depth32Float);
        unsafe {
            desc.setWidth(src.width());
            desc.setHeight(src.height());
        }
        desc.setStorageMode(MTLStorageMode::Private);
        desc.setUsage(MTLTextureUsage::ShaderRead);
        let copy = device.dev.newTextureWithDescriptor(&desc)?;
        if mtl_tex_id(&copy) == 0 {
            return None;
        }
        device.add_resident(ProtocolObject::from_ref(&*copy));
        Some(Arc::new(Self(copy)))
    }
}

pub(super) struct Input {
    image: Arc<Image>,
    record: Region,
}

impl Input {
    pub(super) fn publish(&self) -> Result<u64, String> {
        let snapshot = Snapshot {
            depth: mtl_tex_id(&self.image.0),
            decision: UNSET,
            version: VERSION,
        };
        // SAFETY: This admission attempt owns the whole reserved range.
        // Reset even a previously admitted decision on each queue retry.
        let target = self.record.ptr(0, size_of::<Snapshot>())?;
        unsafe { target.cast::<Snapshot>().write_unaligned(snapshot) };
        Ok(self.record.address() | TAG)
    }
}

struct Report(Arc<Arguments>);

impl guarded::Report for Report {
    fn check(&self) -> Result<(), String> {
        let input = self
            .0
            .visibility
            .as_ref()
            .ok_or("missing visibility input")?;
        let ptr = input.record.ptr(0, size_of::<Snapshot>())?;
        // SAFETY: Report checking follows GPU completion. The queue
        // retains both this range and the associated depth image.
        let value = unsafe { ptr.cast::<Snapshot>().read_unaligned() };
        if value.depth != mtl_tex_id(&input.image.0)
            || value.version != VERSION
            || !matches!(value.decision, ADMITTED | 1..=9)
        {
            return Err(format!(
                "invalid fragment visibility report {:#x}, version {:#x}",
                value.decision, value.version
            ));
        }
        use crate::metal::encstats::{self, c};
        encstats::inc(if value.decision == ADMITTED {
            &c::fragment_admitted
        } else {
            &c::fragment_declined
        });
        Ok(())
    }
}

impl Arguments {
    pub(super) fn publish_visibility(self: &Arc<Self>, keep: &mut super::Pins) {
        if self.visibility.is_some() {
            keep.reports.push(Box::new(Report(self.clone())));
        }
    }
}

impl Plan {
    /// Called only at a new, single-sample, read-only D32 equality pass.
    /// Refuse a stale root, another stage or a referenced recording.
    pub(in crate::metal) fn visibility_input(
        &mut self,
        root: u64,
        src: &MtlTexture,
    ) -> Option<(Retained<MtlTexture>, u64)> {
        let Step::Group(group) = self.steps.last_mut()? else {
            return None;
        };
        if !matches!(group.kind, GroupKind::Graphics { indexed: false, .. })
            || group.end != self.checks.len()
            || group.input_end != self.inputs.len()
        {
            return None;
        }
        let args = Arc::get_mut(group.draw.as_mut()?)?;
        if root == 0
            || args.buffer.address() != root
            || args.visibility.is_some()
            || args.filters.is_some()
        {
            return None;
        }
        if self.visibility_depth.is_none() {
            self.visibility_depth = Some(Image::new(src)?);
        }
        let image = self.visibility_depth.as_ref()?;
        if image.0.width() != src.width() || image.0.height() != src.height() {
            return None;
        }
        let record = crate::metal::native::storage::reserve_shared(size_of::<Snapshot>()).ok()?;
        let address = record.address();
        if address == 0 || address & 7 != 0 {
            return None;
        }
        let decision = address.checked_add(offset_of!(Snapshot, decision) as u64)?;
        args.visibility = Some(Input {
            image: image.clone(),
            record,
        });
        Some((image.0.clone(), decision))
    }
}
