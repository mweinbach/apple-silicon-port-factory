//! A shrinking transfer can have an earlier invalidator distinct from
//! its last possible reader. A tile still needs its own GPU result. A
//! full sampled overwrite still needs its complete direct store proof.
use super::{
    Confirmed, Demand, Operation, Pending, Pins, Queue, QueueId, Range, Registry, Resident, Scope,
    State,
};
use std::{
    collections::{HashMap, HashSet},
    sync::{atomic::Ordering, Arc, Mutex, OnceLock, Weak},
};

// A missing recording or opaque operation could define any placed image,
// including one absent from its reported contacts. Revoke *every* existing
// creation stamp on publication. Overlapping gaps share one lease until
// the last submission retires. A placement created during that interval
// can never prove this history. No frame counter, reset or queue assumption.
#[derive(Default)]
struct Tracking {
    continuous: Option<Arc<()>>,
    pending: Weak<()>,
}

impl Tracking {
    fn registration(&mut self) -> Weak<()> {
        if self.pending.strong_count() != 0 {
            return Weak::new();
        }
        Arc::downgrade(self.continuous.get_or_insert_with(Default::default))
    }

    fn gap(&mut self) -> Arc<()> {
        self.continuous = None;
        let lease = self.pending.upgrade().unwrap_or_default();
        self.pending = Arc::downgrade(&lease);
        lease
    }
}

static TRACKING: Mutex<Tracking> = Mutex::new(Tracking {
    continuous: None,
    pending: Weak::new(),
});

pub(super) fn registration() -> Weak<()> {
    TRACKING.lock().unwrap().registration()
}

pub(super) fn untracked_submission() -> Arc<()> {
    TRACKING.lock().unwrap().gap()
}

pub(super) struct Candidate {
    protected: Vec<Range>,
    proof: Option<Proof>,
}

struct Proof {
    // A witness supplies history only. Pin its registration separately
    // so it never gains a synthetic contact in this Execute.
    writer: Arc<Resident>,
    span: Range,
    warning: String,
    // Only a tiled dispatch has a conditional notice filled by the GPU report.
    success: Option<Arc<OnceLock<String>>>,
}

impl Pins {
    pub(in crate::metal::native) fn holds_untracked_work(&self) -> bool {
        self.invalidations.gap.is_some()
    }

    pub(in crate::metal::native::registry) fn require_sibling_candidate(
        &mut self,
        incoming: usize,
        protected: impl Iterator<Item = Range>,
    ) -> Result<(), String> {
        let d = self
            .invalidations
            .demands
            .get_mut(&incoming)
            .ok_or("missing image history request")?;
        d.sibling = Some(Box::new(Candidate {
            protected: protected.collect(),
            proof: None,
        }));
        Ok(())
    }

    // Under the same live registry read and publication lock as check().
    // Only stage extra reservations when the ordinary proof is missing.
    // The subsequent Flight checks cover releases, new overlapping owners
    // and unknown work in either direction through physical diagnosis.
    pub(in crate::metal::native::registry) fn select_siblings(
        &mut self,
        queue: Option<&QueueId>,
        live: Option<&Registry>,
        reserved: impl Fn(usize) -> bool,
    ) {
        if self.invalidations.demands.is_empty()
            || self.invalidations.incomplete
            || !super::super::strict_native()
        {
            return;
        }
        let (Some(q), Some(live)) = (queue, live) else {
            return;
        };
        for d in self.invalidations.demands.values_mut() {
            if d.sibling.is_none() {
                continue;
            }
            if let Some(proof) = find_clear(d, q, live, &self.allocations, &reserved) {
                let candidate = d.sibling.as_mut().unwrap();
                self.handoffs.protected.append(&mut candidate.protected);
                self.handoffs.protected.push(proof.span);
                candidate.proof = Some(proof);
            }
        }
    }
}

impl State {
    fn clear_after(&self, queue: &Queue, last: u64) -> Option<&Confirmed> {
        let w = self.whole_clear.as_ref()?;
        (matches!(w.kind, Operation::Clear(_))
            && w.complete
            && w.queue.ptr_eq(queue)
            && w.begin > last)
            .then_some(w)
    }
}

