//! Direct native compute can select a private argument block during recording.
//! Admission fills it from the final bindings. Queue completion and synchronous
//! timing both check the retained report before publishing a successful result.
use super::{mip, Plan, Step};
use crate::metal::{device, resource::MtlBuffer};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{MTLDevice, MTLResourceOptions};

pub(super) trait Report: Send + Sync {
    fn check(&self) -> Result<(), String>;
}

pub(super) struct Shared(pub(super) Retained<MtlBuffer>);

// Recording has one claimant. Only that claimant fills the arguments before
// commit. The CPU reads reports only after GPU completion.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Shared {
    pub(super) fn new(bytes: usize) -> Result<Self, String> {
        let d = device().ok_or("no Metal device for guarded dispatch arguments")?;
        let b = d
            .dev
            .newBufferWithLength_options(
                bytes,
                MTLResourceOptions::StorageModeShared
                    | MTLResourceOptions::HazardTrackingModeUntracked,
            )
            .ok_or("cannot allocate shared guarded dispatch arguments")?;
        d.add_resident(ProtocolObject::from_ref(&*b));
        Ok(Self(b))
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        if let Some(d) = device() {
            d.remove_resident(ProtocolObject::from_ref(&*self.0));
        }
    }
}

impl Plan {
    pub(in crate::metal) fn direct_root(&mut self, root: u64) -> Result<u64, String> {
        let Some((Step::Group(group), previous)) = self.steps.split_last_mut() else {
            return Err("missing native dispatch".into());
        };
        let start = previous
            .iter()
            .rev()
            .find_map(|step| match step {
                Step::Group(g) => Some(g.end),
                _ => None,
            })
            .unwrap_or(0);
        let checks = &self.checks[start..group.end];
        if checks.iter().any(|c| c.access.mip_guard.is_some()) {
            return mip::record(group, checks, root);
        }
        if checks.iter().any(|c| c.access.inactive.is_some()) {
            return super::inactive::record(group, checks, root);
        }
        if let Some(check) = checks.iter().find(|c| c.access.guarded_raw) {
            return super::indexed_raw::record(group, check, root);
        }
        Ok(root)
    }
}
