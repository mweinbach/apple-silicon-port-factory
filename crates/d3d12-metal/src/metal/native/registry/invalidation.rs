//! Lifetime evidence for non-equivalent opaque images.
//!
//! A recorded or admitted binding is sufficient to *lose* evidence. Only
//! an actual write, on a successful Metal commit, can supply it. To prove
//! invalidation, every earlier contact with the incoming generation must
//! have been enqueued before the invalidating submission began admission.
//! The full sampled overwrite can also consume an older confirmed write
//! as a history check only. Never pass that case to a partial operation.
//! This is independent of the ordered and simultaneous checks in this Execute.
use super::super::Plan;
use super::{
    handoff::QueueId, resource_heap::ResolvedClear, BoundHeap, Image, Pins, Range,
    RecordedResource, Registry, Resident,
};
use crate::{
    metal::resource::{MtlTexture, Resource},
    types::{dim, heap_type, resource_flags as flags},
};
use objc2_metal::{MTLHeap, MTLStorageMode, MTLTexture, MTLTextureType, MTLTextureUsage};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, Weak,
    },
};

mod sibling;

type Queue = Weak<Mutex<Option<String>>>;
pub(super) type Witness = Arc<dyn Fn() -> bool + Send + Sync>;

// The ordinary placed access or ordered clear is still authoritative.
// Keep only weak identity here, after checking the actual encoder target.
pub(in crate::metal) struct ClearWrite {
    owner: RecordedResource,
    kind: &'static str,
    handles: Option<(ResolvedClear, BoundHeap)>,
}

impl ClearWrite {
    // Called only on the fresh result of whole_rtv_clear.
    pub(super) fn rtv_for(&self, target: &RecordedResource) -> bool {
        self.handles.is_none() && self.owner.same_registration(target)
    }

    pub(super) fn uav_for(&self, target: &RecordedResource) -> Option<(ResolvedClear, BoundHeap)> {
        self.handles
            .filter(|(h, _)| h.paired() && self.owner.same_registration(target))
    }

    pub(in crate::metal) fn eligible(r: &Resource) -> bool {
        r.desc.Dimension == dim::TEXTURE2D
            && r.desc.Flags != flags::ALLOW_RENDER_TARGET
            && r.native
                .as_ref()
                .is_some_and(|reg| reg.owner.history.is_some())
    }

    pub(in crate::metal) fn capture(
        r: &Resource,
        encoded: &MtlTexture,
        kind: &'static str,
        handles: Option<(ResolvedClear, BoundHeap)>,
    ) -> Option<Self> {
        if !Self::eligible(r) || !std::ptr::eq(r.texture()?, encoded) {
            return None;
        }
        Some(Self {
            owner: RecordedResource::capture(r),
            kind,
            handles,
        })
    }
}

// A zero stamp never proves order, even if this process exhausts u64.
fn stamp() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .unwrap_or(0)
}

struct Batch {
    complete: bool,
    queue: Queue,
    begin: u64,
    enqueued: AtomicU64,
    feedback: Mutex<Feedback>,
}

struct Feedback {
    reports: Option<bool>,
    ready: Vec<Write>,
}

struct Write {
    owner: Weak<Resident>,
    kind: Operation,
    witness: Option<Witness>,
    scope: Scope,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    Clear(&'static str),
    Store(&'static str),
    RedSample,
}

impl Operation {
    fn name(self) -> &'static str {
        match self {
            Self::Clear(name) | Self::Store(name) => name,
            Self::RedSample => "witnessed render write to red",
        }
    }
}

impl std::fmt::Display for Operation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

// Keep the additional feedback local to full overwrites. In particular
// a successful sampled store must never enable a partial or tiled handoff.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Ordinary,
    FullSample,
}

impl Batch {
    fn new(queue: Option<&QueueId>, observed: bool, complete: bool) -> Self {
        Self {
            complete,
            queue: queue.map(Arc::downgrade).unwrap_or_default(),
            begin: stamp(),
            enqueued: AtomicU64::new(0),
            feedback: Mutex::new(Feedback {
                reports: (!observed).then_some(true),
                ready: Vec::new(),
            }),
        }
    }

