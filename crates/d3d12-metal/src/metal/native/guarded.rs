//! Native compute can select a private argument block during recording.
//! Admission fills it from the final bindings. Queue completion and synchronous
//! timing both check the retained report before publishing a successful result.
use super::{indexed, mip, record::Check, Group, Plan, Step};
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
        if bytes == 0 || bytes > d.dev.maxBufferLength() {
            return Err(format!(
                "invalid guarded argument allocation of {bytes} bytes"
            ));
        }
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
    fn current_dispatch(&mut self) -> Result<(&mut Group, &[Check]), String> {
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
        Ok((group, checks))
    }

    pub(in crate::metal) fn direct_root(&mut self, root: u64) -> Result<u64, String> {
        let (group, checks) = self.current_dispatch()?;
        if checks.iter().any(|c| c.access.mip_guard.is_some()) {
            return mip::record(group, checks, root);
        }
        if checks.iter().any(|c| c.access.inactive.is_some()) {
            return super::inactive::record(group, checks, root);
        }
        if checks.iter().any(|c| c.access.guarded_index()) {
            return indexed::record(group, checks, root);
        }
        Ok(root)
    }

    // Tag 11 always checks the executed index and accepts the private root.
    // Keep the historical raw-only, mip and inactive indirect contracts.
    pub(in crate::metal) fn needs_indexed_expansion(&mut self) -> Result<bool, String> {
        let (_, checks) = self.current_dispatch()?;
        Ok(checks.iter().any(|c| c.access.guarded_texture))
    }

    pub(in crate::metal) fn indexed_dispatches(
        &mut self,
        count: u32,
        template: u64,
        patched: Option<(u64, u64)>,
    ) -> Result<indexed::Expansion, String> {
        let (group, checks) = self.current_dispatch()?;
        indexed::record_indirect(group, checks, count, template, patched)
    }
}
