//! A single ExecuteCommandLists call can contain several recorded lists.
//! Walk their *submitted* operands in order. In D3D's advanced model the
//! first use needs no activation, but two distinct uses of the same bytes
//! need an intervening alias barrier. A new Execute call starts fresh.
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug)]
pub(super) struct Range {
    pub heap: usize,
    pub lo: u64,
    pub hi: u64,
    pub owner: usize,
}

// Disjoint intervals. A named barrier can allow several possible successors
// before the next real access. That access consumes all earlier permissions
// for its bytes. A barrier is not itself an access.
#[derive(Clone)]
#[cfg_attr(test, derive(Debug, PartialEq))]
struct Last {
    end: u64,
    owner: usize,
    allowed: Vec<usize>,
}

impl Last {
    fn permits(&self, id: usize) -> bool {
        self.owner == id || self.allowed.contains(&id)
    }
}

#[derive(Default)]
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(super) struct Activity {
    spans: BTreeMap<(usize, u64), Last>,
    barriers: usize,
}

impl Activity {
    /// After a successful access only a barrier can let another owner
    /// use any of its bytes. Count even partial grants and wildcards.
    pub(super) fn barriers(&self) -> usize {
        self.barriers
    }

    fn overlaps(
        &self,
        heap: usize,
        lo: u64,
        hi: u64,
    ) -> impl Iterator<Item = (&(usize, u64), &Last)> {
        let start = self
            .spans
            .range((heap, 0)..(heap, lo))
            .next_back()
            .filter(|(_, last)| last.end > lo)
            .map_or(lo, |(&(_, start), _)| start);
        self.spans.range((heap, start)..(heap, hi))
    }

    // Split only the affected bytes. For example two adjacent resources
    // may each hand their part of a larger allocation to a new owner.
    fn edit(&mut self, heap: usize, lo: u64, hi: u64, mut keep: impl FnMut(&mut Last) -> bool) {
        if lo >= hi {
            return;
        }
        let keys: Vec<_> = self.overlaps(heap, lo, hi).map(|(&key, _)| key).collect();
        for key in keys {
            let mut last = self.spans.remove(&key).unwrap();
            if key.1 < lo {
                self.spans.insert(
                    key,
                    Last {
                        end: lo,
                        ..last.clone()
                    },
                );
            }
            if last.end > hi {
                self.spans.insert((heap, hi), last.clone());
                last.end = hi;
            }
            if keep(&mut last) {
                self.spans.insert((heap, key.1.max(lo)), last);
            }
        }
    }

    pub(super) fn access(&mut self, r: Range) -> Result<(), String> {
        let Range {
            heap,
            lo,
            hi,
            owner,
        } = r;
        if lo >= hi {
            return Err("empty placed allocation span".into());
        }
        if let Some(last) = self.spans.get_mut(&(heap, lo)) {
            if last.end == hi && last.permits(owner) {
                last.owner = owner;
                last.allowed.clear();
                return Ok(());
            }
        }
        if let Some(((_, start), last)) =
            self.overlaps(heap, lo, hi).find(|(_, v)| !v.permits(owner))
        {
            return Err(format!(
                "overlapping placed allocations without a matching aliasing barrier in this submission ({start:#x}..{:#x} then {lo:#x}..{hi:#x})",
                last.end
            ));
        }
        self.edit(heap, lo, hi, |_| false);
        self.spans.insert(
            (heap, lo),
            Last {
                end: hi,
                owner,
                allowed: Vec::new(),
            },
        );
        Ok(())
    }

    pub(super) fn barrier(&mut self, before: Option<Range>, after: Option<Range>) {
        // Bounded by the number of recorded steps in this submission.
        self.barriers += 1;
        let r = match (before, after) {
            (None, None) => return self.spans.clear(),
            (Some(r), None) | (None, Some(r)) => r,
            (Some(a), Some(b)) if a.heap == b.heap => Range {
                lo: a.lo.max(b.lo),
                hi: a.hi.min(b.hi),
                ..a
            },
            _ => return,
        };
        self.edit(r.heap, r.lo, r.hi, |last| {
            if before.is_some_and(|b| !last.permits(b.owner)) {
                return true;
            }
            let Some(next) = after else { return false };
            if !last.permits(next.owner) {
                last.allowed.push(next.owner);
            }
            true
        });
    }
}