    // A Metal feedback handler and the ordered report observer can arrive
    // in either order. Never sample a conditional result before BOTH.
    fn finish(&self, reports: Option<bool>, writes: impl IntoIterator<Item = Write>) {
        let ready = {
            let mut f = self.feedback.lock().unwrap();
            f.ready.extend(writes);
            f.reports = reports.or(f.reports);
            match f.reports {
                None => return,
                Some(false) => {
                    f.ready.clear();
                    return;
                }
                Some(true) => std::mem::take(&mut f.ready),
            }
        };
        for w in ready {
            if w.witness.as_ref().is_some_and(|w| !w()) {
                continue;
            }
            if let Some(owner) = w.owner.upgrade() {
                if let Some(h) = &owner.history {
                    h.state.lock().unwrap().confirm(self, w.kind, w.scope);
                }
            }
        }
    }
}

// Owned by the single admitted recording. Each actual commit takes its
// feedback only once. Keep weak owners so a retired address cannot transfer
// proof to a replacement, and command buffers need not retain allocations.
pub(in crate::metal) struct ConfirmedWrites {
    batch: Arc<Batch>,
    writes: Mutex<Vec<Write>>,
}

impl ConfirmedWrites {
    pub(in crate::metal) fn completed(&self, success: bool) {
        let writes = std::mem::take(&mut *self.writes.lock().unwrap());
        if success {
            self.batch.finish(None, writes);
        }
    }
}

struct Confirmed {
    complete: bool,
    queue: Queue,
    begin: u64,
    kind: Operation,
}

#[derive(Default)]
struct State {
    last: Option<Arc<Batch>>,
    unordered: bool,
    // A later fully tracked contact cannot repair a gap for growth.
    incomplete: bool,
    confirmed: Option<Confirmed>,
    sampled: Option<Confirmed>,
    // A store can supersede the ordinary diagnostic, including in the
    // same batch. It cannot create or erase evidence of a genuine clear.
    whole_clear: Option<Confirmed>,
}
impl State {
    fn contact(&mut self, batch: &Arc<Batch>) {
        self.incomplete |= !batch.complete || batch.begin == 0;
        if let Some(last) = &self.last {
            // Two overlapping admissions can enqueue in either order. No
            // global admission serial, diagnostic log or CPU wait alone
            // establishes order on distinct queues.
            let end = last.enqueued.load(Ordering::Acquire);
            self.unordered |= !last.queue.ptr_eq(&batch.queue) || end == 0 || end >= batch.begin;
        }
        self.last = Some(batch.clone());
    }

    fn confirm(&mut self, batch: &Batch, kind: Operation, scope: Scope) {
        if batch.begin == 0 {
            return;
        }
        let confirmed = || Confirmed {
            complete: batch.complete,
            queue: batch.queue.clone(),
            begin: batch.begin,
            kind,
        };
        if scope == Scope::Ordinary
            && matches!(kind, Operation::Clear(_))
            && self
                .whole_clear
                .as_ref()
                .is_none_or(|old| old.begin < batch.begin)
        {
            self.whole_clear = Some(confirmed());
        }
        let last = match scope {
            Scope::Ordinary => &mut self.confirmed,
            Scope::FullSample => &mut self.sampled,
        };
        if last.as_ref().is_none_or(|old| old.begin < batch.begin) {
            *last = Some(confirmed());
        }
    }

    fn ordered_end(&self, q: &Queue) -> Option<u64> {
        let last = self.last.as_ref()?;
        let end = last.enqueued.load(Ordering::Acquire);
        (!self.unordered && last.queue.ptr_eq(q) && end != 0).then_some(end)
    }

    fn latest(&self, scope: Scope) -> Option<&Confirmed> {
        self.confirmed
            .iter()
            .chain(self.sampled.iter().filter(|_| scope == Scope::FullSample))
            .filter(|w| scope == Scope::Ordinary || w.complete)
            .max_by_key(|w| w.begin)
    }

    fn invalidates(&self, incoming: &Self, queue: &QueueId, scope: Scope) -> Option<&Confirmed> {
        let q = Arc::downgrade(queue);
        let write = self.latest(scope)?;
        self.ordered_end(&q)?;
        (write.queue.ptr_eq(&q) && incoming.ordered_end(&q)? < write.begin).then_some(write)
    }

