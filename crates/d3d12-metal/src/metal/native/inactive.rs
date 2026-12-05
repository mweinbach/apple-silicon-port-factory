//! Retain every ordinary slot, ownership and alias check. A mismatched
//! dimension or structured stride can be unused only with an exact write
//! and a checked execution-time predicate. Rebuild the request on retries.

use super::{
    guarded::{self, Shared},
    record::Check,
    registry::Pins,
    Group, GroupKind,
};
use dxil_metal::native_dxil::{
    inactive::{Dispatch, Guard},
    mip::{FAILED, MARKER, PASSED, SKIPPED},
};
use objc2_metal::MTLBuffer;
use std::sync::Arc;

pub(in crate::metal) struct Arguments {
    key: u128,
    guard: Guard,
    root: u64,
    buffer: Shared,
}

pub(super) fn record(group: &mut Group, checks: &[Check], root: u64) -> Result<u64, String> {
    let (key, guard) = checks
        .iter()
        .find_map(|c| c.access.inactive.map(|g| (c.key, g)))
        .ok_or("missing inactive SRV predicate")?;
    if root == 0
        || group.kind != GroupKind::Compute
        || group.inactive.is_some()
        || group.projection.is_some()
        || group.indexed.is_some()
    {
        return Err("invalid native conditional dispatch arguments".into());
    }
    let buffer = Shared::new(guard.offset as usize + size_of::<Dispatch>())?;
    let address = buffer.0.gpuAddress();
    group.inactive = Some(Arc::new(Arguments {
        key,
        guard,
        root,
        buffer,
    }));
    Ok(address)
}

pub(super) struct Selection {
    pub guard: Guard,
    pub source: bool,
    needed: bool,
}

impl Selection {
    pub(super) fn new(args: &Arguments) -> Self {
        Self {
            guard: args.guard,
            source: false,
            needed: false,
        }
    }

    pub(super) fn request(&mut self, row: Option<Guard>, exact: bool) -> bool {
        if !exact || row != Some(self.guard) {
            return false;
        }
        self.needed = true;
        true
    }

    pub(super) fn publish(self, args: &Arc<Arguments>, keep: &mut Pins) -> Result<(), String> {
        let mut data = Dispatch {
            marker: MARKER,
            root: args.root,
            ..Default::default()
        };
        if self.needed {
            if !self.source {
                return Err(
                    "inactive SRV requires a live, exact table CBV covering the predicate word"
                        .into(),
                );
            }
            let buffer = Shared::new(size_of::<[u32; 2]>())?;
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
                guard: self.guard,
                buffer,
            }));
        }
        // Private recording storage, exclusively claimed by this submission.
        // A repaired binding after a failed batch must restore normal execution.
        unsafe {
            args.buffer
                .0
                .contents()
                .as_ptr()
                .cast::<u8>()
                .add(self.guard.offset as usize)
                .cast::<Dispatch>()
                .write(data);
        }
        keep.inactive.push(args.clone());
        Ok(())
    }
}

struct Report {
    key: u128,
    guard: Guard,
    buffer: Shared,
}

impl guarded::Report for Report {
    fn check(&self) -> Result<(), String> {
        // Read only after the GPU event. Any failed lane overrides thread
        // zero's possible return along a path bypassing the comparison.
        let [status, word] = unsafe {
            self.buffer
                .0
                .contents()
                .as_ptr()
                .cast::<[u32; 2]>()
                .read_volatile()
        };
        if status & FAILED != 0 {
            let g = self.guard;
            return Err(format!(
                "native compute {:032x} rejected active SRV before shader effects. CBV {:?} byte {} was {word:#010x}, expected {}",
                self.key, g.cbv(), g.word * 4, if g.zero { "zero" } else { "nonzero" }
            ));
        }
        match status {
            PASSED if self.guard.accepts(word) => Ok(()),
            SKIPPED if word == 0 => Ok(()),
            _ => Err(format!("native compute {:032x} missing or inconsistent inactive SRV report ({status}, {word:#010x})", self.key)),
        }
    }
}