fn find_clear(
    demand: &Demand,
    queue: &QueueId,
    live: &Registry,
    contacts: &HashMap<usize, Arc<Resident>, impl std::hash::BuildHasher>,
    reserved: impl Fn(usize) -> bool,
) -> Option<Proof> {
    let q = Arc::downgrade(queue);
    let old = demand.before.history.as_ref()?;
    let incoming = demand.after.history.as_ref()?;
    let (reader_write, last) = {
        let a = old.state.lock().unwrap();
        let b = incoming.state.lock().unwrap();
        let ordinary = match demand.scope {
            Scope::Ordinary => a.invalidates(&b, queue, Scope::Ordinary).is_some(),
            Scope::FullSample => a.sample_history(&b, &q).is_some(),
        };
        if ordinary {
            return None;
        }
        a.ordered_end(&q)?;
        // Retain the existing positive write requirement on the reader.
        // It supplies provenance only. A separate real clear must still
        // fall strictly after *every* possible incoming contact.
        let w = a.latest(demand.scope)?;
        if !w.complete || !w.queue.ptr_eq(&q) {
            return None;
        }
        // In the sampled case keep a distinct earlier reader admission.
        // Its stamp is a provenance filter only. The independent clear
        // below supplies the actual ordering against the incoming enqueue.
        if demand.scope == Scope::FullSample && w.begin >= b.last.as_ref()?.begin {
            return None;
        }
        (w.begin, b.ordered_end(&q)?)
    };
    let base = demand.before.placement.as_ref()?;
    let target = demand.after.placement.as_ref()?;
    let tracker = base.heap.placed_spans.lock().unwrap();
    // All live allocations on this private heap must be distinct,
    // same-base, single opaque color images. Check dormant images too.
    // Reject any retirement, even after the short alias hint has aged out.
    if tracker.ever_retired {
        return None;
    }
    let mut images = HashSet::new();
    let mut pair = (false, false);
    let mut latest = 0;
    let mut result = None;
    for (_, lo, hi, flag) in &tracker.live {
        let owner = live
            .placed_images
            .get(&(Arc::as_ptr(flag) as usize))?
            .live()
            .ok()?;
        let id = Arc::as_ptr(&owner) as usize;
        let p = owner.placement.as_ref()?;
        let h = owner.history.as_ref()?;
        if *lo != base.span.0
            || lo >= hi
            || !Arc::ptr_eq(&p.alias, flag)
            || !Arc::ptr_eq(&p.heap, &base.heap)
            || p.span != (*lo, *hi)
            || h.tracked.strong_count() == 0
            || !images.insert(h.image)
            || !h.ordered_or_fresh(queue, owner.submitted.load(Ordering::Relaxed))
        {
            return None;
        }
        if Arc::ptr_eq(&owner, &demand.after) {
            pair.1 = true;
            continue;
        }
        if !incoming.image.replaces(h.image) && !h.image.replaces(incoming.image) {
            return None;
        }
        if Arc::ptr_eq(&owner, &demand.before) {
            pair.0 = true;
            continue;
        }
        if contacts.contains_key(&id) || reserved(id) {
            return None;
        }
        // A complete clear on a non-equivalent opaque placement invalidates
        // the entire overlapping image, even if it writes a proper subset of
        // the physical bytes. Only a full sampled overwrite can use a smaller
        // clear here. Sparse writers still require a larger covering image.
        let larger = *hi >= base.span.1 && old.image.replaces(h.image);
        let smaller = *hi <= target.span.1 && h.image.replaces(incoming.image);
        if !larger && !(demand.scope == Scope::FullSample && smaller) {
            continue;
        }
        let state = h.state.lock().unwrap();
        let Some(w) = state.clear_after(&q, last) else {
            continue;
        };
        if w.begin <= latest {
            continue;
        }
        latest = w.begin;
        let warning = match demand.scope {
            Scope::Ordinary => format!(
                "A different overlapping placement invalidated the incoming image. Confirmed {} on larger owner {id:#x} {:?} [{lo:#x},{hi:#x}) {:?}, admission {} after incoming enqueue {last} on this queue. The earlier reader write at admission {reader_write} supplies history only. No write inferred from the possible reader. No data inheritance or alias grant",
                w.kind, owner.generation, h.image, w.begin,
            ),
            Scope::FullSample => format!(
                "compatibility placed image reuse for full sampled overwrite. A whole clear on a different placement invalidated incoming owner {:p} {:?}. Confirmed {} on {} owner {id:#x} {:?} [{lo:#x},{hi:#x}) {:?}, admission {} after incoming enqueue {last} on this queue. Possible reader owner {:p} {:?} has a confirmed write at admission {reader_write} for provenance only. Its reads may have no defined value. The direct store replaces every destination texel. No inheritance or alias grant",
                Arc::as_ptr(&demand.after), demand.after.generation, w.kind,
                if larger { "larger" } else { "smaller" }, owner.generation, h.image, w.begin,
                Arc::as_ptr(&demand.before), demand.before.generation,
            ),
        };
        result = Some(Proof {
            writer: owner.clone(),
            span: p.range(id),
            warning,
            success: (demand.scope == Scope::Ordinary).then(|| Arc::new(OnceLock::new())),
        });
    }
    if !pair.0 || !pair.1 {
        return None;
    }
    result
}

