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

    pub(super) fn check(&self, owner: usize, keep: &mut Pins) -> Result<(), String> {
        // Unknown indirect resource sets still require the conservative
        // flag. Complete operations prove buffer address uniqueness in the
        // live registry before using this placement.
        if keep.dispatch.is_none() && self.may_alias() {
            return Err("overlapping placed allocation".into());
        }
        if let Some(spans) = &mut keep.dispatch {
            let r = self.range(owner);
            if spans.add(r.heap, self.span, owner)? {
                // Check at the exact operand for its slot diagnostic. A
                // failure drops the complete batch and its private history.
                keep.activity.access(r)?;
            }
        }
        Ok(())
    }
}

/// Disjoint whole Metal allocation intervals. The parent and owner remain
/// pinned while these pointer identities are in use. Never infer disjointness
/// from texel coordinates, a subview, or a filtered subset of a dynamic range.
#[derive(Default)]
pub(super) struct Spans(BTreeMap<(usize, u64), (u64, usize)>);

impl Spans {
    fn add(&mut self, heap: usize, (lo, hi): (u64, u64), owner: usize) -> Result<bool, String> {
        if lo >= hi {
            return Err("empty placed allocation span".into());
        }
        // Among previously accepted intervals starting below hi, only the
        // last one can reach lo without another overlapping it first.
        if let Some((&(_, start), &(end, other))) = self.0.range((heap, 0)..(heap, hi)).next_back()
        {
            if start == lo && end == hi && other == owner {
                // The normal view and access checks still compare uses of
                // this same allocation within the group.
                return Ok(false);
            }
            if lo < end {
                return Err(format!(
                    "overlapping placed allocations in one operation ({start:#x}..{end:#x} and {lo:#x}..{hi:#x})"
                ));
            }
        }
        self.0.insert((heap, lo), (hi, owner));
        Ok(true)
    }
}

impl Pins {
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
    fn whole_placements_are_disjoint_per_heap_and_operation() {
        let mut s = Spans::default();
        s.add(1, (4, 8), 1).unwrap();
        s.add(1, (4, 8), 1).unwrap();
        s.add(1, (0, 4), 2).unwrap();
        s.add(1, (8, 12), 3).unwrap();
        s.add(2, (0, 12), 4).unwrap();
        for range in [(4, 8), (3, 5), (5, 6), (1, 20), (11, u64::MAX), (7, 7)] {
            assert!(s.add(1, range, 5).is_err());
        }
        let mut pins = Pins::default();
        let failure = pins.with_placements(true, |p| {
            let s = p.dispatch.as_mut().unwrap();
            s.add(1, (4, 8), 1)?;
            s.add(1, (4, 8), 2)
        });
        assert!(failure.unwrap_err().contains("overlapping"));
        assert!(pins.dispatch.is_none());
        pins.with_placements(true, |p| p.dispatch.as_mut().unwrap().add(1, (4, 8), 2))
            .unwrap();
        assert!(pins.dispatch.is_none());
    }
}
