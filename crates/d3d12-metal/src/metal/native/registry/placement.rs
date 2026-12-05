//! A placement stays alive with the lease. A second texture may reserve the
//! same bytes for use on the other side of a D3D aliasing barrier. For a
//! draw or dispatch we check the complete set of reachable placements.
//! The caller still owns synchronization and initialization between uses.
use super::Pins;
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
    pub(super) texture: bool,
}

impl Placement {
    pub(super) fn check(&self, owner: usize, dispatch: Option<&mut Spans>) -> Result<(), String> {
        // A texture ID identifies a particular Metal object. A buffer VA may
        // instead name several objects. Keep rejecting the latter even if
        // only one range occurs in the shader's bindings.
        if (!self.texture || dispatch.is_none()) && self.alias.load(Ordering::Acquire) {
            return Err("overlapping placed allocation".into());
        }
        if let Some(spans) = dispatch {
            spans.add(Arc::as_ptr(&self.heap) as usize, self.span, owner)?;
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
    fn add(&mut self, heap: usize, (lo, hi): (u64, u64), owner: usize) -> Result<(), String> {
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
                return Ok(());
            }
            if lo < end {
                return Err(format!(
                    "overlapping placed allocations in one operation ({start:#x}..{end:#x} and {lo:#x}..{hi:#x})"
                ));
            }
        }
        self.0.insert((heap, lo), (hi, owner));
        Ok(())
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
