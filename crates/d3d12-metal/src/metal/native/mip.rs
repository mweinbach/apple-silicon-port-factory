//! Optional arguments for an original compute kernel with a checked
//! SampleLevel operand. Only the queue fills the private root, after resolving
//! every live descriptor. No guest bytes or shared root uploads are modified.
use super::{
    aliases::{Aliases, Mode},
    guarded::{self, Shared},
    record::Check,
    registry::Pins,
    storage::{Pages, Region},
    Group, GroupKind,
};
use dxil_metal::native_dxil::{
    mip::{self, Dispatch, Guard, Level, LEVELS, MARKER},
    Binding,
};
use objc2_metal::MTLBuffer;
use std::sync::Arc;

pub(in crate::metal) struct Arguments {
    key: u128,
    guard: Guard,
    root: u64,
    offset: usize,
    buffer: Region,
}

pub(super) fn record(
    pages: &mut Pages,
    group: &mut Group,
    checks: &[Check],
    root: u64,
) -> Result<u64, String> {
    let mut guards = checks
        .iter()
        .filter_map(|c| c.access.mip_guard.map(|g| (c, g)));
    let Some((check, guard)) = guards.next() else {
        return Err("missing native mip projection".into());
    };
    let Binding::Table { offset, .. } = check.access.binding else {
        return Err("expected a table for the projected mip".into());
    };
    if root == 0
        || group.kind != GroupKind::Compute
        || guards.next().is_some()
        || group.projection.is_some()
        || group.inactive.is_some()
        || group.indexed.is_some()
    {
        return Err("invalid native mip dispatch arguments".into());
    }
    let offset = offset as usize;
    let bytes = offset
        .checked_add(size_of::<Dispatch>())
        .ok_or("mip dispatch argument size overflow")?;
    let buffer = pages.reserve(bytes)?;
    let address = buffer.address();
    group.projection = Some(Arc::new(Arguments {
        key: check.key,
        guard,
        root,
        offset,
        buffer,
    }));
    Ok(address)
}
struct Report {
    key: u128,
    allowed: u32,
    buffer: Shared,
}

impl guarded::Report for Report {
    /// Only after the GPU event or synchronous commit feedback.
    fn check(&self) -> Result<(), String> {
        let [status, bits] = unsafe {
            self.buffer
                .0
                .contents()
                .as_ptr()
                .cast::<[u32; 2]>()
                .read_volatile()
        };
        check_report(self.key, self.allowed, status, bits)
    }
}

fn check_report(key: u128, allowed: u32, status: u32, bits: u32) -> Result<(), String> {
    if status & mip::FAILED != 0 {
        let x = f32::from_bits(bits);
        return Err(format!("native compute {key:032x} rejected SampleLevel LOD {x} ({bits:#010x}) before shader effects. Expected an exact disjoint view-relative mip in mask {allowed:#x}"));
    }
    // SKIPPED means thread zero returned without sampling. A fault from
    // another invocation takes precedence, independent of execution order.
    match status {
        mip::PASSED if mip::exact_level(bits).is_some_and(|n| allowed & (1 << n) != 0) => Ok(()),
        mip::SKIPPED if bits == 0 => Ok(()),
        _ => Err(format!("native compute {key:032x} missing or inconsistent GPU mip report ({status}, {bits:#010x})")),
    }
}

struct View {
    owner: usize,
    id: u64,
    metadata: u64,
    mips: (u32, u32),
    slices: (u32, u32),
}

pub(super) struct Selection {
    guard: Guard,
    sampler: Option<u32>,
    view: Option<View>,
}

impl Selection {
    pub(super) fn new(args: &Arc<Arguments>) -> Self {
        Self {
            guard: args.guard,
            sampler: None,
            view: None,
        }
    }

    pub(super) fn sampler(&mut self, binding: Binding, mask: u32) {
        if binding == self.guard.sampler {
            self.sampler = Some(self.sampler.unwrap_or(u32::MAX) & mask);
        }
    }

