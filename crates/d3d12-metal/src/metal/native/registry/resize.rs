//! Additional requirements for growth or return to a used volume.
//! Activity checks the intact prefix, including grants. A retired interval
//! can still have a contact in this Execute or work pending on another queue.
use super::{handoff::QueueId, invalidation::Scope, strict_native, Image, Pins, Range, Registry};
use std::sync::{atomic::Ordering, Arc};

#[derive(Clone, Copy)]
pub(super) struct Resize {
    pub(super) before: Range,
    pub(super) after: Range,
    // Both sizes may round to the same allocation span.
    growing: bool,
    // Only the direct, unconditional, whole-volume copy may replace
    // previously valid contents. Keep its exact source for publication.
    volume_input: Option<Range>,
}

impl Resize {
    pub(super) fn range_name(self) -> &'static str {
        if self.growing {
            "growing image"
        } else {
            "returning volume pair"
        }
    }

    fn larger(self) -> Range {
        if self.growing {
            self.after
        } else {
            self.before
        }
    }

    pub(super) fn overlaps(self, r: Range) -> bool {
        let span = self.larger();
        r.heap == span.heap && r.lo < span.hi && span.lo < r.hi
    }

    // The shared protection check already requires actual queue order.
    // A return acquires no extension and can follow a pending use of
    // either exact owner. No other interval may still be pending.
    pub(super) fn pending_conflict(self, r: Range) -> bool {
        self.overlaps(r) && r != self.before && (self.growing || r != self.after)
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
        self.track_resize(before, old, after, new, None)
    }

    // Called only after the direct store and its possible reader are linked.
    // No other contact, even a named endpoint or an inactive shader operand,
    // may supply an apparently empty tail by consuming an ordinary grant.
    pub(super) fn require_resize(
        &mut self,
        before: Range,
        old: Image,
        after: Range,
        new: Image,
        input: Range,
        submitted: bool,
    ) -> Result<(), String> {
        self.track_resize(before, old, after, new, new.volume.then_some(input))?;
        self.handoffs.protected.push(input);
        if !new.volume {
            if submitted {
                self.demand_invalidation(before, old, after, new, Scope::Ordinary)?;
            } else {
                self.handoffs.required.push(after.owner);
            }
        }
        Ok(())
    }

    fn track_resize(
        &mut self,
        before: Range,
        old: Image,
        after: Range,
        new: Image,
        volume_input: Option<Range>,
    ) -> Result<(), String> {
        // Only the direct whole-store proof supplies a volume input.
        // In particular require_growth_bounds cannot qualify a shrink.
        let growing = new.grows_from(old) && before.hi <= after.hi;
        let returning = volume_input.is_some() && new.replaces(old) && after.hi <= before.hi;
        let resize = Resize {
            before,
            after,
            growing,
            volume_input,
        };
        if !strict_native()
            || before.owner == after.owner
            || before.heap != after.heap
            || before.lo != after.lo
            || before.lo >= before.hi
            || after.lo >= after.hi
            || !(growing || returning)
            || self.retained_image(before, old).is_none()
            || self.retained_image(after, new).is_none()
        {
            return Err("resize requires two retained private native images".into());
        }
        if self.allocations.iter().any(|(&id, owner)| {
            owner.placement.as_ref().is_some_and(|p| {
                let r = p.range(id);
                r != before && r != after && resize.overlaps(r)
            })
        }) {
            return Err(format!(
                "another placement already contacted the {} range",
                resize.range_name()
            ));
        }
        // The larger interval covers the intact prefix too. Protect the
        // pair in both directions through physical and ordered
        // diagnosis, including aliases created after this admission.
        self.handoffs.protected.push(resize.larger());
        self.resizes.push(resize);
        Ok(())
    }

    // Recheck after every list has passed, under the common publication
    // lock. For color the ordinary freshness or confirmed-write check
    // still follows. For a volume the current full store makes *all*
    // incoming texels independent of earlier values. A dynamic origin
    // miss suppresses the entire dispatch, including sibling stores.
    pub(super) fn check_resizes(
        &mut self,
        queue: Option<&QueueId>,
        live: Option<&Registry>,
        reserved: impl Fn(usize) -> bool,
    ) -> Result<(), String> {
        for &Resize {
            before,
            after,
            volume_input,
            growing,
        } in &self.resizes
        {
            let action = if growing { "growth" } else { "return" };
            let q = queue
                .filter(|_| !self.invalidations.incomplete)
                .ok_or_else(|| {
                    format!(
                        "placed image {action} requires a fully tracked native queue submission"
                    )
                })?;
            for r in [before, after].into_iter().chain(volume_input) {
                let owner = &self.allocations[&r.owner];
                if !owner
                    .history
                    .as_ref()
                    .is_some_and(|h| h.ordered_or_fresh(q, owner.submitted.load(Ordering::Relaxed)))
                {
                    return Err(format!(
                        "placed image {action} requires ordered contacts on this queue for owner {:#x}",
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