    // Unlike invalidates(), this is solely provenance for a complete
    // overwrite. In the reverse order require a real write in the last
    // reader submission, strictly enqueued before the last incoming one.
    // A stale callback or two owners in that same batch cannot qualify.
    fn sample_history(&self, incoming: &Self, q: &Queue) -> Option<(&Confirmed, u64, u64)> {
        let w = self.latest(Scope::FullSample)?;
        let reader_end = self.ordered_end(q)?;
        let incoming_end = incoming.ordered_end(q)?;
        let last = incoming.last.as_ref()?;
        let earlier =
            self.last.as_ref()?.begin == w.begin && last.complete && reader_end < last.begin;
        (w.queue.ptr_eq(q) && (incoming_end < w.begin || earlier)).then_some((
            w,
            reader_end,
            incoming_end,
        ))
    }

    fn diagnostic(&self, q: &Queue, scope: Scope) -> String {
        let end = self.ordered_end(q);
        let confirmed = self
            .latest(scope)
            .map(|w| (w.kind.name(), w.begin, w.queue.ptr_eq(q)));
        format!("ordered enqueue {end:?}, mixed or unordered {}, confirmed (operation, admission, same queue) {confirmed:?}", self.unordered)
    }
}

pub(super) struct History {
    image: Image,
    state: Mutex<State>,
    tracked: Weak<()>,
    // Retain the typed parent with the registration, never with a weak
    // recording. Submission needs the original object for initialization.
    pub(super) render_target: Option<objc2::rc::Retained<MtlTexture>>,
}

impl History {
    pub(super) fn continuous(&self) -> bool {
        self.tracked.strong_count() != 0
    }

    pub(super) fn render_image(&self) -> Option<Image> {
        self.render_target.as_ref().map(|_| self.image)
    }

    // Only compare tracked images of the same kind for a returning
    // gather. The caller checks uniqueness across *all* registrations,
    // including the destination itself. Equal rounded spans are common.
    pub(super) fn pair_image(&self, destination: &Self) -> Option<Image> {
        let next = destination.image;
        (self.image == next || self.image.replaces(next) || self.image.grows_from(next))
            .then_some(self.image)
    }

    pub(super) fn capture(r: &Resource) -> Option<Box<Self>> {
        let heap = r.placed_in.as_ref()?;
        let d = r.desc;
        // Volumes track queue contacts for direct growth. A volume
        // contact is never a clear or color invalidation witness.
        let render = Image::new(d).render_size().is_some()
            && super::strict_native()
            && crate::metal::temporal_queue::preferred();
        let (ty, allowed, usage) = match d.Dimension {
            dim::TEXTURE2D
                if d.DepthOrArraySize == 1
                    && (render
                        || d.Flags
                            == flags::ALLOW_RENDER_TARGET | flags::ALLOW_UNORDERED_ACCESS) =>
            {
                (MTLTextureType::Type2D, 0x84, MTLTextureUsage::RenderTarget)
            }
            dim::TEXTURE3D if d.Flags == flags::ALLOW_UNORDERED_ACCESS => {
                (MTLTextureType::Type3D, 0x44, MTLTextureUsage::empty())
            }
            _ => return None,
        };
        if d.Layout != 0
            || d.MipLevels != 1
            || d.SampleCount != 1
            || d.SampleQuality != 0
            || !matches!(d.Format, 10 | 26 | 34 | 54 | 61)
            || heap.desc.Properties.Type != heap_type::DEFAULT
            || heap.desc.Flags & !allowed != 0
            || heap.heap.storageMode() != MTLStorageMode::Private
            || !super::native_sampler_layout()
            || super::compat_relaxed_placements()
        {
            return None;
        }
        let t = r.texture()?;
        if t.textureType() != ty
            || t.pixelFormat() != crate::format::info(d.Format).mtl
            || t.width() as u64 != d.Width
            || t.height() != d.Height as usize
            || t.depth() != d.depth() as usize
            || t.mipmapLevelCount() != 1
            || t.arrayLength() != 1
            || t.sampleCount() != 1
            || !t.usage().contains(usage | MTLTextureUsage::ShaderRead)
            || (!render && !t.usage().contains(MTLTextureUsage::ShaderWrite))
        {
            return None;
        }
        Some(Box::new(Self {
            image: Image::new(d),
            render_target: render.then(|| objc2::Message::retain(t)),
            state: Mutex::default(),
            tracked: if d.Dimension == dim::TEXTURE2D && super::strict_native() {
                sibling::registration()
            } else {
                Weak::new()
            },
        }))
    }