impl Demand {
    fn proof(&self) -> Option<&Proof> {
        self.sibling.as_ref()?.proof.as_ref()
    }

    pub(super) fn sibling_warning(&self) -> Option<String> {
        Some(self.proof()?.warning.clone())
    }
}

impl Pending {
    pub(super) fn sibling_owners(&self) -> impl Iterator<Item = usize> + '_ {
        self.demands
            .values()
            .filter_map(|d| Some(Arc::as_ptr(&d.proof()?.writer) as usize))
    }

    pub(in crate::metal::native::registry) fn after_success(
        &self,
        id: usize,
    ) -> Option<Arc<OnceLock<String>>> {
        self.demands.get(&id)?.proof()?.success.clone()
    }

    pub(super) fn sibling_notices(&self) -> Vec<Arc<OnceLock<String>>> {
        self.demands
            .values()
            .filter_map(|d| d.proof()?.success.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::Batch;
    use super::*;

    #[test]
    fn overlapping_unknown_work_breaks_history_even_across_creation() {
        let mut tracking = Tracking::default();
        let before = tracking.registration();
        assert_eq!(before.strong_count(), 1);
        let first = tracking.gap();
        let second = tracking.gap();
        let during = tracking.registration();
        drop(second);
        let still_pending = tracking.registration();
        drop(first);
        let after = tracking.registration();
        assert_eq!(after.strong_count(), 1);
        for stale in [before, during, still_pending] {
            assert!(stale.upgrade().is_none());
        }
        drop(tracking.gap());
        assert!(after.upgrade().is_none());
    }

    #[test]
    fn only_a_real_later_clear_on_this_queue_supplies_the_witness() {
        let q = Arc::new(Mutex::new(None));
        let same = Arc::downgrade(&q);
        let other = Arc::new(Mutex::new(None));
        let mut state = State::default();
        let early = Batch::new(Some(&q), false, true);
        let write = Batch::new(Some(&q), false, true);
        let store = Operation::Store("encoded whole UAV clear");
        let clear = Operation::Clear("encoded whole UAV clear");
        state.confirm(&write, store, Scope::Ordinary);
        state.confirm(&early, clear, Scope::Ordinary);
        assert!(state.clear_after(&same, early.begin).is_none());
        state.confirm(&write, clear, Scope::Ordinary);
        state.confirm(&write, store, Scope::Ordinary);
        assert_eq!(state.latest(Scope::Ordinary).unwrap().kind, store);
        assert_eq!(
            state.clear_after(&same, early.begin).unwrap().begin,
            write.begin
        );
        assert!(state.clear_after(&same, write.begin).is_none());
        assert!(state
            .clear_after(&Arc::downgrade(&other), early.begin)
            .is_none());
        let incomplete = Batch::new(Some(&q), false, false);
        state.confirm(&incomplete, clear, Scope::Ordinary);
        state.confirm(&write, clear, Scope::Ordinary);
        assert!(state.clear_after(&same, early.begin).is_none());
    }
}
