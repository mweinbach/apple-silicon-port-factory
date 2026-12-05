//! Additional requirements for a switch to a larger opaque image.
//! Activity checks the intact prefix, including grants. A retired interval
//! can still have a contact in this Execute or work pending on another queue.
use super::{handoff::QueueId, invalidation::Scope, strict_native, Image, Pins, Range, Registry};
use std::sync::{atomic::Ordering, Arc};

#[derive(Clone, Copy)]
pub(super) struct Growth {
    pub(super) before: Range,
    pub(super) after: Range,
    // Only the direct, unconditional, whole-volume copy may replace
    // previously valid contents. Keep its exact source for publication.
    volume_input: Option<Range>,
}

impl Growth {
    pub(super) fn overlaps(self, r: Range) -> bool {
        r.heap == self.after.heap && r.lo < self.after.hi && self.after.lo < r.hi
    }
}

impl Pins {
    // Other qualifiers must supply their own positive proof. In particular
    // an indirect tile write still needs a confirmed invalidation and a
    // GPU witness, regardless of whether the destination appears fresh.
    pub(super) fn require_growth_bounds(
        &mut self,
        before: Range,
        old: Image,
        after: Range,
        new: Image,
    ) -> Result<(), String> {
        self.track_growth(before, old, after, new, None)
    }

    // Called only after the direct store and its possible reader are linked.
    // No other contact, even a named endpoint or an inactive shader operand,
    // may supply an apparently empty tail by consuming an ordinary grant.
    pub(super) fn require_growth(
        &mut self,
        before: Range,
        old: Image,
        after: Range,
        new: Image,
        input: Range,
        renewal: bool,
    ) -> Result<(), String> {
        self.track_growth(before, old, after, new, new.volume.then_some(input))?;
        self.handoffs.protected.push(input);
        if !new.volume {
            if renewal {
                self.demand_invalidation(before, old, after, new, Scope::Ordinary)?;
            } else {
                self.handoffs.required.push(after.owner);
            }
        }
        Ok(())
    }

    fn track_growth(
        &mut self,
        before: Range,
        old: Image,
        after: Range,
        new: Image,
        volume_input: Option<Range>,
    ) -> Result<(), String> {
        let grow = Growth {
            before,
            after,
            volume_input,
        };
        if !strict_native()
            || before.owner == after.owner
            || before.heap != after.heap
            || before.lo != after.lo
            || before.lo >= before.hi
            || before.hi > after.hi
            || !new.grows_from(old)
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
        // The larger interval covers the intact prefix too. Protect the
        // pair in both directions through physical and ordered
        // diagnosis, including aliases created after this admission.
        self.handoffs.protected.push(after);
        self.growth.push(grow);
        Ok(())
    }

    // Recheck after every list has passed, under the common publication
    // lock. For color the ordinary freshness or confirmed-write check
    // still follows. For a volume the current full store makes *all*
    // incoming texels independent of earlier values. A dynamic origin
    // miss suppresses the entire dispatch, including sibling stores.
    pub(super) fn check_growth(
        &mut self,
        queue: Option<&QueueId>,
        live: Option<&Registry>,
        reserved: impl Fn(usize) -> bool,
    ) -> Result<(), String> {
        for &Growth {
            before,
            after,
            volume_input,
        } in &self.growth
        {
            let q = queue
                .filter(|_| !self.invalidations.incomplete)
                .ok_or("placed image growth requires a fully tracked native queue submission")?;
            for r in [before, after].into_iter().chain(volume_input) {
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
            if volume_input.is_some()
                && self.allocations[&after.owner]
                    .submitted
                    .load(Ordering::Relaxed)
            {
                self.handoff_warnings.push(format!(
                    "compatibility placed image reuse of volume owner {:#x} after prior contacts on this queue. The required full store replaces even previously valid texels. No prior invalidation inferred. Reads of invalidated aliases have no promised value and can affect the result",
                    after.owner
                ));
            }
            if before.hi < after.hi {
                // Include padding. Never infer a free suffix from logical
                // dimensions, the alias bit, or a retirement epoch.
                let live = live.ok_or("growth requires the live placement registry")?;
                let p = self.allocations[&after.owner].placement.as_ref().unwrap();
                let tracker = p.heap.placed_spans.lock().unwrap();
                for (_, lo, hi, flag) in &tracker.live {
                    if *lo >= after.hi || *hi <= before.hi || Arc::ptr_eq(flag, &p.alias) {
                        continue;
                    }
                    // An idle same-base object owns no bytes in this
                    // Execute. Verify the exact registration under the
                    // registry read lock. Never add it to the contact set,
                    // grant it access, or infer an invalidation. The flight
                    // check also covers released and newly created aliases.
                    let reject = || {
                        format!(
                        "another live placement [{lo:#x},{hi:#x}) occupies the growing image extension or lacks proven idle history"
                    )
                    };
                    if *lo != after.lo {
                        return Err(reject());
                    }
                    let idle = live
                        .placed_images
                        .get(&(Arc::as_ptr(flag) as usize))
                        .ok_or_else(reject)?
                        .live()?;
                    let id = Arc::as_ptr(&idle) as usize;
                    let other = idle.placement.as_ref().ok_or_else(reject)?;
                    if !Arc::ptr_eq(&other.alias, flag)
                        || !Arc::ptr_eq(&other.heap, &p.heap)
                        || other.span != (*lo, *hi)
                        || self.allocations.contains_key(&id)
                        || reserved(id)
                        || !idle.history.as_ref().is_some_and(|h| {
                            h.ordered_or_fresh(q, idle.submitted.load(Ordering::Relaxed))
                        })
                    {
                        return Err(reject());
                    }
                }
            }
        }
        Ok(())
    }
}
