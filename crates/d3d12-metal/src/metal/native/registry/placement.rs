//! A placement stays alive with the lease. A second texture may reserve the
//! same bytes for use on the other side of a D3D aliasing barrier. For a
//! draw or dispatch we check the complete set of reachable placements.
//! The ordered activity check then compares successive operations.
use super::{Activity, Pins, Range, Resident};
use crate::metal::heap::Heap;
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

mod volume;
pub(in crate::metal::native) use volume::IndexedBlock;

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
            if let Some(op) = &mut spans.images {
                op.first.entry(owner).or_insert_with(|| !keep.allocations.contains_key(&owner));
            }
            spans.access(self.range(owner), accesses_storage, &mut keep.activity)?;
        }
        Ok(())
    }
}

// The batch pins the owners and their parent heaps until completion.
// These are the exact whole allocations reached by one admitted mask,
// in first-slot order, relative to the consuming table.
type Slots = Arc<Vec<(u32, Range)>>;

#[derive(Default)]
pub(in crate::metal::native) struct IndexedPlacements {
    slots: Slots,
    barriers: usize,
    depth_epoch: usize,
}

impl IndexedPlacements {
    // The same owners are still pinned by this submission. Rebase every
    // diagnostic index or fall back. Preserve both epochs so replay sees
    // barriers, nonstorage contacts and render cuts across the two uses.
    #[cfg(feature = "experimental-indexed-payloads")]
    pub(in crate::metal::native) fn shifted(&self, skip: u32) -> Option<Self> {
        let slots = self
            .slots
            .iter()
            .map(|&(i, r)| Some((i.checked_sub(skip)?, r)))
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            slots: Arc::new(slots),
            barriers: self.barriers,
            depth_epoch: self.depth_epoch,
        })
    }

    pub(in crate::metal::native) fn pin(
        &mut self,
        slot: u32,
        owner: &Arc<Resident>,
        keep: &mut Pins,
    ) -> Result<(), String> {
        owner.pin(keep)?;
        if !super::compat_relaxed_placements() {
            if let Some(p) = &owner.placement {
                let r = p.range(Arc::as_ptr(owner) as usize);
                Arc::make_mut(&mut self.slots).push((slot, r));
                self.barriers = keep.activity.barriers();
                self.depth_epoch = keep.depth.epoch;
            }
        }
        Ok(())
    }

    pub(in crate::metal::native) fn replay(
        &mut self,
        index: u32,
        keep: &mut Pins,
    ) -> Result<(), String> {
        if self.slots.is_empty() || super::compat_relaxed_placements() {
            return Ok(());
        }
        let spans = keep
            .dispatch
            .as_mut()
            .ok_or("incomplete indexed placement set")?;
        // A successful storage access consumes all grants for its bytes.
        // Until a barrier, every subsequent successful storage access must
        // be disjoint or name the same whole allocation. This also holds
        // for other such sets in this operation. A memoryless attachment
        // participates in simultaneous checks without entering Activity.
        // Within this admission the original pins are sufficient until
        // a depth copy, reset, replacement or render cut needs new contacts.
        if self.depth_epoch != keep.depth.epoch {
            for &(_, r) in self.slots.iter() {
                keep.depth.touch(r);
            }
            self.depth_epoch = keep.depth.epoch;
        }
        if self.barriers == keep.activity.barriers() && !spans.has_nonstorage {
            spans.active.push(self.slots.clone());
        } else {
            for &(i, r) in self.slots.iter() {
                spans
                    .access(r, true, &mut keep.activity)
                    .map_err(|e| format!("slot {}: {e}", index + i))?;
            }
            self.barriers = keep.activity.barriers();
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
pub(super) struct Spans {
    pub(super) images: Option<Box<super::handoff::Operation>>,
    pub(super) colors: Option<Box<super::color::Readers>>,
    bounds: BTreeMap<(usize, u64), Bound>,
    active: Vec<Slots>,
    has_nonstorage: bool,
}

struct Bound {
    end: u64,
    owner: usize,
    accessed: bool,
    repeated: bool,
}

impl Spans {
    // Only ordinary complete indirect groups can enter the pair. Include
    // the actual argument read and every placed table input, even on zero.
    pub(super) fn plain_ranges(&self) -> Option<Vec<Range>> {
        (self.active.is_empty() && !self.has_nonstorage).then(|| {
            self.bounds
                .iter()
                .map(|(&(heap, lo), b)| Range {
                    heap,
                    lo,
                    hi: b.end,
                    owner: b.owner,
                })
                .collect()
        })
    }

    pub(super) fn sole_operand(&self, r: Range) -> bool {
        self.bounds.get(&(r.heap, r.lo)).is_some_and(|b| {
            b.owner == r.owner && b.end == r.hi && b.accessed && !b.repeated
        })
    }

    fn access(&mut self, r: Range, accessed: bool, activity: &mut Activity) -> Result<(), String> {
        if self.add(r, accessed)? {
            // Check at the exact operand for its slot diagnostic. A
            // failure drops the complete batch and its private history.
            if let Some(op) = &mut self.images {
                return op.access(activity, r);
            }
            activity.access(r)?;
        }
        Ok(())
    }

    fn add(&mut self, range: Range, accessed: bool) -> Result<bool, String> {
        // A later explicit operand still needs the exact simultaneous
        // conflict check and diagnostic. Materialize preceding sets in
        // order before that operand. Their storage is already active.
        for slots in std::mem::take(&mut self.active) {
            for &(_, r) in slots.iter() {
                self.insert(r, true)?;
            }
        }
        self.has_nonstorage |= !accessed;
        self.insert(range, accessed)
    }

    // Every D3D binding participates in simultaneous conflicts, even a
    // depth view backed by a memoryless Metal attachment. Advance the
    // ordered history exactly once, at the first use of real heap storage.
    fn insert(&mut self, range: Range, accessed: bool) -> Result<bool, String> {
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
        if let Some((&(_, start), bound)) = self.bounds.range_mut((heap, 0)..(heap, hi)).next_back()
        {
            let end = bound.end;
            if start == lo && end == hi && bound.owner == owner {
                bound.repeated = true;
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
        self.bounds.insert(
            (heap, lo),
            Bound {
                end: hi,
                owner,
                accessed,
                repeated: false,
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
    fn render_cut_records_even_an_unchanged_indexed_set_again() {
        let old = Range { heap: 1, lo: 0, hi: 8, owner: 1 };
        let mut p = Pins::default();
        assert_eq!(p.render_cut(), None);
        p.depth = super::super::depth_history::tracked_contacts();
        p.activity.access(old).unwrap();
        p.depth.touch(old);
        let mut cached = IndexedPlacements {
            slots: Arc::new(vec![(0, old)]),
            barriers: p.activity.barriers(),
            depth_epoch: p.depth.epoch,
        };
        let at = p.render_cut().unwrap();
        assert!(p.depth.untouched_since(at, old));
        p.with_placements(true, |p| cached.replay(0, p)).unwrap();
        assert!(!p.depth.untouched_since(at, old));
        let later = p.render_cut().unwrap();
        assert!(p.depth.untouched_since(later, old));
        p.depth.named(old);
        assert!(!p.depth.untouched_since(later, old));
    }

    #[cfg(feature = "experimental-indexed-payloads")]
    #[test]
    fn shifted_placements_keep_cuts_and_slot_numbers() {
        let a = Range { heap: 1, lo: 0, hi: 8, owner: 1 };
        let b = Range { heap: 1, lo: 8, hi: 16, owner: 2 };
        let mut pins = Pins::default();
        pins.depth = super::super::depth_history::tracked_contacts();
        for r in [a, b] {
            pins.activity.access(r).unwrap();
            pins.depth.touch(r);
        }
        let wide = IndexedPlacements {
            slots: Arc::new(vec![(31, a), (64, b)]),
            barriers: pins.activity.barriers(),
            depth_epoch: pins.depth.epoch,
        };
        let cut = pins.render_cut().unwrap();
        assert!(wide.shifted(32).is_none());
        let mut narrow = wide.shifted(31).unwrap();
        assert_eq!(narrow.slots[0].0, 0);
        assert_eq!(narrow.slots[1].0, 33);
        assert_eq!(wide.slots[0].0, 31);
        assert_eq!(narrow.barriers, wide.barriers);
        for r in [a, b] {
            assert!(pins.depth.untouched_since(cut, r));
        }
        pins.with_placements(true, |p| narrow.replay(7, p)).unwrap();
        for r in [a, b] {
            assert!(!pins.depth.untouched_since(cut, r));
        }
        assert_ne!(wide.depth_epoch, narrow.depth_epoch);
    }

    #[test]
    fn repeated_sets_match_ordered_access_and_its_first_error() {
        // Two tables share one placement. A third owner straddles the
        // boundary between adjacent placements. Also exercise another heap.
        let a = Range {
            heap: 1,
            lo: 0,
            hi: 8,
            owner: 1,
        };
        let b = Range {
            lo: 8,
            hi: 16,
            owner: 2,
            ..a
        };
        let cross = Range {
            lo: 4,
            hi: 12,
            owner: 3,
            ..a
        };
        let other = Range {
            heap: 2,
            owner: 4,
            ..a
        };
        let operands = [
            None,
            Some((a, true)),
            Some((a, false)),
            Some((cross, true)),
            Some((cross, false)),
            Some((other, false)),
        ];
        let barriers = [
            None,
            Some((None, None)),
            Some((Some(a), None)),
            Some((None, Some(cross))),
            Some((Some(b), Some(cross))),
        ];
        let access = |p: &mut Pins, r, storage| {
            p.dispatch
                .as_mut()
                .unwrap()
                .access(r, storage, &mut p.activity)
        };
        let run = |reuse,
                   barrier: Option<(Option<Range>, Option<Range>)>,
                   intervening: Option<Range>,
                   before: Option<(Range, bool)>,
                   after: Option<(Range, bool)>|
         -> Result<Activity, String> {
            let mut p = Pins::default();
            let mut sets =
                [vec![(3, a), (7, b)], vec![(0, b), (2, other)]].map(|slots| IndexedPlacements {
                    slots: Arc::new(slots),
                    barriers: 0,
                    depth_epoch: 0,
                });
            let scalar = |p: &mut Pins, set: &IndexedPlacements| {
                for &(i, r) in set.slots.iter() {
                    access(p, r, true).map_err(|e| format!("slot {}: {e}", 4 + i))?;
                }
                Ok::<_, String>(())
            };
            p.with_placements(true, |p| {
                for set in &sets {
                    scalar(p, set)?;
                }
                Ok(())
            })?;
            if let Some((from, to)) = barrier {
                p.activity.barrier(from, to);
            }
            if let Some(r) = intervening {
                p.activity.access(r)?;
            }
            p.with_placements(true, |p| {
                if let Some((r, storage)) = before {
                    access(p, r, storage)?;
                }
                for set in &mut sets {
                    if reuse {
                        set.replay(4, p)?;
                    } else {
                        scalar(p, set)?;
                    }
                }
                if let Some((r, storage)) = after {
                    access(p, r, storage)?;
                }
                Ok(())
            })?;
            Ok(p.activity)
        };
        for barrier in barriers {
            for intervening in [None, Some(a), Some(cross), Some(other)] {
                for before in operands {
                    for after in operands {
                        assert_eq!(
                            run(true, barrier, intervening, before, after),
                            run(false, barrier, intervening, before, after),
                            "{barrier:?} {intervening:?} {before:?} {after:?}"
                        );
                    }
                }
            }
        }
    }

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