    pub(super) fn ordered_or_fresh(&self, q: &QueueId, submitted: bool) -> bool {
        let state = self.state.lock().unwrap();
        if submitted {
            !state.incomplete && state.ordered_end(&Arc::downgrade(q)).is_some()
        } else {
            state.last.is_none()
        }
    }
}

struct Demand {
    before: Arc<Resident>,
    after: Arc<Resident>,
    scope: Scope,
    sibling: Option<Box<sibling::Candidate>>,
}

#[derive(Default)]
pub(super) struct Pending {
    pub(super) incomplete: bool,
    demands: BTreeMap<usize, Demand>,
    batch: Option<Arc<Batch>>,
    writes: Vec<Write>,
    gap: Option<Arc<()>>,
}

impl Pending {
    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        self.demands.is_empty()
            && self.batch.is_none()
            && self.writes.is_empty()
            && self.gap.is_none()
    }
}

// This list is local to the admission attempt, never the reusable recording.
pub(in crate::metal::native) struct Writes(Vec<Write>);

impl Pins {
    pub(super) fn retained_image(&self, r: Range, image: Image) -> Option<&Arc<Resident>> {
        let o = self.allocations.get(&r.owner)?;
        (o.placement.as_ref()?.range(Arc::as_ptr(o) as usize) == r
            && o.history.as_ref()?.image == image)
            .then_some(o)
    }

    // Caller establishes the exact earlier ungranted read, first use of
    // after in this Execute, and safe initialization. This method grants
    // no Activity permission. Publication rechecks after the final operand.
    pub(super) fn require_image_history(
        &mut self,
        before: Range,
        old: Image,
        after: Range,
        new: Image,
        scope: Scope,
    ) -> Result<(), String> {
        if before.owner == after.owner
            || before.heap != after.heap
            || before.lo != after.lo
            || after.hi > before.hi
            || after.lo >= after.hi
            || !new.replaces(old)
        {
            return Err(
                "image history requires distinct shrinking, same-base opaque images".into(),
            );
        }
        self.demand_invalidation(before, old, after, new, scope)
    }

    // Both resize directions must independently prove the two exact
    // generations, successful write and strict ordering at publication.
    pub(super) fn demand_invalidation(
        &mut self,
        before: Range,
        old: Image,
        after: Range,
        new: Image,
        scope: Scope,
    ) -> Result<(), String> {
        let demand = Demand {
            scope,
            sibling: None,
            before: self
                .retained_image(before, old)
                .ok_or("earlier image lacks retained placement")?
                .clone(),
            after: self
                .retained_image(after, new)
                .ok_or("incoming image lacks retained placement")?
                .clone(),
        };
        if self
            .invalidations
            .demands
            .insert(after.owner, demand)
            .is_some()
        {
            return Err("repeated image history request".into());
        }
        self.handoffs.required.push(after.owner);
        Ok(())
    }

    // Publication holds the same locks as the ordinary history check.
    // Require a real invalidator even for a fresh destination. Never
    // install a speculative demand or publish a conditional write.
    pub(super) fn prove_pair_invalidation(
        &self,
        before: Range,
        old: Image,
        after: Range,
        new: Image,
        queue: &QueueId,
    ) -> Result<String, String> {
        let tracked = |r, image| {
            self.retained_image(r, image)
                .filter(|o| o.history.as_ref().is_some_and(|h| h.continuous()))
                .cloned()
                .ok_or("missing continuous ordered tile history")
        };
        if self.handoffs.required.contains(&after.owner)
            || self.invalidations.demands.contains_key(&after.owner)
        {
            return Err("repeated ordered tile destination".into());
        }
        let demand = Demand {
            before: tracked(before, old)?,
            after: tracked(after, new)?,
            scope: Scope::Ordinary,
            sibling: None,
        };
        self.invalidations
            .check_demand(after.owner, true, Some(queue), Some(&demand))?
            .ok_or_else(|| "missing ordered tile invalidation".into())
    }

