//! Additional requirements for ordered changes of image extent.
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
    initialization: Initialization,
}

#[derive(Clone, Copy)]
enum Initialization {
    // The caller supplies its own positive proof. Bounds alone can never
    // authorize a partial store or spend the returning volume exception.
    Growth,
    GatherPair,
    Volume(Range),
    WholeClear,
    RenderLoad,
}

impl Resize {
    pub(super) fn range_name(self) -> &'static str {
        if self.growing {
            "growing image"
        } else if matches!(self.initialization, Initialization::Volume(_)) {
            "returning volume pair"
        } else {
            "shrinking image"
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
    // Only a returning volume may follow a pending use of either exact
    // owner. A whole clear retains the stricter growth rule both ways.
    pub(super) fn pending_conflict(self, r: Range) -> bool {
        let returning = !self.growing && matches!(self.initialization, Initialization::Volume(_));
        self.overlaps(r) && r != self.before && (!returning || r != self.after)
    }

    fn check_contacts(self, keep: &Pins) -> Result<(), String> {
        if keep.allocations.iter().any(|(&id, owner)| {
            owner.placement.as_ref().is_some_and(|p| {
                let r = p.range(id);
                r != self.before && r != self.after && self.overlaps(r)
            })
        }) {
            return Err(format!(
                "another placement already contacted the {} range",
                self.range_name()
            ));
        }
        Ok(())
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
        self.track_resize(before, old, after, new, Initialization::Growth)
    }

    // Called only for a real, ordered whole clear of the incoming image.
    pub(super) fn require_clear_bounds(
        &mut self,
        before: Range,
        old: Image,
        after: Range,
        new: Image,
    ) -> Result<(), String> {
        self.track_resize(before, old, after, new, Initialization::WholeClear)
    }

    pub(super) fn require_render_resize(
        &mut self,
        before: Range,
        old: Image,
        after: Range,
        new: Image,
    ) -> Result<(), String> {
        self.track_resize(before, old, after, new, Initialization::RenderLoad)?;
        self.demand_invalidation(before, old, after, new, Scope::Ordinary)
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
        let init = if new.volume {
            Initialization::Volume(input)
        } else {
            Initialization::Growth
        };
        self.track_resize(before, old, after, new, init)?;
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
        initialization: Initialization,
    ) -> Result<(), String> {
        let resize = self.prove_resize(before, old, after, new, initialization)?;
        // The larger interval covers the intact prefix and all padding.
        self.handoffs.protected.push(resize.larger());
        self.resizes.push(resize);
        Ok(())
    }

    fn prove_resize(
        &self,
        before: Range,
        old: Image,
        after: Range,
        new: Image,
        initialization: Initialization,
    ) -> Result<Resize, String> {
        // The mandatory tile and sampled-store bounds checks remain growth only.
        let (grows, shrinks) = match initialization {
            // Invalidation is for the overlapping opaque resource in either
            // direction. A sample tells us nothing about individual bytes.
            Initialization::RenderLoad => match old.render_size().zip(new.render_size()) {
                Some(([w, h], [x, y])) => (w < x && h < y, x < w && y < h),
                None => (false, false),
            },
            Initialization::Growth => (new.grows_from(old), false),
            Initialization::GatherPair | Initialization::WholeClear | Initialization::Volume(_) => {
                (new.grows_from(old), new.replaces(old))
            }
        };
        let growing = grows && before.hi <= after.hi;
        let shrinking = shrinks && after.hi <= before.hi;
        let resize = Resize {
            before,
            after,
            growing,
            initialization,
        };
        if !strict_native()
            || before.owner == after.owner
            || before.heap != after.heap
            || before.lo != after.lo
            || before.lo >= before.hi
            || after.lo >= after.hi
            || !(growing || shrinking)
            || self.retained_image(before, old).is_none()
            || self.retained_image(after, new).is_none()
        {
            return Err("resize requires two retained private native images".into());
        }
        resize.check_contacts(self)?;
        Ok(resize)
    }

    // Test the optional positive path without changing the independently
    // admitted empty path, even if some other resize was already required.
    pub(super) fn prove_pair_resize(
        &self,
        before: Range,
        old: Image,
        after: Range,
        new: Image,
        queue: &QueueId,
        live: &Registry,
        reserved: impl Fn(usize) -> bool,
    ) -> Result<Resize, String> {
        let resize = self.prove_resize(before, old, after, new, Initialization::GatherPair)?;
        self.validate_resizes(
            &[resize],
            Some(queue),
            Some(live),
            reserved,
            &mut Vec::new(),
        )?;
        Ok(resize)
    }

    // Recheck after every list has passed, under the common publication
    // lock. For partial stores the ordinary freshness or confirmed-write
    // check still follows. For a volume the current full store makes *all*
    // incoming texels independent of earlier values. A dynamic origin
    // miss suppresses the entire dispatch, including sibling stores.
    pub(super) fn check_resizes(
        &mut self,
        queue: Option<&QueueId>,
        live: Option<&Registry>,
        reserved: impl Fn(usize) -> bool,
    ) -> Result<(), String> {
        let mut warnings = Vec::new();
        self.validate_resizes(&self.resizes, queue, live, reserved, &mut warnings)?;
        self.handoff_warnings.extend(warnings);
        Ok(())
    }

    fn validate_resizes(
        &self,
        resizes: &[Resize],
        queue: Option<&QueueId>,
        live: Option<&Registry>,
        reserved: impl Fn(usize) -> bool,
        warnings: &mut Vec<String>,
    ) -> Result<(), String> {
        for &resize in resizes {
            let Resize {
                before,
                after,
                growing,
                initialization,
            } = resize;
            let volume_input = match initialization {
                Initialization::Volume(input) => Some(input),
                Initialization::Growth => None,
                Initialization::GatherPair
                | Initialization::WholeClear
                | Initialization::RenderLoad => {
                    // A later list, named endpoint or inactive operand can
                    // introduce a third owner even on the retained suffix.
                    resize.check_contacts(self)?;
                    None
                }
            };
            let action = if growing {
                "growth"
            } else if volume_input.is_some() {
                "return"
            } else {
                "shrink"
            };
            let q = queue
                .filter(|_| !self.invalidations.incomplete)
                .ok_or_else(|| {
                    format!(
                        "placed image {action} requires a fully tracked native queue submission"
                    )
                })?;
            let render = matches!(initialization, Initialization::RenderLoad);
            // Growth keeps its original extension check. For a returning
            // gather the old allocation remains occupied on the empty path.
            // Verify all registrations over it, even for equal rounded sizes.
            let returning = !growing && matches!(initialization, Initialization::GatherPair);
            let whole = render || returning;
            for r in [before, after].into_iter().chain(volume_input) {
                let owner = &self.allocations[&r.owner];
                if !owner.history.as_ref().is_some_and(|h| {
                    (!whole || h.continuous())
                        && h.ordered_or_fresh(q, owner.submitted.load(Ordering::Relaxed))
                }) {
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
                warnings.push(format!(
                    "compatibility placed image reuse of volume owner {:#x} after prior contacts on this queue. The required full store replaces even previously valid texels. No prior invalidation inferred. Reads of invalidated aliases have no promised value and can affect the result",
                    after.owner
                ));
            }
            if before.hi < after.hi || whole {
                // Include padding. Never infer a free suffix from logical
                // dimensions, the alias bit, or a retirement epoch.
                let live = live.ok_or("resize requires the live placement registry")?;
                let p = self.allocations[&after.owner].placement.as_ref().unwrap();
                let tracker = p.heap.placed_spans.lock().unwrap();
                let lower = if whole { after.lo } else { before.hi };
                let upper = resize.larger().hi;
                let proof = if render {
                    "render Load"
                } else {
                    "returning gather"
                };
                if whole && tracker.ever_retired {
                    return Err(format!(
                        "{proof} cannot reconstruct a retired placement's history"
                    ));
                }
                let mut found = [false; 2];
                let mut images = std::collections::HashSet::new();
                for (_, lo, hi, flag) in &tracker.live {
                    if *lo >= upper || *hi <= lower || (!whole && Arc::ptr_eq(flag, &p.alias)) {
                        continue;
                    }
                    // An idle same-base object owns no bytes in this
                    // Execute. Verify the exact registration under the
                    // registry read lock. Never add it to the contact set,
                    // grant it access, or infer an invalidation. The flight
                    // check also covers released and newly created aliases.
                    let reject = || {
                        let span = if render {
                            "protected render range"
                        } else if returning {
                            "protected gather range"
                        } else {
                            "growing image extension"
                        };
                        format!("another live placement [{lo:#x},{hi:#x}) occupies the {span} or lacks proven idle history")
                    };
                    if *lo != after.lo || lo >= hi {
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
                    {
                        return Err(reject());
                    }
                    let history = idle.history.as_ref().ok_or_else(reject)?;
                    if whole {
                        let image = if render {
                            history.render_image()
                        } else {
                            let target = self.allocations[&after.owner].history.as_ref().unwrap();
                            history.pair_image(target)
                        }
                        .ok_or_else(reject)?;
                        if !images.insert(image) {
                            return Err(format!("{proof} cannot ignore an equivalent placement"));
                        }
                        let pair = [before, after];
                        if let Some(i) = pair.iter().position(|&r| r == other.range(id)) {
                            if found[i] || !Arc::ptr_eq(&idle, &self.allocations[&id]) {
                                return Err(reject());
                            }
                            found[i] = true;
                            continue;
                        }
                    }
                    if self.allocations.contains_key(&id)
                        || reserved(id)
                        || history.render_target.is_some() != render
                        || (whole && !history.continuous())
                        || !history.ordered_or_fresh(q, idle.submitted.load(Ordering::Relaxed))
                    {
                        return Err(reject());
                    }
                }
                if whole && found != [true; 2] {
                    return Err(format!("{proof} requires both live placement identities"));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::depth_history::tracked_contacts;
    use super::*;

    // Real placements are aligned. Isolate the suffix and pending checks
    // from live registration (which would also reject a shifted alias).
    #[test]
    fn returning_pair_includes_the_last_byte() {
        let before = Range {
            heap: 1,
            lo: 8,
            hi: 32,
            owner: 1,
        };
        let after = Range {
            hi: 16,
            owner: 2,
            ..before
        };
        let resize = Resize {
            before,
            after,
            growing: false,
            initialization: Initialization::GatherPair,
        };
        assert!(!resize.pending_conflict(before));
        assert!(resize.pending_conflict(after));
        for (lo, hit) in [(7, false), (8, true), (16, true), (31, true), (32, false)] {
            let alias = Range {
                lo,
                hi: lo + 1,
                owner: 3,
                ..before
            };
            assert_eq!(resize.pending_conflict(alias), hit);
            let mut contacts = tracked_contacts();
            let cut = contacts.render_cut().unwrap();
            contacts.touch(alias);
            assert_eq!(contacts.pair_suffix(cut, resize, &[after]), !hit);
            let cut = contacts.render_cut().unwrap();
            contacts.named(alias);
            assert_eq!(contacts.pair_suffix(cut, resize, &[after]), !hit);
        }
    }
}
