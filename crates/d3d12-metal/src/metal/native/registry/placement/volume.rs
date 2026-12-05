//! The guarded direct heap can omit a possible read before publishing
//! the GPU mask. Never try a pin and roll it back. Pinning can consume a
//! grant, invalidate depth evidence and affect a later operation.
use super::super::resource_heap::Read;
use super::{Activity, Pins, Range, Spans};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::metal::native) enum IndexedBlock {
    Buffer,
    Texture,
    Operand,
    Earlier,
    Peer,
}

impl IndexedBlock {
    pub(in crate::metal::native) fn reason(self) -> &'static str {
        match self {
            Self::Buffer => "incompatible overlapping buffer access",
            Self::Texture => "incompatible overlapping texture access",
            Self::Operand => "overlap with an ordinary placed operand",
            Self::Earlier => "placed read without a matching aliasing barrier",
            Self::Peer => "overlap with another candidate placed allocation",
        }
    }
}

impl Pins {
    pub(in crate::metal::native) fn exclude_volumes(
        &mut self,
        views: &[(u32, Read<'_>)],
        blocked: &mut [Option<IndexedBlock>],
    ) -> Result<(), String> {
        // This ABI has exactly one directory, after all ordinary operands.
        // It cannot share the staged image handoff or a pending indexed set.
        let spans = self
            .dispatch
            .as_ref()
            .filter(|s| s.active.is_empty() && s.images.is_none())
            .ok_or("incomplete direct heap placement set")?;
        let mut ranges = Vec::new();
        for (n, &(_, read)) in views.iter().enumerate() {
            let Read::Texture(owner, ..) = read else {
                return Err("expected a direct heap texture".into());
            };
            if let Some(p) = &owner.placement {
                ranges.push((p.range(Arc::as_ptr(owner) as usize), n));
            }
        }
        // A masked candidate can consult Activity without leaving a
        // storage contact. Do not choose a mask from just one pair outcome.
        self.handoffs.check_pair_mask(&ranges);
        spans.exclude(&self.activity, ranges, blocked)
    }
}

impl Spans {
    fn exclude(
        &self,
        activity: &Activity,
        mut ranges: Vec<(Range, usize)>,
        blocked: &mut [Option<IndexedBlock>],
    ) -> Result<(), String> {
        for &(r, n) in &ranges {
            if r.lo >= r.hi {
                return Err("empty placed allocation span".into());
            }
            if blocked[n].is_some() {
                continue;
            }
            // As in insert, mandatory spans are disjoint. Only their
            // last start below hi can overlap. Compare whole allocations.
            let prior = self.bounds.range((r.heap, 0)..(r.heap, r.hi)).next_back();
            if prior.is_some_and(|(&(_, lo), b)| {
                r.lo < b.end && (r.lo, r.hi, r.owner) != (lo, b.end, b.owner)
            }) {
                blocked[n] = Some(IndexedBlock::Operand);
            } else if activity.check_access(r).is_err() {
                blocked[n] = Some(IndexedBlock::Earlier);
            }
        }

        // Only independently admissible reads can compete. Each owner
        // has one immutable span, including across all views. In a connected
        // run with distinct owners every member touches a different owner.
        // Exclude them all. No choice depends on slot or discovery order.
        ranges.retain(|&(_, n)| blocked[n].is_none());
        ranges.sort_unstable_by_key(|&(r, _)| (r.heap, r.lo));
        let mut rest = &ranges[..];
        while let Some(&(first, _)) = rest.first() {
            let mut end = first.hi;
            let mut count = 1;
            let mut conflict = false;
            for &(r, _) in &rest[1..] {
                if r.heap != first.heap || r.lo >= end {
                    break;
                }
                end = end.max(r.hi);
                conflict |= r.owner != first.owner;
                count += 1;
            }
            if conflict {
                for &(_, n) in &rest[..count] {
                    blocked[n] = Some(IndexedBlock::Peer);
                }
            }
            rest = &rest[count..];
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(owner: usize, lo: u64, hi: u64) -> Range {
        Range {
            heap: 1,
            owner,
            lo,
            hi,
        }
    }

    #[test]
    fn every_subset_matches_pairwise_whole_allocation_checks() {
        // Equal starts, a nested interval, a chain across an earlier end,
        // touching ends, a duplicate view and a second heap. A simultaneous
        // mandatory operand and partially granted history can split runs.
        let a = r(1, 0, 12);
        let all = [
            a,
            r(2, 0, 2),
            r(3, 4, 5),
            r(4, 11, 16),
            r(5, 15, 24),
            r(6, 24, 25),
            a,
            Range {
                heap: 2,
                ..r(7, 0, 25)
            },
        ];
        for mandatory in [None, Some(a), Some(r(8, 12, 13))] {
            for history in [false, true] {
                let mut activity = Activity::default();
                if history {
                    let old = r(9, 14, 25);
                    activity.access(old).unwrap();
                    activity.barrier(Some(old), Some(all[4]));
                }
                let mut spans = Spans::default();
                if let Some(m) = mandatory {
                    spans.access(m, true, &mut activity).unwrap();
                }
                for mask in 0..1 << all.len() {
                    let mut base = [None; 8];
                    for (n, &v) in all.iter().enumerate() {
                        let mut one = Spans::default();
                        if let Some(m) = mandatory {
                            one.add(m, true).unwrap();
                        }
                        base[n] = if mask & (1 << n) == 0 {
                            Some(IndexedBlock::Texture)
                        } else if one.add(v, true).is_err() {
                            Some(IndexedBlock::Operand)
                        } else if activity.check_access(v).is_err() {
                            Some(IndexedBlock::Earlier)
                        } else {
                            None
                        };
                    }
                    let mut want = base;
                    for (i, a) in all.iter().enumerate() {
                        if base[i].is_none()
                            && all.iter().enumerate().any(|(j, b)| {
                                base[j].is_none()
                                    && a.heap == b.heap
                                    && a.owner != b.owner
                                    && a.lo < b.hi
                                    && b.lo < a.hi
                            })
                        {
                            want[i] = Some(IndexedBlock::Peer);
                        }
                    }
                    let mut order: Vec<_> = all.iter().copied().zip(0..).collect();
                    for _ in 0..2 {
                        let mut got = [None; 8];
                        for (n, b) in got.iter_mut().enumerate() {
                            *b = (mask & (1 << n) == 0).then_some(IndexedBlock::Texture);
                        }
                        spans.exclude(&activity, order.clone(), &mut got).unwrap();
                        assert_eq!(got, want, "subset {mask}, {mandatory:?}, {history}");
                        order.reverse();
                    }
                }
            }
        }
    }
}