    pub(super) fn record_store(&mut self, r: Range, image: Image, witness: Option<Witness>) {
        if let Some(owner) = self.retained_image(r, image) {
            self.invalidations.writes.push(Write {
                owner: Arc::downgrade(owner),
                scope: Scope::Ordinary,
                kind: Operation::Store(if witness.is_some() {
                    "witnessed direct store"
                } else {
                    "unconditional direct store"
                }),
                witness,
            });
        }
    }

    pub(super) fn record_sample_store(&mut self, r: Range, image: Image) {
        if let Some(owner) = self.retained_image(r, image) {
            self.invalidations.writes.push(Write {
                owner: Arc::downgrade(owner),
                scope: Scope::FullSample,
                kind: Operation::Store("unconditional direct store with a whole fixed-level input"),
                witness: None,
            });
        }
    }

    pub(in crate::metal::native) fn take_writes(&mut self, live: &Registry, plan: &Plan) -> Writes {
        let mut writes = std::mem::take(&mut self.invalidations.writes);
        for draw in &plan.render_draws {
            if let Some((owner, witness)) = self.render_witness(draw) {
                writes.push(Write {
                    owner: owner.0.clone(),
                    scope: Scope::Ordinary,
                    kind: Operation::RedSample,
                    witness: Some(witness),
                });
            }
        }
        for c in &plan.encoded_clears {
            let Some(o) = c.owner.0.upgrade() else {
                continue;
            };
            if !self.allocations.contains_key(&(Arc::as_ptr(&o) as usize))
                || c.handles
                    .is_some_and(|(view, bound)| !view.matches(live, bound, &o))
            {
                continue;
            }
            writes.push(Write {
                owner: c.owner.0.clone(),
                scope: Scope::Ordinary,
                kind: Operation::Clear(c.kind),
                witness: None,
            });
        }
        Writes(writes)
    }

    pub(in crate::metal::native) fn commit_writes(
        &self,
        mut writes: Writes,
        all_parts_observed: bool,
    ) -> Option<Arc<ConfirmedWrites>> {
        // Without a protected join, the feedback covers just this logical
        // recording. Never count a draw in an incomplete or partially observed batch.
        if !all_parts_observed || self.invalidations.incomplete {
            writes.0.retain(|w| w.kind != Operation::RedSample);
        }
        if self.invalidations.incomplete {
            writes.0.retain(|w| w.scope == Scope::Ordinary);
        }
        if writes.0.is_empty() {
            return None;
        }
        Some(Arc::new(ConfirmedWrites {
            batch: self.invalidations.batch.clone()?,
            writes: Mutex::new(writes.0),
        }))
    }
}

