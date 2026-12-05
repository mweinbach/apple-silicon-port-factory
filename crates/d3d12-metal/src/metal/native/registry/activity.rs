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
pub(super) struct Activity(BTreeMap<(usize, u64), Last>);

impl Activity {
    fn overlaps(
        &self,
        heap: usize,
        lo: u64,
        hi: u64,
    ) -> impl Iterator<Item = (&(usize, u64), &Last)> {
        let start = self
            .0
            .range((heap, 0)..(heap, lo))
            .next_back()
            .filter(|(_, last)| last.end > lo)
            .map_or(lo, |(&(_, start), _)| start);
        self.0.range((heap, start)..(heap, hi))
    }

    // Split only the affected bytes. For example two adjacent resources
    // may each hand their part of a larger allocation to a new owner.
    fn edit(&mut self, heap: usize, lo: u64, hi: u64, mut keep: impl FnMut(&mut Last) -> bool) {
        if lo >= hi {
            return;
        }
        let keys: Vec<_> = self.overlaps(heap, lo, hi).map(|(&key, _)| key).collect();
        for key in keys {
            let mut last = self.0.remove(&key).unwrap();
            if key.1 < lo {
                self.0.insert(
                    key,
                    Last {
                        end: lo,
                        ..last.clone()
                    },
                );
            }
            if last.end > hi {
                self.0.insert((heap, hi), last.clone());
                last.end = hi;
            }
            if keep(&mut last) {
                self.0.insert((heap, key.1.max(lo)), last);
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
        if let Some(last) = self.0.get_mut(&(heap, lo)) {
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
        self.0.insert(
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
        let r = match (before, after) {
            (None, None) => return self.0.clear(),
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
