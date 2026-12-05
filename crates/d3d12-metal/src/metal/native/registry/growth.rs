//! Additional requirements for a direct switch to a larger opaque image.
//! Activity checks the intact prefix, including grants. A retired interval
//! can still have a contact in this Execute or work pending on another queue.
use super::{handoff::QueueId, invalidation::Scope, strict_native, Image, Pins, Range};
use std::sync::{atomic::Ordering, Arc};

#[derive(Clone, Copy)]
pub(super) struct Growth {
    pub(super) before: Range,
    pub(super) after: Range,
}

impl Growth {
    pub(super) fn overlaps(self, r: Range) -> bool {
        r.heap == self.after.heap && r.lo < self.after.hi && self.after.lo < r.hi
    }
}

impl Pins {
    // Called only after the direct store and its possible reader are linked.
    // No other contact, even a named endpoint or an inactive shader operand,
    // may supply an apparently empty tail by consuming an ordinary grant.
    pub(super) fn require_growth(
        &mut self,
        before: Range,
        old: Image,
        after: Range,
        new: Image,
        renewal: bool,
    ) -> Result<(), String> {
        let grow = Growth { before, after };
        if !strict_native()
            || self.retained_image(before, old).is_none()
            || self.retained_image(after, new).is_none()
        {
            return Err("growth requires two retained private native images".into());
        }
        if self.allocations.iter().any(|(&id, owner)| {
            owner.placement.as_ref().is_some_and(|p| {
                let r = p.range(id);
                r != before && r != after && grow.overlaps(r)
            })
        }) {
            return Err("another placement already contacted the growing image range".into());
        }
        if renewal {
            self.demand_invalidation(before, old, after, new, Scope::Ordinary)?;
        } else {
            self.handoffs.required.push(after.owner);
        }
        self.growth.push(grow);
        Ok(())
    }

    // Recheck after every list has passed, under the common publication
    // lock. The ordinary freshness or confirmed-write check still follows.
    pub(super) fn check_growth(&self, queue: Option<&QueueId>) -> Result<(), String> {
        for &Growth { before, after } in &self.growth {
            let q = queue
                .filter(|_| !self.invalidations.incomplete)
                .ok_or("placed image growth requires a fully tracked native queue submission")?;
            for r in [before, after] {
                let owner = &self.allocations[&r.owner];
                if !owner
                    .history
                    .as_ref()
                    .is_some_and(|h| h.ordered_or_fresh(q, owner.submitted.load(Ordering::Relaxed)))
                {
                    return Err(format!(
                        "placed image growth requires ordered contacts on this queue for owner {:#x}",
                        r.owner
                    ));
                }
            }
            if before.hi < after.hi {
                // Include padding. Never infer a free suffix from logical
                // dimensions, the alias bit, or a retirement epoch.
                let p = self.allocations[&after.owner].placement.as_ref().unwrap();
                let tracker = p.heap.placed_spans.lock().unwrap();
                if tracker.live.iter().any(|(_, lo, hi, flag)| {
                    *lo < after.hi && before.hi < *hi && !Arc::ptr_eq(flag, &p.alias)
                }) {
                    return Err(
                        "another live placement occupies the growing image extension".into(),
                    );
                }
            }
        }
        Ok(())
    }
}