impl Pending {
    // A renewed transfer depends on the history of *both* generations.
    // Keep either one from crossing onto another queue during diagnosis.
    pub(super) fn predecessors(&self) -> impl Iterator<Item = usize> + '_ {
        self.demands
            .values()
            .map(|d| Arc::as_ptr(&d.before) as usize)
            .chain(self.sibling_owners())
    }

    // All check and publish calls run under the placement publication lock.
    // Per-owner locks also protect against actual GPU feedback. No callback
    // ever acquires the publication lock or locks more than one owner.
    pub(super) fn check(
        &self,
        id: usize,
        submitted: bool,
        queue: Option<&QueueId>,
    ) -> Result<Option<String>, String> {
        self.check_demand(id, submitted, queue, self.demands.get(&id))
    }

    fn check_demand(
        &self,
        id: usize,
        submitted: bool,
        queue: Option<&QueueId>,
        demand: Option<&Demand>,
    ) -> Result<Option<String>, String> {
        if !submitted && demand.is_none() {
            return Ok(None);
        }
        let refusal = |why: &str| {
            format!("overlapping placed allocations without a matching aliasing barrier in this submission (destination {id:#x} {why})")
        };
        let sampled = demand.is_some_and(|d| d.scope == Scope::FullSample);
        let reject = || {
            if sampled {
                refusal("requires two ordered histories for a full sampled overwrite, no confirmed ordered invalidation or eligible earlier reader write")
            } else {
                refusal("requires proof after any prior accepted use, no confirmed ordered invalidation")
            }
        };
        let d = demand.ok_or_else(reject)?;
        if sampled && self.incomplete {
            return Err(refusal(
                "requires a fully tracked native submission for fixed-level reuse",
            ));
        }
        let old = d.before.history.as_ref().unwrap().state.lock().unwrap();
        let new = d.after.history.as_ref().unwrap().state.lock().unwrap();
        let queue = queue.ok_or_else(reject)?;
        let q = Arc::downgrade(queue);
        let missing = || {
            format!(
                "{}. Old owner {:#x} ({}), incoming ({})",
                reject(),
                Arc::as_ptr(&d.before) as usize,
                old.diagnostic(&q, d.scope),
                new.diagnostic(&q, d.scope)
            )
        };
        // A staged independent clear already passed the stricter live heap
        // walk and reserved its own span. Keep that decision if an ordinary
        // write callback arrived in the meantime.
        if let Some(warning) = d.sibling_warning() {
            return Ok(Some(warning));
        }
        if sampled {
            let (w, reader_end, incoming_end) = old.sample_history(&new, &q).ok_or_else(missing)?;
            let order = if w.begin > incoming_end {
                "after every previous incoming contact"
            } else {
                "before the last incoming contact"
            };
            return Ok(Some(format!(
                "compatibility placed image reuse of owner {id:#x}. Confirmed {} on possible reader owner {:#x} (admission {}, {order}). Reader enqueue {reader_end}, incoming enqueue {incoming_end}. This proves a prior write only. The direct store replaces every destination texel. Earlier values may still reach the sampled input. No inheritance or alias grant",
                w.kind, Arc::as_ptr(&d.before) as usize, w.begin,
            )));
        }
        let w = old.invalidates(&new, queue, d.scope).ok_or_else(missing)?;
        if d.after.history.as_ref().unwrap().render_target.is_some()
            && (w.kind != Operation::RedSample || !w.complete)
        {
            return Err(missing());
        }
        Ok(Some(format!(
            "compatibility placed image reuse of owner {id:#x}. Confirmed {} on non-equivalent owner {:#x} after all prior contacts on this queue (admission {}). Prior contents are invalid. No data inheritance or alias grant",
            w.kind, Arc::as_ptr(&d.before) as usize, w.begin,
        )))
    }

    pub(super) fn publish<'a>(
        &mut self,
        owners: impl Iterator<Item = &'a Arc<Resident>>,
        queue: Option<&QueueId>,
        observed: bool,
    ) {
        if self.incomplete && super::strict_native() {
            self.gap = Some(sibling::untracked_submission());
        }
        for h in owners.filter_map(|o| o.history.as_ref()) {
            let batch = self
                .batch
                .get_or_insert_with(|| Arc::new(Batch::new(queue, observed, !self.incomplete)));
            h.state.lock().unwrap().contact(batch);
        }
    }

    pub(super) fn enqueued(&self) {
        if let Some(batch) = &self.batch {
            batch.enqueued.store(stamp(), Ordering::Release);
        }
    }

    pub(super) fn outcome(&self) -> impl FnOnce(bool) + Send + 'static + use<> {
        let batch = self.batch.clone();
        let notices = self.sibling_notices();
        move |success| {
            if success {
                for message in notices.iter().filter_map(|n| n.get()) {
                    log::warn!(target: "d3d", "{message}");
                }
            }
            if let Some(batch) = batch {
                batch.finish(Some(success), []);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enqueue(s: &mut State, q: &QueueId) -> Arc<Batch> {
        let b = Arc::new(Batch::new(Some(q), false, true));
        s.contact(&b);
        b.enqueued.store(stamp(), Ordering::Release);
        b
    }

    #[test]
    fn only_a_confirmed_write_strictly_after_every_contact_can_invalidate() {
        let q = Arc::new(Mutex::new(None));
        let other = Arc::new(Mutex::new(None));
        let mut old = State::default();
        let mut incoming = State::default();
        let early = enqueue(&mut old, &q);
        old.confirm(&early, Operation::Store("early"), Scope::Ordinary);
        enqueue(&mut incoming, &q);
        let write = enqueue(&mut old, &q);
        assert!(old.invalidates(&incoming, &q, Scope::Ordinary).is_none());
        old.confirm(&write, Operation::Store("later"), Scope::Ordinary);
        old.confirm(&early, Operation::Store("delayed"), Scope::Ordinary);
        assert_eq!(
            old.invalidates(&incoming, &q, Scope::Ordinary)
                .unwrap()
                .kind
                .name(),
            "later"
        );
        assert!(old
            .invalidates(&incoming, &other, Scope::Ordinary)
            .is_none());
        enqueue(&mut incoming, &q);
        assert!(old.invalidates(&incoming, &q, Scope::Ordinary).is_none());
        enqueue(&mut incoming, &other);
        enqueue(&mut incoming, &q);
        let mixed = enqueue(&mut old, &q);
        old.confirm(&mixed, Operation::Store("still mixed"), Scope::Ordinary);
        assert!(old.invalidates(&incoming, &q, Scope::Ordinary).is_none());
    }

    #[test]
    fn a_sampled_store_only_supports_a_later_full_overwrite() {
        let q = Arc::new(Mutex::new(None));
        let mut old = State::default();
        let mut incoming = State::default();
        let early = enqueue(&mut old, &q);
        enqueue(&mut incoming, &q);
        let write = enqueue(&mut old, &q);
        old.confirm(&write, Operation::Store("full"), Scope::FullSample);
        old.confirm(&early, Operation::Store("early"), Scope::Ordinary);
        assert!(old.invalidates(&incoming, &q, Scope::Ordinary).is_none());
        assert_eq!(
            old.invalidates(&incoming, &q, Scope::FullSample)
                .unwrap()
                .kind
                .name(),
            "full"
        );
        enqueue(&mut incoming, &q);
        assert!(old.invalidates(&incoming, &q, Scope::FullSample).is_none());
        let later = enqueue(&mut old, &q);
        old.confirm(&later, Operation::Clear("clear"), Scope::Ordinary);
        for scope in [Scope::Ordinary, Scope::FullSample] {
            assert_eq!(
                old.invalidates(&incoming, &q, scope).unwrap().kind.name(),
                "clear"
            );
        }
    }

    #[test]
    fn reverse_order_can_prove_history_but_never_invalidation() {
        let q = Arc::new(Mutex::new(None));
        let weak = Arc::downgrade(&q);
        let other = Arc::new(Mutex::new(None));
        for scope in [Scope::Ordinary, Scope::FullSample] {
            let mut old = State::default();
            let mut incoming = State::default();
            let write = enqueue(&mut old, &q);
            enqueue(&mut incoming, &q);
            assert!(old.sample_history(&incoming, &weak).is_none());
            old.confirm(&write, Operation::Store("earlier"), scope);
            let (w, reader_end, incoming_end) = old.sample_history(&incoming, &weak).unwrap();
            assert_eq!(w.begin, write.begin);
            assert!(w.begin < reader_end && reader_end < incoming_end);
            assert!(old.invalidates(&incoming, &q, Scope::Ordinary).is_none());
            assert!(old
                .sample_history(&incoming, &Arc::downgrade(&other))
                .is_none());

            // A late receipt cannot jump over another contact on the reader.
            let next = enqueue(&mut old, &q);
            enqueue(&mut incoming, &q);
            old.confirm(&write, Operation::Store("delayed"), scope);
            assert!(old.sample_history(&incoming, &weak).is_none());
            old.confirm(&next, Operation::Store("current"), scope);
            assert!(old.sample_history(&incoming, &weak).is_some());
            enqueue(&mut incoming, &other);
            enqueue(&mut incoming, &q);
            assert!(old.sample_history(&incoming, &weak).is_none());
        }
    }

    #[test]
    fn sampled_history_needs_separate_complete_ordered_admissions() {
        let q = Arc::new(Mutex::new(None));
        let weak = Arc::downgrade(&q);
        for (reader_complete, incoming_complete) in [(false, true), (true, false), (true, true)] {
            let mut old = State::default();
            let mut incoming = State::default();
            let write = Arc::new(Batch::new(Some(&q), false, reader_complete));
            old.contact(&write);
            old.confirm(&write, Operation::Store("reader"), Scope::Ordinary);
            let next = Arc::new(Batch::new(Some(&q), false, incoming_complete));
            incoming.contact(&next);
            next.enqueued.store(stamp(), Ordering::Release);
            assert!(old.sample_history(&incoming, &weak).is_none());
            // Even with both enqueues visible, admission order alone cannot
            // decide which executed first.
            write.enqueued.store(stamp(), Ordering::Release);
            assert!(old.sample_history(&incoming, &weak).is_none());

            let mut same = State::default();
            same.contact(&write);
            assert!(old.sample_history(&same, &weak).is_none());
            let last = Arc::new(Batch::new(Some(&q), false, incoming_complete));
            incoming.contact(&last);
            assert!(old.sample_history(&incoming, &weak).is_none());
            last.enqueued.store(stamp(), Ordering::Release);
            assert_eq!(
                old.sample_history(&incoming, &weak).is_some(),
                reader_complete && incoming_complete
            );
        }
    }

    #[test]
    fn publication_before_enqueue_is_not_queue_order() {
        let q = Arc::new(Mutex::new(None));
        let mut old = State::default();
        let mut incoming = State::default();
        let delayed = Arc::new(Batch::new(Some(&q), false, true));
        incoming.contact(&delayed);
        let write = enqueue(&mut old, &q);
        old.confirm(
            &write,
            Operation::Store("overlapped enqueue"),
            Scope::Ordinary,
        );
        assert!(old.invalidates(&incoming, &q, Scope::Ordinary).is_none());
        delayed.enqueued.store(stamp(), Ordering::Release);
        assert!(old.invalidates(&incoming, &q, Scope::Ordinary).is_none());
        let next = enqueue(&mut old, &q);
        old.confirm(&next, Operation::Store("ordered"), Scope::Ordinary);
        assert!(old.invalidates(&incoming, &q, Scope::Ordinary).is_some());
        incoming.contact(&Arc::new(Batch::new(Some(&q), false, true)));
        enqueue(&mut incoming, &q);
        let next = enqueue(&mut old, &q);
        old.confirm(
            &next,
            Operation::Store("ambiguous contact"),
            Scope::Ordinary,
        );
        assert!(old.invalidates(&incoming, &q, Scope::Ordinary).is_none());
    }

    #[test]
    fn render_count_needs_a_complete_observed_batch_and_both_successes() {
        for complete in [false, true] {
            for observed in [false, true] {
                for (physical, reports) in [(false, true), (true, false), (true, true)] {
                    let mut pins = Pins::default();
                    let batch = Arc::new(Batch::new(None, true, complete));
                    pins.invalidations.batch = Some(batch.clone());
                    pins.invalidations.incomplete = !complete;
                    let reads = Arc::new(AtomicU64::new(0));
                    let seen = reads.clone();
                    let writes = Writes(vec![Write {
                        owner: Weak::new(),
                        scope: Scope::Ordinary,
                        kind: Operation::RedSample,
                        witness: Some(Arc::new(move || {
                            seen.fetch_add(1, Ordering::Relaxed);
                            false
                        })),
                    }]);
                    let commit = pins.commit_writes(writes, observed);
                    assert_eq!(commit.is_some(), complete && observed);
                    if let Some(c) = commit {
                        c.completed(physical);
                    }
                    assert_eq!(reads.load(Ordering::Relaxed), 0);
                    batch.finish(Some(reports), []);
                    assert_eq!(
                        reads.load(Ordering::Relaxed),
                        u64::from(complete && observed && physical && reports)
                    );
                }
            }
        }
    }

    #[test]
    fn a_conditional_witness_waits_for_both_successes_in_either_order() {
        for metal_first in [false, true] {
            for (metal, reports) in [(false, true), (true, false), (true, true)] {
                let batch = Arc::new(Batch::new(None, true, true));
                let count = Arc::new(AtomicU64::new(0));
                let seen = count.clone();
                let commit = ConfirmedWrites {
                    batch: batch.clone(),
                    writes: Mutex::new(vec![Write {
                        owner: Weak::new(),
                        scope: Scope::Ordinary,
                        kind: Operation::Store("conditional"),
                        witness: Some(Arc::new(move || {
                            seen.fetch_add(1, Ordering::Relaxed);
                            false
                        })),
                    }]),
                };
                if metal_first {
                    commit.completed(metal);
                    assert_eq!(count.load(Ordering::Relaxed), 0);
                    batch.finish(Some(reports), []);
                } else {
                    batch.finish(Some(reports), []);
                    assert_eq!(count.load(Ordering::Relaxed), 0);
                    commit.completed(metal);
                }
                assert_eq!(count.load(Ordering::Relaxed), u64::from(metal && reports));
            }
        }
    }
}
