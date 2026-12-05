//! A placement stays alive with the lease. A second texture may reserve the
//! same bytes for use on the other side of a D3D aliasing barrier. For a
//! draw or dispatch we check the complete set of reachable placements.
//! The ordered activity check then compares successive operations.
use super::{Pins, Range};
use crate::metal::heap::Heap;
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

pub(super) struct Placement {
    pub(super) heap: Arc<Heap>,
    pub(super) span: (u64, u64),
    pub(super) alias: Arc<AtomicBool>,
}

impl Placement {
    pub(super) fn may_alias(&self) -> bool {
        self.alias.load(Ordering::Acquire)
    }

    pub(super) fn range(&self, owner: usize) -> Range {
        Range {
            heap: Arc::as_ptr(&self.heap) as usize,
            lo: self.span.0,
            hi: self.span.1,
            owner,
        }
    }

    pub(super) fn check(
        &self,
        owner: usize,
        keep: &mut Pins,
        accesses_storage: bool,
    ) -> Result<(), String> {
        // Unknown indirect resource sets still require the conservative
        // flag. Complete operations prove buffer address uniqueness in the
        // live registry before using this placement.
        if keep.dispatch.is_none() && self.may_alias() {
            return Err("overlapping placed allocation".into());
        }
        if let Some(spans) = &mut keep.dispatch {
            let r = self.range(owner);
            if spans.add(r, accesses_storage)? {
                // Check at the exact operand for its slot diagnostic. A
                // failure drops the complete batch and its private history.
                keep.activity.access(r)?;
            }
        }
        Ok(())
    }
}

/// Find the only possible allocation, then the caller checks the requested
/// extent against it. A predecessor alone can pick the inner of two nested
/// addresses. Check the whole candidate (a raw root can access its tail).
/// Only placed aliases can share addresses. Test this arithmetic separately
/// because Metal can assign distinct addresses even to identical placements.
pub(super) fn unique_address<T>(
    buffers: &BTreeMap<u64, Vec<(u64, T)>>,
    longest_placed: u64,
    va: u64,
    may_alias: impl Fn(&T) -> bool,
) -> Result<(u64, u64, &T), String> {
    let (&start, entries) = buffers
        .range(..=va)
        .next_back()
        .ok_or_else(|| format!("unknown buffer address {va:#x}"))?;
    let [(len, owner)] = entries.as_slice() else {
        return Err("ambiguous buffer address".into());
    };
    if may_alias(owner) {
        let lo = start.saturating_sub(longest_placed);
        let hi = start.checked_add(*len).ok_or("buffer end overflow")?;
        if buffers.range(lo..hi).any(|(&base, entries)| {
            base != start && entries.iter().any(|(n, _)| base.saturating_add(*n) > start)
        }) {
            return Err("ambiguous buffer address in overlapping placed buffers".into());
        }
    }
    Ok((start, *len, owner))
}

/// Disjoint whole Metal allocation intervals. The parent and owner remain
/// pinned while these pointer identities are in use. Never infer disjointness
/// from texel coordinates, a subview, or a filtered subset of a dynamic range.
#[derive(Default)]
pub(super) struct Spans(BTreeMap<(usize, u64), Bound>);

struct Bound {
    end: u64,
    owner: usize,
    accessed: bool,
}

impl Spans {
    // Every D3D binding participates in simultaneous conflicts, even a
    // depth view backed by a memoryless Metal attachment. Advance the
    // ordered history exactly once, at the first use of real heap storage.
    fn add(&mut self, range: Range, accessed: bool) -> Result<bool, String> {
        let Range {
            heap,
            lo,
            hi,
            owner,
        } = range;
        if lo >= hi {
            return Err("empty placed allocation span".into());
        }
        // Among previously accepted intervals starting below hi, only the
        // last one can reach lo without another overlapping it first.
        if let Some((&(_, start), bound)) = self.0.range_mut((heap, 0)..(heap, hi)).next_back() {
            let end = bound.end;
            if start == lo && end == hi && bound.owner == owner {
                let first_access = accessed && !bound.accessed;
                bound.accessed |= accessed;
                return Ok(first_access);
            }
            if lo < end {
                return Err(format!(
                    "overlapping placed allocations in one operation ({start:#x}..{end:#x} and {lo:#x}..{hi:#x})"
                ));
            }
        }
        self.0.insert(
            (heap, lo),
            Bound {
                end: hi,
                owner,
                accessed,
            },
        );
        Ok(accessed)
    }
}

