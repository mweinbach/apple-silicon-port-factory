//! Retain every ordinary slot, ownership and alias check. A mismatched
//! dimension or structured stride can be unused only with an exact write
//! and a checked execution-time predicate. Rebuild the request on retries.

use super::{
    guarded::{self, Shared},
    record::Check,
    registry::Pins,
    storage::{Pages, Region},
    Group, GroupKind,
};
use dxil_metal::native_dxil::{
    inactive::{groups, Dispatch, Guard, Predicate},
    mip::{FAILED, MARKER, PASSED, SKIPPED},
    Binding, ResourceAccess,
};
use objc2_metal::MTLBuffer;
use std::sync::Arc;

pub(in crate::metal) struct Arguments {
    key: u128,
    guards: Vec<Guard>,
    root: u64,
    buffer: Region,
}

pub(super) fn record(
    pages: &mut Pages,
    group: &mut Group,
    checks: &[Check],
    root: u64,
) -> Result<u64, String> {
    let guards =
        groups(checks.iter().filter_map(|c| c.access.inactive)).map_err(|e| e.to_string())?;
    let first = guards.first().ok_or("missing inactive SRV predicate")?;
    if root == 0
        || group.kind != GroupKind::Compute
        || group.inactive.is_some()
        || group.projection.is_some()
        || group.indexed.is_some()
    {
        return Err("invalid native conditional dispatch arguments".into());
    }
    // The first record occupies the original tag 9 position. Its marker
    // overlays a table pointer in the ordinary indirect root layout.
    let bytes = (first.offset as usize)
        .checked_add(guards.len() * size_of::<Dispatch>())
        .ok_or("inactive dispatch argument size overflow")?;
    let buffer = pages.reserve(bytes)?;
    let address = buffer.address();
    group.inactive = Some(Arc::new(Arguments {
        key: checks[0].key,
        guards,
        root,
        buffer,
    }));
    Ok(address)
}

struct Request {
    guard: Guard,
    source: bool,
    needed: bool,
}

pub(super) struct Selection(Vec<Request>);

impl Selection {
    pub(super) fn new(args: &Arguments) -> Self {
        Self(
            args.guards
                .iter()
                .map(|&guard| Request {
                    guard,
                    source: false,
                    needed: false,
                })
                .collect(),
        )
    }

    pub(super) fn cbv(
        &mut self,
        row: &ResourceAccess,
        binding: Binding,
        start: u64,
        size: u64,
        written: impl FnOnce() -> Result<bool, &'static str>,
    ) -> Result<(), &'static str> {
        // Only the matching fixed declaration can supply evidence. Several
        // groups can depend on different words of this one descriptor write.
        let mut covered = self
            .0
            .iter_mut()
            .filter(|r| {
                r.guard.cbv() == binding
                    && r.guard
                        .source_bytes(row)
                        .is_some_and(|bytes| r.guard.covered_by(start, size, bytes))
            })
            .peekable();
        if covered.peek().is_some() {
            let exact = written()?;
            for r in covered {
                r.source = exact;
            }
        }
        Ok(())
    }

    pub(super) fn request(&mut self, row: Option<Guard>, exact: bool) -> bool {
        let Some(g) = row else { return false };
        let Some(r) = self.0.get_mut(g.group as usize) else {
            return false;
        };
        if !exact || r.guard != g {
            return false;
        }
        r.needed = true;
        true
    }

    /// Returns `Ok(true)` when no inactive-SRV exclusion was needed on this
    /// submission (matching `mip::Selection::publish`'s `original` convention).
    pub(super) fn publish(
        self,
        args: &Arc<Arguments>,
        keep: &mut Pins,
        compat: bool,
    ) -> Result<bool, String> {
        let reports = if compat {
            0
        } else {
            let required = self.0.iter().filter(|r| r.needed);
            if required.clone().any(|r| !r.source) {
                return Err(
                    "inactive SRV requires a live, exact table CBV covering the predicate word"
                        .into(),
                );
            }
            let guards: Vec<_> = required.map(|r| r.guard).collect();
            if guards.is_empty() {
                0
            } else {
                let bytes = args.guards.len() * size_of::<Status>();
                let buffer = Shared::new(bytes)?;
                unsafe {
                    buffer
                        .0
                        .contents()
                        .as_ptr()
                        .cast::<u8>()
                        .write_bytes(0, bytes)
                };
                let address = buffer.0.gpuAddress();
                keep.reports.push(Box::new(Report {
                    key: args.key,
                    guards,
                    buffer,
                }));
                address
            }
        };
        // Private recording storage, exclusively claimed by this submission.
        // Rewrite even disabled records so a repaired retry restores ordinary
        // execution independently for each set of compatible descriptors.
        let start = args.guards[0].offset as usize;
        let base = args
            .buffer
            .ptr(start, args.guards.len() * size_of::<Dispatch>())?;
        for r in self.0 {
            let n = r.guard.group as usize;
            let data = Dispatch {
                marker: MARKER,
                root: args.root,
                report: if r.needed && reports != 0 {
                    reports + (n * size_of::<Status>()) as u64
                } else {
                    0
                },
                ..Default::default()
            };
            unsafe {
                base.cast::<Dispatch>().add(n).write_unaligned(data);
            }
        }
        keep.inactive.push(args.clone());
        Ok(reports == 0)
    }
}

type Status = [u32; 2];

struct Report {
    key: u128,
    guards: Vec<Guard>,
    buffer: Shared,
}

impl guarded::Report for Report {
    fn check(&self) -> Result<(), String> {
        // A failed lane can return before reporting a later predicate. Inspect
        // all required groups for failures before diagnosing a missing vote.
        let mut missing = None;
        for &g in &self.guards {
            let [status, word] = unsafe {
                self.buffer
                    .0
                    .contents()
                    .as_ptr()
                    .cast::<Status>()
                    .add(g.group as usize)
                    .read_volatile()
            };
            if status & FAILED != 0 {
                let expected = match g.predicate {
                    Predicate::Zero => "zero",
                    Predicate::Nonzero => "nonzero",
                    Predicate::FloatZero => "exact binary32 +0 or -0",
                };
                return Err(format!(
                    "native compute {:032x} rejected active SRV before shader effects. CBV {:?} byte {} was {word:#010x}, expected {expected}",
                    self.key, g.cbv(), g.word * 4
                ));
            }
            match status {
                PASSED if g.accepts(word) => {}
                SKIPPED if word == 0 => {}
                _ => missing = Some(format!("native compute {:032x} missing or inconsistent inactive SRV report for group {} ({status}, {word:#010x})", self.key, g.group)),
            }
        }
        missing.map_or(Ok(()), Err)
    }
}
