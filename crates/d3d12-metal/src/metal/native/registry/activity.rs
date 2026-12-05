//! A single ExecuteCommandLists call can contain several recorded lists.
//! Walk their *submitted* operands in order. In D3D's advanced model the
//! first use needs no activation, but two distinct uses of the same bytes
//! need an intervening alias barrier. A new Execute call starts fresh.
use super::{color::Read, handoff::Earlier};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    earlier: Option<Box<Evidence>>,
}

// Both proofs expire on precisely the same storage access. A possible
// reader for an actual RTV clear alone cannot justify a compute discard.
#[derive(Clone, Default)]
#[cfg_attr(test, derive(Debug, PartialEq))]
struct Evidence {
    compute: Option<Earlier>,
    color: Option<Read>,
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
    tagged: bool,
}

impl Activity {
    /// Invalidate cached indexed replay after grants, compatibility
    /// transfers or installing evidence that another access must consume.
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
                last.earlier = None;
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
                earlier: None,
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
            last.earlier = None;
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

    // Evidence is local to one recorded list. The ordinary explicit
    // barrier history always spans the entire Execute call.
    pub(super) fn begin_list(&mut self) {
        if std::mem::take(&mut self.tagged) {
            for last in self.spans.values_mut() {
                last.earlier = None;
            }
        }
    }

    fn evidence(&mut self, r: Range) -> Option<&mut Evidence> {
        let last = self.spans.get_mut(&(r.heap, r.lo))?;
        if last.owner != r.owner || last.end != r.hi || !last.allowed.is_empty() {
            return None;
        }
        self.tagged = true;
        self.barriers += 1;
        Some(last.earlier.get_or_insert_with(Default::default))
    }

    pub(super) fn remember(&mut self, r: Range, earlier: Earlier) {
        if let Some(e) = self.evidence(r) {
            e.compute = Some(earlier);
        }
    }

    pub(super) fn earlier(&self, r: Range) -> Option<(usize, Earlier)> {
        let last = self.spans.get(&(r.heap, r.lo))?;
        (last.end == r.hi && last.allowed.is_empty()).then_some(())?;
        Some((last.owner, last.earlier.as_ref()?.compute?))
    }

    /// Consume exactly one rejected interval, only after independently
    /// proving its ordered initialization. This creates no D3D grant.
    pub(super) fn initialized(
        &mut self,
        r: Range,
        old: usize,
        earlier: Earlier,
    ) -> Result<(), String> {
        if old == r.owner || self.earlier(r) != Some((old, earlier)) {
            return Err("placed image predecessor changed during admission".into());
        }
        let last = self.spans.get_mut(&(r.heap, r.lo)).unwrap();
        last.owner = r.owner;
        last.earlier = None;
        self.barriers += 1;
        Ok(())
    }

    pub(super) fn remember_color(&mut self, read: Read) {
        if let Some(e) = self.evidence(read.range) {
            e.color = Some(read);
        }
    }

    // Require the whole, intact old placement at the same base. A grow
    // must not take even a granted byte of another interval. A shrink
    // leaves the suffix occupied, without promising any surviving data.
    pub(super) fn clear_after_read(
        &mut self,
        next: Range,
        size: [u32; 2],
        start: usize,
    ) -> Option<Read> {
        let key = (next.heap, next.lo);
        let last = self.spans.get(&key)?;
        let read = last.earlier.as_ref()?.color?;
        let old = read.range;
        if next.lo >= next.hi
            || old.heap != next.heap
            || old.lo != next.lo
            || old.hi != last.end
            || old.owner != last.owner
            || old.owner == next.owner
            || !last.allowed.is_empty()
            || read.size == size
            || read.step < start
            || (next.hi > old.hi && self.overlaps(next.heap, old.hi, next.hi).next().is_some())
        {
            return None;
        }
        // Drop *both* image proofs before splitting. A fragment cannot
        // justify either a compute initialization or a second switch.
        let last = self.spans.get_mut(&key).unwrap();
        last.owner = next.owner;
        last.end = next.hi;
        last.earlier = None;
        if next.hi < old.hi {
            self.spans.insert(
                (old.heap, next.hi),
                Last {
                    end: old.hi,
                    owner: old.owner,
                    allowed: Vec::new(),
                    earlier: None,
                },
            );
        }
        self.barriers += 1;
        Some(read)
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