    pub(super) fn view(
        &mut self,
        owner: usize,
        id: u64,
        metadata: u64,
        mips: (u32, u32),
        slices: (u32, u32),
    ) -> Result<(), String> {
        if self.view.is_some() || mips.1 > LEVELS as u32 {
            return Err("ambiguous or oversized projected mip selection".into());
        }
        self.view = Some(View {
            owner,
            id,
            metadata,
            mips,
            slices,
        });
        Ok(())
    }

    // Report whether the shader keeps its ordinary sample path. When a
    // projection is selected, a failed GPU level check can return before
    // even an otherwise unconditional store.
    pub(super) fn publish(
        self,
        args: &Arc<Arguments>,
        aliases: &mut Aliases,
        keep: &mut Pins,
        compat: bool,
    ) -> Result<bool, String> {
        let mut data = Dispatch {
            marker: MARKER,
            root: args.root,
            ..Default::default()
        };
        if let Some(v) = (!compat).then_some(self.view.as_ref()).flatten() {
            let full = (1u32 << v.mips.1) - 1;
            let disjoint = aliases.disjoint_reads(v.owner, v.mips, v.slices);
            if disjoint == full {
                // No conflict. Preserve every ordinary fractional level, clamp
                // and filter, including those this proof cannot narrow.
                aliases.texture(v.owner, v.mips, v.slices, Mode::Read);
            } else {
                if self.sampler.is_none_or(|mask| mask & full != full) {
                    return Err("overlapping SampleLevel needs ordinary point/linear filtering, equal spatial filters, an unclamped sampler mip range and zero MipLODBias".into());
                }
                data.allowed = match self.guard.level {
                    Level::Fixed(n) => disjoint & (1 << n),
                    Level::RootCbv { .. } => disjoint,
                };
                if data.allowed == 0 {
                    return Err(
                        "incompatible overlapping texture mip. No proved disjoint SampleLevel view"
                            .into(),
                    );
                }
                for n in 0..v.mips.1 {
                    if data.allowed & (1 << n) != 0 {
                        data.views[n as usize].texture_view_id =
                            keep.project(v.owner, v.id, v.mips, v.slices, n)?;
                        // The sibling changes only the accessible level.
                        // Its channel mapping and packed format are identical.
                        data.views[n as usize].metadata = v.metadata;
                        // Feed every reachable physical view back through the
                        // ordinary overlap check, including the entire slice range.
                        aliases.texture(v.owner, (v.mips.0 + n, 1), v.slices, Mode::Read);
                    }
                }
                let buffer = Shared::new(size_of::<[u32; 2]>())?;
                // Fresh private storage. A missing GPU report cannot pass.
                unsafe {
                    buffer
                        .0
                        .contents()
                        .as_ptr()
                        .cast::<[u32; 2]>()
                        .write([0, 0])
                };
                data.report = buffer.0.gpuAddress();
                keep.reports.push(Box::new(Report {
                    key: args.key,
                    allowed: data.allowed,
                    buffer,
                }));
            }
        }
        // Rewrite on every attempt, including a retry with a null or disjoint
        // SRV. The exclusive queue claim prevents concurrent writes or reuse
        // after the GPU has been given this address.
        let original = data.allowed == 0;
        let dst = args.buffer.ptr(args.offset, size_of::<Dispatch>())?;
        unsafe {
            dst.cast::<Dispatch>().write_unaligned(data);
        }
        keep.roots.push(args.clone());
        Ok(original)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_or_contradictory_report_is_a_fault() {
        let check = |status, bits| check_report(1, 0b101, status, bits);
        assert!(check(mip::PASSED, (-0.0f32).to_bits()).is_ok());
        assert!(check(mip::PASSED, 2.0f32.to_bits()).is_ok());
        assert!(check(mip::SKIPPED, 0).is_ok());
        for (status, bits) in [
            (0, 0),
            (8, 0),
            (mip::PASSED, 1),
            (mip::PASSED, 1.0f32.to_bits()),
            (mip::SKIPPED, 1),
            (mip::PASSED | mip::SKIPPED, 0),
        ] {
            assert!(check(status, bits)
                .unwrap_err()
                .contains("missing or inconsistent"));
        }
        assert!(check(mip::SKIPPED | mip::FAILED, 1.0f32.to_bits())
            .unwrap_err()
            .contains("rejected SampleLevel"));
    }
}