impl Pins {
    pub(in crate::metal::native) fn complete_placements(&self) -> bool {
        self.dispatch.is_some()
    }

    pub(in crate::metal::native) fn with_placements<T>(
        &mut self,
        complete: bool,
        check: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        debug_assert!(self.dispatch.is_none());
        self.dispatch = complete.then(Spans::default);
        let result = check(self);
        self.dispatch = None;
        result
    }

    pub(in crate::metal::native) fn finish_batch(&mut self) {
        // The GPU needs the lifetime leases only. The next Execute starts
        // a new alias interval even when the queue coalesces Metal commits.
        self.activity = Default::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_addresses_exclude_duplicate_and_nested_owners_until_retirement() {
        let mut buffers = BTreeMap::from([
            (0, vec![(128, 'a')]),
            (32, vec![(8, 'b')]),
            (64, vec![(16, 'c')]),
            (80, vec![(16, 'd')]),
        ]);
        let find = |map: &BTreeMap<u64, Vec<(u64, char)>>, va| {
            unique_address(map, 128, va, |_| true).map(|(s, n, o)| (s, n, *o))
        };
        for va in [0, 33, 64, 87] {
            assert!(find(&buffers, va).unwrap_err().contains("ambiguous"));
        }
        buffers.remove(&0);
        assert_eq!(find(&buffers, 65).unwrap(), (64, 16, 'c'));
        assert_eq!(find(&buffers, 80).unwrap(), (80, 16, 'd'));
        buffers.get_mut(&64).unwrap().push((12, 'e'));
        assert!(find(&buffers, 64).unwrap_err().contains("ambiguous"));
        buffers.get_mut(&64).unwrap().remove(0);
        assert_eq!(find(&buffers, 65).unwrap(), (64, 12, 'e'));
        buffers.insert(u64::MAX - 1, vec![(8, 'f')]);
        assert!(find(&buffers, u64::MAX - 1)
            .unwrap_err()
            .contains("overflow"));
    }

    #[test]
    fn whole_placements_are_disjoint_per_heap_and_operation() {
        let r = |heap, (lo, hi), owner| Range {
            heap,
            lo,
            hi,
            owner,
        };
        let mut s = Spans::default();
        let first = r(1, (4, 8), 1);
        assert!(!s.add(first, false).unwrap());
        assert!(s.add(r(1, (4, 8), 2), true).is_err());
        assert!(s.add(first, true).unwrap());
        assert!(!s.add(first, false).unwrap());
        assert!(!s.add(first, true).unwrap());
        s.add(r(1, (0, 4), 2), true).unwrap();
        s.add(r(1, (8, 12), 3), true).unwrap();
        s.add(r(2, (0, 12), 4), true).unwrap();
        for range in [(4, 8), (3, 5), (5, 6), (1, 20), (11, u64::MAX), (7, 7)] {
            assert!(s.add(r(1, range, 5), true).is_err());
            assert!(s.add(r(1, range, 5), false).is_err());
        }
        let mut pins = Pins::default();
        let failure = pins.with_placements(true, |p| {
            let s = p.dispatch.as_mut().unwrap();
            s.add(first, true)?;
            s.add(r(1, (4, 8), 2), true)
        });
        assert!(failure.unwrap_err().contains("overlapping"));
        assert!(pins.dispatch.is_none());
        pins.with_placements(true, |p| {
            p.dispatch.as_mut().unwrap().add(r(1, (4, 8), 2), true)
        })
        .unwrap();
        assert!(pins.dispatch.is_none());
    }
}