impl Activity {
    /// The copy consumed all grants on its source. A larger clear must
    /// not also acquire an adjacent live interval. On shrink, leave the
    /// source suffix for the normal barrier and access checks.
    pub(super) fn sole_depth_source(&self, before: Range, after: Range) -> bool {
        if before.heap != after.heap
            || before.lo != after.lo
            || before.owner == after.owner
            || before.lo >= before.hi
            || after.lo >= after.hi
        {
            return false;
        }
        let mut overlaps = self.overlaps(after.heap, after.lo, after.hi);
        matches!(overlaps.next(), Some(((_, start), last))
            if *start == before.lo && last.end == before.hi && last.owner == before.owner
                && last.allowed.is_empty())
            && overlaps.next().is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Range = Range {
        heap: 1,
        lo: 4,
        hi: 12,
        owner: 1,
    };
    const B: Range = Range {
        owner: 2,
        lo: 0,
        hi: 8,
        ..A
    };
    const C: Range = Range {
        owner: 3,
        lo: 8,
        hi: 16,
        ..A
    };

    #[test]
    fn depth_resize_requires_one_exact_active_source() {
        let mut s = Activity::default();
        let small = Range { owner: 2, hi: 8, ..A };
        let large = Range { hi: 16, ..small };
        assert!(!s.sole_depth_source(A, small));
        s.access(A).unwrap();
        assert!(s.sole_depth_source(A, small));
        assert!(s.sole_depth_source(A, large));
        for other in [A, B, C, Range { heap: 2, ..small }, Range { hi: A.lo, ..small }] {
            assert!(!s.sole_depth_source(A, other));
        }
        assert!(!s.sole_depth_source(Range { hi: 10, ..A }, small));
        let tail = Range { lo: A.hi, ..C };
        s.access(tail).unwrap();
        assert!(!s.sole_depth_source(A, large));
        assert!(s.sole_depth_source(A, small));
        s.barrier(Some(A), Some(small));
        assert!(!s.sole_depth_source(A, small));
        s.access(small).unwrap();
        assert!(s.access(A).is_err());
        assert!(s.access(Range { lo: small.hi, hi: A.hi, ..C }).is_err());
        s.access(tail).unwrap();
    }

    #[test]
    fn partial_transfers_leave_the_rest_active() {
        let mut s = Activity::default();
        s.access(A).unwrap();
        s.barrier(Some(A), Some(B));
        s.access(B).unwrap();
        assert!(s.access(C).is_err());
        s.barrier(Some(A), Some(C));
        s.access(C).unwrap();
        s.barrier(Some(B), Some(A));
        assert!(s.access(A).is_err());
        s.barrier(Some(C), Some(A));
        s.access(A).unwrap();
        assert!(s.access(B).is_err());
    }

    #[test]
    fn wildcards_scope_each_endpoint_and_a_real_access_consumes_grants() {
        let mut s = Activity::default();
        let foreign = Range { heap: 2, ..A };
        let d = Range { owner: 4, ..A };
        s.access(A).unwrap();
        s.access(foreign).unwrap();
        s.barrier(Some(B), Some(A));
        s.barrier(Some(foreign), Some(d));
        assert!(s.access(d).is_err());
        s.barrier(None, Some(d));
        assert!(s.access(B).is_err());
        s.access(A).unwrap();
        assert!(s.access(d).is_err());
        s.barrier(Some(A), None);
        s.access(d).unwrap();
        assert!(s.access(Range { heap: 2, ..d }).is_err());
        s.barrier(None, None);
        s.access(Range { heap: 2, ..d }).unwrap();
    }
}
