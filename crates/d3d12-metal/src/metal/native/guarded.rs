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
    pub(super) fn current_dispatch(
        &mut self,
    ) -> Result<(&mut Group, &mut [Check], &mut super::tables::Roots), String> {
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
        let checks = &mut self.checks[start..group.end];
        Ok((group, checks, &mut self.roots))
    }

    pub(in crate::metal) fn direct_root(
        &mut self,
        root: u64,
        image: Option<&[u8]>,
        require_indexed: bool,
    ) -> Result<u64, String> {
        self.direct_root_with_spec(root, image, require_indexed, 0)
    }

    /// Like [`Self::direct_root`], skipping the private `PFMips` / `PFInactive`
    /// wrapper allocation when `spec_flags` proves both `PF_SPEC_DIRECT_ROOT`
    /// and the corresponding guard-inactive bit. Submission-time admission
    /// still validates every ordinary descriptor and fails closed otherwise.
    pub(in crate::metal) fn direct_root_with_spec(
        &mut self,
        root: u64,
        image: Option<&[u8]>,
        require_indexed: bool,
        spec_flags: u32,
    ) -> Result<u64, String> {
        use dxil_metal::native_dxil as nd;
        let (group, checks, roots) = self.current_dispatch()?;
        // A projected table changes an ordinary root pointer. Any execution
        // guards must refer to that same root for their ordinary accesses.
        let root = super::tables::record_dispatch(roots, group, checks, root, image)?;
        // A different root address alone cannot prove indexed replay.
        if checks.iter().any(|c| c.access.guarded_index()) {
            return indexed::record(group, checks, root);
        }
        if require_indexed {
            return Err("missing checked native dispatch arguments".into());
        }
        let direct = (spec_flags & nd::PF_SPEC_DIRECT_ROOT) != 0;
        let skip_mip = direct && (spec_flags & nd::PF_SPEC_NO_MIP_PROJECT) != 0;
        let skip_inactive = direct && (spec_flags & nd::PF_SPEC_NO_INACTIVE) != 0;
        if !skip_mip && checks.iter().any(|c| c.access.mip_guard.is_some()) {
            return mip::record(&mut roots.pages, group, checks, root);
        }
        if !skip_inactive && checks.iter().any(|c| c.access.inactive.is_some()) {
            return super::inactive::record(&mut roots.pages, group, checks, root);
        }
        Ok(root)
    }

    // A linked ray library uses the same global root across exports.
    // Only ordinary tables can receive filter words. Its shader records
    // and the separately bound descriptor heaps retain their own checks.
    pub(in crate::metal) fn ray_root(
        &mut self,
        image: Option<&[u8]>,
    ) -> Result<Option<u64>, String> {
        let (group, checks, roots) = self.current_dispatch()?;
        if !checks.iter().any(super::tables::shared_filter) {
            return Ok(None);
        }
        if group.kind != super::GroupKind::OtherCompute || group.tables.is_some() {
            return Err("invalid private ray arguments".into());
        }
        roots
            .record(group, image.ok_or("missing native ray root image")?)
            .map(Some)
    }

    // The expander patches only inline constants. Every command inherits
    // the same table pointers, even when each has its own indexed report.
    pub(in crate::metal) fn indirect_template(
        &mut self,
        root: u64,
        image: Option<&[u8]>,
    ) -> Result<(u64, bool), String> {
        let (group, checks, roots) = self.current_dispatch()?;
        let template = super::tables::record_dispatch(roots, group, checks, root, image)?;
        // Only indexed entries have an indirect report contract. Mip and
        // inactive entries must still admit every ordinary access.
        Ok((template, checks.iter().any(|c| c.access.guarded_index())))
    }

    pub(in crate::metal) fn indexed_dispatches(
        &mut self,
        count: u32,
        template: u64,
        patched: Option<(u64, u64)>,
    ) -> Result<indexed::Expansion, String> {
        let (group, checks, _) = self.current_dispatch()?;
        indexed::record_indirect(group, checks, count, template, patched)
    }
}
