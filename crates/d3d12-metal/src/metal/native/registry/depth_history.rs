//! Submission history for opaque depth placements. A compatibility clear
//! really replaces the source. A subsequent Execute starts a fresh alias
//! interval, but that alone cannot make the old depth/stencil bytes valid.
//! Full sampled image handoffs share only the interval reservations,
//! queue ordering, physical diagnosis and failure lifetime below.
use super::{
    depth_order::{Envelope, Values},
    depth_reuse::placement,
    handoff::QueueId,
    resize::Resize,
    strict_native, Class, MtlTexture, Pins, Range, RecordedResource, Resident, Resource, Slot,
    View,
};
use crate::metal::heap::Heap;
use crate::metal::resource::U64MixHasher;
use crate::metal::native::{
    record::{Check, Source},
    Input, Plan, Step,
};
use dxil_metal::{native_dxil::ResourceKind, ShaderProducer, ShaderStage};
use objc2_metal::{MTL4RenderPassDescriptor, MTLLoadAction, MTLStoreAction, MTLTextureType};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    hash::BuildHasherDefault,
    ptr,
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        Arc, Mutex, MutexGuard, Weak,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Use {
    Unknown,
    Named,
    Whole,
    CopySource,
    TemporalInput,
    StencilRead,
    DepthTest,
    Replace(usize),
}

#[derive(Default)]
pub(in crate::metal::native) struct DepthPlan {
    pub(super) opaque: bool,
    fixed: BTreeMap<usize, Use>,
    tests: HashSet<usize, BuildHasherDefault<U64MixHasher>>,
    passes: Vec<(RecordedResource, bool)>,
}

impl Plan {
    pub(in crate::metal) fn tracks_depth_history() -> bool {
        strict_native()
    }

    pub(in crate::metal) fn depth_reset(&self, r: &Resource, t: &MtlTexture) -> bool {
        strict_native() && placement(r).is_some() && r.texture().is_some_and(|v| ptr::eq(v, t))
    }

    fn fixed_depth(&mut self, i: usize, r: &Resource, usage: Use) {
        if matches!(self.steps.get(i), Some(Step::Access(a)) if a.same_registration(&RecordedResource::capture(r)))
        {
            self.depth.fixed.insert(i, usage);
        }
    }

    pub(in crate::metal) fn stored_depth(&mut self, r: &Resource) {
        self.fixed_depth(self.steps.len().saturating_sub(1), r, Use::Whole);
    }

    pub(in crate::metal) fn temporal_depth(&mut self, r: &Resource) {
        if matches!(r.desc.Format, 19 | 20) && r.placed_in.is_some() {
            self.fixed_depth(self.steps.len().saturating_sub(1), r, Use::TemporalInput);
        }
    }

    // Only the actual, unpredicated whole blit reaches this hook. The
    // destination can be reinitialized even by a committed source.
    pub(super) fn whole_depth_copy(&mut self, src: &Resource, dst: &Resource) {
        if !strict_native()
            || src.desc != dst.desc
            || !matches!(dst.desc.Format, 19 | 20)
            || placement(dst).is_none()
            || self.steps.is_empty()
        {
            return;
        }
        let mut i = self.steps.len() - 1;
        if src.placed_in.is_some() {
            let (Some((a, _)), Some((b, _))) = (placement(src), placement(dst)) else {
                return;
            };
            if overlaps(a, b) {
                return;
            }
            self.fixed_depth(i, src, Use::CopySource);
            let Some(prev) = i.checked_sub(1) else { return };
            i = prev;
        } else {
            // A committed source has no ordinary placed-access step.
            // Capture its real registration too before using the copy as
            // evidence of reinitialization. Never accept a self-copy.
            if src.native.is_none() || ptr::eq(src.allocation(), dst.allocation()) {
                return;
            }
            self.steps
                .push(Step::Access(RecordedResource::capture(src)));
        }
        self.fixed_depth(i, dst, Use::Whole);
    }

    pub(in crate::metal) fn depth_tests(&mut self, inputs: std::ops::Range<usize>) {
        for i in inputs {
            if matches!(
                self.inputs[i],
                Input::Attachment {
                    slot: 8,
                    read_only: true,
                    accesses_storage: true,
                    mip: 0,
                    slices: (0, 1),
                    ..
                }
            ) {
                self.depth.tests.insert(i);
            }
        }
    }

    // Record the actual attachment choices as well as every individual
    // draw's state. Changing PSO in a reused encoder must not hide a writer.
    pub(in crate::metal) fn depth_pass(
        &mut self,
        r: &Resource,
        rp: &MTL4RenderPassDescriptor,
        test: bool,
    ) {
        if !matches!(r.desc.Format, 19 | 20) || r.placed_in.is_none() || !strict_native() {
            return;
        }
        let d = rp.depthAttachment();
        let s = rp.stencilAttachment();
        let both = test
            && placement(r).is_some()
            && d.texture()
                .as_deref()
                .zip(r.texture())
                .is_some_and(|(a, b)| ptr::eq(a, b))
            && s.texture()
                .as_deref()
                .zip(r.texture())
                .is_some_and(|(a, b)| ptr::eq(a, b))
            && d.level() == 0
            && s.level() == 0
            && d.slice() == 0
            && s.slice() == 0
            && d.loadAction() == MTLLoadAction::Load
            && s.loadAction() == MTLLoadAction::Load
            && d.storeAction() == MTLStoreAction::Store
            && s.storeAction() == MTLStoreAction::Store;
        self.depth.passes.push((RecordedResource::capture(r), both));
    }
}

#[derive(Default)]
pub(super) struct Contacts {
    events: Vec<(Range, Use)>,
    replacements: Vec<(Proof, bool)>,
    pub(super) epoch: usize,
    passes: HashMap<usize, Pass, BuildHasherDefault<U64MixHasher>>,
    tracking: bool,
    direct: bool,
    // Also excludes fixed-level image observations and transfers in this batch.
    pub(super) opaque: bool,
    boundary: Option<super::depth_order::Boundary>,
    pub(super) lease: Option<Arc<Lease>>,
    pub(super) envelope: Option<Envelope>,
    dependencies: Vec<Arc<Lease>>,
    notice: Option<String>,
    failed: Option<Arc<AtomicBool>>,
}

impl Contacts {
    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        !self.tracking
            && !self.direct
            && !self.opaque
            && self.events.is_empty()
            && self.replacements.is_empty()
            && self.passes.is_empty()
            && self.boundary.is_none()
            && self.lease.is_none()
            && self.envelope.is_none()
            && self.dependencies.is_empty()
            && self.notice.is_none()
            && self.failed.is_none()
    }
}

struct Pass {
    test_only: bool,
    admitted: bool,
}

fn overlaps(a: Range, b: Range) -> bool {
    a.heap == b.heap && a.lo < b.hi && b.lo < a.hi
}

#[cfg(test)]
pub(super) fn tracked_contacts() -> Contacts {
    Contacts {
        tracking: true,
        ..Default::default()
    }
}

impl Contacts {
    // The ordered contact stream includes actual uses and named endpoints
    // across all lists. A clear at a temporal cut cannot pass a later reader.
    pub(super) fn render_cut(&mut self) -> Option<usize> {
        if !self.tracking {
            return None;
        }
        // A cached indexed placement may be used on both sides of this
        // cut. Make its next replay contribute a new ordered contact.
        self.epoch += 1;
        Some(self.events.len())
    }

    pub(super) fn untouched_since(&self, at: usize, range: Range) -> bool {
        self.events
            .get(at..)
            .is_some_and(|events| events.iter().all(|&(r, _)| r != range))
    }

    // After the reader neither possible owner can justify another
    // contact, even in the larger placement's padding. Other operands
    // may be used in both branches by their original owner.
    pub(super) fn pair_suffix(&self, at: usize, resize: Resize, operands: &[Range]) -> bool {
        self.events.get(at..).is_some_and(|events| {
            events.iter().all(|&(r, usage)| {
                !resize.overlaps(r)
                    && operands
                        .iter()
                        .all(|&other| !overlaps(r, other) || (r == other && usage != Use::Named))
            })
        })
    }

    pub(super) fn touch(&mut self, r: Range) {
        if self.tracking {
            self.events.push((r, Use::Unknown));
        }
    }
    pub(super) fn named(&mut self, r: Range) {
        if self.tracking {
            self.events.push((r, Use::Named));
        }
    }
    fn classify(&mut self, owner: usize, usage: Use) {
        if let Some((r, u)) = self.events.last_mut() {
            if r.owner == owner && *u == Use::Unknown {
                *u = usage;
                if matches!(usage, Use::Whole | Use::CopySource) {
                    self.epoch += 1;
                }
            }
        }
    }

    pub(super) fn replace(
        &mut self,
        src: Range,
        copy: Range,
        target: Range,
        depth: f32,
        stencil: u8,
    ) -> Result<(), String> {
        if self.events.pop() != Some((target, Use::Unknown)) {
            return Err("missing ordered depth replacement contact".into());
        }
        // Preserve existing same-list admission even if the particular
        // copy is unsuitable for later recovery. The invalid marker stays.
        let mut past = self
            .events
            .iter()
            .rev()
            .copied()
            .filter(|(r, _)| overlaps(*r, target) || overlaps(*r, copy));
        let first = past.find(|&(r, u)| r != src || u != Use::StencilRead);
        let intact = target.lo == src.lo
            && target.hi >= src.hi
            && first == Some((src, Use::CopySource))
            && past.next() == Some((copy, Use::Whole));
        let i = self.replacements.len();
        self.epoch += 1;
        self.replacements.push((
            Proof {
                src,
                copy,
                target,
                values: Values { depth, stencil },
            },
            intact,
        ));
        // A new real clear also touches any older proof about this heap.
        self.events.push((target, Use::Whole));
        self.events.push((src, Use::Replace(i)));
        Ok(())
    }
}

impl Pins {
    pub(in crate::metal::native) fn begin_depth_list(&mut self, plan: &Plan) {
        self.depth.tracking = strict_native();
        self.depth.opaque |= plan.depth.opaque || !plan.rays.is_empty();
        self.depth.passes.clear();
        for (r, test) in &plan.depth.passes {
            // The retained Weak prevents reuse of this identity. Resolve it
            // in ordinary input order, so a stale DSV fails at the actual
            // attachment with the same descriptor context as other views.
            let id = r.0.as_ptr() as usize;
            self.depth
                .passes
                .entry(id)
                .and_modify(|p| p.test_only &= *test)
                .or_insert(Pass {
                    test_only: *test,
                    admitted: false,
                });
        }
    }
    pub(in crate::metal::native) fn finish_depth_list(
        &mut self,
        plan: &Plan,
    ) -> Result<(), String> {
        for (r, _) in &plan.depth.passes {
            if !self.depth.passes[&(r.0.as_ptr() as usize)].admitted {
                // A pass outside the ordinary input path supplies no proof.
                // Preserve the lifetime check for that case too.
                r.live()?;
                self.depth.opaque = true;
            }
        }
        Ok(())
    }
    pub(in crate::metal::native) fn fixed_depth(
        &mut self,
        plan: &Plan,
        i: usize,
        r: &RecordedResource,
    ) {
        if let Some(&usage) = plan.depth.fixed.get(&i) {
            self.depth.classify(r.0.as_ptr() as usize, usage);
        }
    }
    pub(in crate::metal::native) fn depth_group(&mut self, complete: bool, direct_compute: bool) {
        self.depth.opaque |= !complete;
        self.depth.direct = complete && direct_compute;
    }
    pub(in crate::metal::native) fn depth_input(&mut self, plan: &Plan, i: usize, input: &Input) {
        if let Input::Attachment {
            resource,
            slot: 8,
            accesses_storage: true,
            ..
        } = input
        {
            let id = resource.0.as_ptr() as usize;
            if let Some(pass) = self.depth.passes.get_mut(&id) {
                pass.admitted = true;
                if pass.test_only && plan.depth.tests.contains(&i) {
                    self.depth.classify(id, Use::DepthTest);
                }
            }
        }
    }
    // Called only for a tracked final publication. Normal component,
    // swizzle, bounds, table and alias checks must all still succeed.
    pub(in crate::metal::native) fn depth_view(
        &mut self,
        c: &Check,
        owner: &Arc<Resident>,
        view: &View,
        source: Slot,
    ) {
        let a = &c.access;
        if self.depth.direct
            && owner.depth_parent.is_some()
            && c.producer == ShaderProducer::NativeDxil
            && c.stage == ShaderStage::Compute
            && matches!(c.source, Source::Table { .. })
            && c.known_index
            && a.class == Class::Srv
            && a.count == Some(1)
            && matches!(a.kind, ResourceKind::Texture2d { component: 5 })
            && !a.sampled
            && !a.atomic
            && !a.counter
            && !a.nonuniform
            && !a.guarded_index()
            && a.root_index.is_none()
            && a.index_value.is_none()
            && matches!(view, View::Texture {
                ty: MTLTextureType::Type2D, dxgi:22, plane_source:Some(id), readable:true,
                mips:(0,1), slices:(0,1), ..} if *id == source.texture_view_id)
        {
            self.depth
                .classify(Arc::as_ptr(owner) as usize, Use::StencilRead);
        }
    }
}

// No frame, address reuse or timing assumptions. A weak registration
// prevents reuse of its Arc identity, without extending a guest lifetime.
#[derive(Clone, Copy)]
struct Proof {
    src: Range,
    copy: Range,
    target: Range,
    values: Values,
}
impl Proof {
    fn covers(self, r: Range) -> bool {
        overlaps(r, self.target) || overlaps(r, self.copy)
    }
    fn permits(self, r: Range, u: Use) -> bool {
        !self.covers(r)
            || r == self.src && matches!(u, Use::StencilRead | Use::DepthTest)
            || r == self.copy && u == Use::TemporalInput
    }
}
#[derive(Clone)]
struct Saved {
    proof: Proof,
    copy: RecordedResource,
    target: RecordedResource,
}
#[derive(Clone)]
struct Invalid {
    source: RecordedResource,
    range: Range,
    saved: Option<Saved>,
    // A real initialization can be used by later operations in order.
    // Don't forget the invalidation globally until completion confirms it.
    reset: bool,
    last: Arc<Lease>,
}

// Access to the ledger is nested inside the common placement publication
// lock. GPU callbacks use only atomics. The enqueued bit closes the gap
// between successful admission and actually ordering work on a queue.
const PENDING: u8 = 0;
const SUCCESS: u8 = 1;
const FAILED: u8 = 2;
pub(super) struct Lease {
    queue: Weak<Mutex<Option<String>>>,
    enqueued: AtomicBool,
    status: AtomicU8,
}
impl Lease {
    fn ordered(&self, q: &QueueId) -> bool {
        self.queue.as_ptr() == Arc::as_ptr(q) && self.enqueued.load(Ordering::Acquire)
    }
    fn result(&self) -> u8 {
        self.status.load(Ordering::Acquire)
    }
}
// Ordinary contacts need only a weak link to the submission hold.
// Keep an observed failure independently of that hold and of the old
// source registration. A failed replay can leave the replacement unusable
// through another queue or an alias created after the guest releases it.
struct Exposure {
    lease: Arc<Lease>,
    heaps: Vec<Weak<Heap>>,
}
impl Exposure {
    fn live(&self, range: Range) -> bool {
        self.heaps
            .iter()
            .any(|h| h.as_ptr() as usize == range.heap && h.strong_count() != 0)
    }
}
enum Lifetime {
    Ordinary(Weak<Lease>),
    Observed(Exposure),
}
#[derive(Clone, Copy)]
struct Images {
    protected: bool,
    unbounded: bool,
}
struct Flight {
    lifetime: Lifetime,
    touched: Vec<Range>,
    protected: Vec<Range>,
    opaque: bool,
    images: Images,
}
impl Flight {
    fn outstanding(&self) -> bool {
        match &self.lifetime {
            Lifetime::Observed(e) => match e.lease.result() {
                SUCCESS => false,
                FAILED => self.protected.iter().any(|r| e.live(*r)),
                _ => true,
            },
            Lifetime::Ordinary(lease) => lease.strong_count() != 0,
        }
    }

    fn check(
        &self,
        queue: Option<&QueueId>,
        touched: &[Range],
        protected: &[Range],
        opaque: bool,
        images: Images,
    ) -> Result<(), String> {
        // A missing recording cannot be localized. Apply this extra
        // restriction only against protected image transfers.
        let unknown = self.images.protected && images.unbounded;
        if !(intersects(&self.protected, touched)
            || intersects(protected, &self.touched)
            || self.opaque && !protected.is_empty()
            || opaque && !self.protected.is_empty()
            || self.images.unbounded && images.protected
            || unknown)
        {
            return Ok(());
        }
        let lease = match &self.lifetime {
            Lifetime::Ordinary(w) => {
                let Some(lease) = w.upgrade() else {
                    return Ok(());
                };
                lease
            }
            Lifetime::Observed(e) if e.lease.result() == FAILED => {
                if self.protected.iter().any(|r| {
                    e.live(*r) && (opaque || unknown || touched.iter().any(|t| overlaps(*r, *t)))
                }) {
                    return Err("overlap with a failed protected placement submission".into());
                }
                return Ok(());
            }
            Lifetime::Observed(e) => e.lease.clone(),
        };
        if lease.result() == SUCCESS {
            return Ok(());
        }
        if lease.result() == FAILED || !queue.is_some_and(|q| lease.ordered(q)) {
            return Err(
                "overlapping placement reserved by a failed or unordered submission".into(),
            );
        }
        Ok(())
    }

    // check() already requires queue order for every protected overlap
    // and quarantines failures. Check every pending interval as well.
    // Its D3D handle may already have retired.
    fn check_resizes(&self, resizes: &[Resize]) -> Result<(), String> {
        if resizes.is_empty()
            || matches!(&self.lifetime, Lifetime::Observed(e) if e.lease.result() != PENDING)
        {
            return Ok(());
        }
        if self.images.unbounded {
            return Err("unbounded pending placement use conflicts with image resize".into());
        }
        for resize in resizes {
            if let Some(r) = self.touched.iter().find(|&&r| resize.pending_conflict(r)) {
                return Err(format!(
                    "pending placement use conflicts with {} on heap {:#x}, owner {:#x} [{:#x},{:#x})",
                    resize.range_name(), r.heap, r.owner, r.lo, r.hi
                ));
            }
        }
        Ok(())
    }
}

type QueueFault = (Weak<Mutex<Option<String>>>, Arc<AtomicBool>);
type Markers = HashMap<usize, Invalid, BuildHasherDefault<U64MixHasher>>;
#[derive(Default)]
struct History {
    invalid: Markers,
    flying: Vec<Flight>,
    // Raw callers can consume a diagnostic. That cannot repair a device
    // whose physical restoration failed. Keep failure for the queue lifetime.
    queues: Vec<QueueFault>,
}
pub(super) struct Commit {
    history: MutexGuard<'static, History>,
    invalid: Markers,
    flight: Flight,
    new_queue: Option<QueueFault>,
}
impl Commit {
    // All checks, including the other placement proofs, have succeeded.
    pub(super) fn publish(self) {
        let Self {
            mut history,
            invalid,
            flight,
            new_queue,
        } = self;
        if let Some(fault) = new_queue {
            history.queues.push(fault);
        }
        history.invalid = invalid;
        history.flying.push(flight);
    }
}
fn intersects(a: &[Range], b: &[Range]) -> bool {
    a.iter().any(|x| b.iter().any(|y| overlaps(*x, *y)))
}

impl Pins {
    pub(super) fn prepare_depth(
        &mut self,
        queue: Option<&QueueId>,
        live: Option<&super::Registry>,
        reserved: impl Fn(usize) -> bool,
    ) -> Result<Option<Commit>, String> {
        use std::sync::LazyLock;
        static HISTORY: LazyLock<Mutex<History>> = LazyLock::new(Default::default);
        if !strict_native() {
            return Ok(None);
        }
        let mut touched: Vec<_> = self
            .allocations
            .iter()
            .filter_map(|(&id, o)| o.placement.as_ref().map(|p| p.range(id)))
            .collect();
        let mut history = HISTORY.lock().unwrap();
        history.queues.retain(|(q, _)| q.strong_count() != 0);
        let fault = queue.and_then(|q| {
            history
                .queues
                .iter()
                .find(|(w, _)| w.as_ptr() == Arc::as_ptr(q))
                .map(|(_, f)| f.clone())
        });
        if fault.as_ref().is_some_and(|f| f.load(Ordering::Acquire)) {
            return Err("native queue lost after failed protected placement execution".into());
        }
        history.flying.retain(Flight::outstanding);
        // Try only under the common publication, live and flight locks.
        // A pending overlap can disallow a resize while two independent
        // empty checks remain legal. Recheck the full union below.
        self.select_pair(queue, live, reserved, |resize, protected| {
            let pair = Images {
                protected: true,
                unbounded: false,
            };
            for f in &history.flying {
                f.check(queue, &touched, protected, false, pair)?;
                f.check_resizes(&[resize])?;
            }
            Ok(())
        })?;
        let images = Images {
            protected: !self.handoffs.protected.is_empty(),
            // A wildcard alias barrier orders this queue and edits Activity
            // in this Execute. It performs no storage access of its own.
            // Named endpoints and actual uses still appear in touched.
            unbounded: self.invalidations.incomplete,
        };
        if touched.is_empty() && !self.depth.opaque && !images.unbounded {
            return Ok(None);
        }
        history
            .invalid
            .retain(|_, m| m.source.live().is_ok() && !(m.reset && m.last.result() == SUCCESS));
        if self.depth.opaque && (!history.invalid.is_empty() || !self.depth.replacements.is_empty())
        {
            return Err("opaque work cannot prove access to an invalidated depth placement".into());
        }
        let lease = Arc::new(Lease {
            queue: queue.map(Arc::downgrade).unwrap_or_default(),
            enqueued: AtomicBool::new(false),
            status: AtomicU8::new(PENDING),
        });
        let mut invalid = history.invalid.clone();
        let mut protected = Vec::new();
        let mut borrow: Option<Saved> = None;
        let capture = |r: Range| -> Result<RecordedResource, String> {
            let owner = self
                .allocations
                .get(&r.owner)
                .ok_or("depth contact lost its owner")?;
            Ok(RecordedResource(Arc::downgrade(owner)))
        };
        for &(r, usage) in &self.depth.events {
            for m in invalid.values_mut() {
                if !overlaps(r, m.range) && !m.saved.as_ref().is_some_and(|s| s.proof.covers(r)) {
                    continue;
                }
                if !Arc::ptr_eq(&m.last, &lease) {
                    let ordered = queue.is_some_and(|q| m.last.ordered(q));
                    match m.last.result() {
                        FAILED => return Err("failed earlier depth placement submission".into()),
                        PENDING if !ordered => {
                            return Err("unordered pending depth placement submission".into())
                        }
                        _ => {}
                    }
                    if !ordered {
                        m.saved = None;
                    }
                    protected.push(m.range);
                    // The first actual contact can be on the independent
                    // copy or on the extension of the replacement.
                    if r != m.range {
                        protected.push(r);
                    }
                    self.depth.dependencies.push(m.last.clone());
                    m.last = lease.clone();
                }
                if m.reset {
                    continue;
                }
                if let Some(s) = &m.saved {
                    if !s.proof.permits(r, usage) {
                        m.saved = None;
                    }
                }
                if r != m.range || usage == Use::Named {
                    continue;
                }
                if usage == Use::Whole {
                    m.reset = true;
                    m.saved = None;
                    continue;
                }
                let blocked = || {
                    format!(
                        "invalidated opaque depth placement {:#x}, heap {:#x} [{:#x},{:#x}), {usage:?}. \
                         Require a real whole initialization or an uninterrupted, same-queue read of the intact copy",
                        r.owner, r.heap, r.lo, r.hi
                    )
                };
                let saved = m.saved.as_ref().ok_or_else(blocked)?;
                if !matches!(usage, Use::StencilRead | Use::DepthTest)
                    || borrow.as_ref().is_some_and(|b| b.proof.src != r)
                {
                    return Err(blocked());
                }
                borrow = Some(saved.clone());
            }
            if let Use::Replace(i) = usage {
                let (proof, intact) = self.depth.replacements[i];
                protected.extend([proof.copy, proof.target]);
                let saved = if intact {
                    Some(Saved {
                        proof,
                        copy: capture(proof.copy)?,
                        target: capture(proof.target)?,
                    })
                } else {
                    None
                };
                protected.push(r);
                invalid.insert(
                    r.owner,
                    Invalid {
                        source: capture(r)?,
                        range: r,
                        saved,
                        reset: false,
                        last: lease.clone(),
                    },
                );
            }
        }
        if let Some(saved) = borrow {
            let p = saved.proof;
            // The recovery encoders surround the entire submitted batch.
            // Verify both sides, including earlier commands and later lists.
            if self.depth.events.iter().any(|&(r, u)| !p.permits(r, u)) {
                return Err("conflicting contact in read-only depth recovery batch".into());
            }
            // Any intersection between saved proofs must have expired
            // at the second whole copy or replacement. Never let private
            // encoders touch bytes still promised to a different proof.
            if invalid.values().filter_map(|m| m.saved.as_ref()).any(|s| {
                s.proof.src != p.src && (p.covers(s.proof.copy) || p.covers(s.proof.target))
            }) {
                return Err("overlapping independent depth recovery proofs".into());
            }
            let src = invalid
                .get(&p.src.owner)
                .ok_or("lost depth invalidation")?
                .source
                .live()?;
            let copy = saved.copy.live()?;
            let target = saved.target.live()?;
            for (range, owner) in [(p.src, &src), (p.copy, &copy), (p.target, &target)] {
                let id = Arc::as_ptr(owner) as usize;
                if owner.placement.as_ref().map(|p| p.range(id)) != Some(range) {
                    return Err("depth recovery lost its exact placement".into());
                }
                self.allocations.entry(id).or_insert_with(|| owner.clone());
                touched.push(range);
                protected.push(range);
            }
            fn texture(owner: &Resident) -> Result<&MtlTexture, &'static str> {
                owner
                    .depth_parent
                    .as_deref()
                    .ok_or("missing typed depth parent")
            }
            self.depth.envelope = Some(Envelope::new(
                texture(&copy)?,
                texture(&src)?,
                texture(&target)?,
                p.values,
            )?);
            self.depth.notice = Some(format!(
                "D3D12 compatibility read after the producer omitted an alias barrier. \
                 Temporarily restored invalidated opaque depth {:?} at heap {:#x} [{:#x},{:#x}) \
                 from its independent whole copy {:?} at heap {:#x} [{:#x},{:#x}). \
                 Repeated the unchanged full replacement clear {:?} [{:#x},{:#x}), depth {:?}, stencil {}. \
                 No portable data inheritance",
                src.generation, p.src.heap, p.src.lo, p.src.hi,
                copy.generation, p.copy.heap, p.copy.lo, p.copy.hi,
                target.generation, p.target.lo, p.target.hi, p.values.depth, p.values.stencil
            ));
        }
        // Reserve both ways. Earlier ordinary contacts must already be
        // ordered, and later aliases (including new owners) cannot race
        // the initialization, the actual dispatch or its diagnosis.
        protected.append(&mut self.handoffs.protected);
        for f in &history.flying {
            f.check(queue, &touched, &protected, self.depth.opaque, images)?;
            f.check_resizes(&self.resizes)?;
        }
        if !protected.is_empty() && queue.is_none() {
            return Err("protected placements require an observed public queue".into());
        }
        let mut new_queue = None;
        let lifetime = if protected.is_empty() {
            Lifetime::Ordinary(Arc::downgrade(&lease))
        } else {
            self.depth.boundary = Some(super::depth_order::Boundary::new()?);
            self.depth.failed = Some(fault.unwrap_or_else(|| {
                let f = Arc::new(AtomicBool::new(false));
                new_queue = Some((lease.queue.clone(), f.clone()));
                f
            }));
            // Weak heap references prevent ABA while allowing every guest
            // allocation to retire normally. Only protect live intervals.
            let mut heaps = Vec::new();
            for r in &protected {
                if let Some(p) = self
                    .allocations
                    .get(&r.owner)
                    .and_then(|o| o.placement.as_ref())
                {
                    let h = Arc::downgrade(&p.heap);
                    if !heaps.iter().any(|other| Weak::ptr_eq(other, &h)) {
                        heaps.push(h)
                    }
                }
            }
            Lifetime::Observed(Exposure {
                lease: lease.clone(),
                heaps,
            })
        };
        let flight = Flight {
            lifetime,
            touched,
            protected,
            opaque: self.depth.opaque,
            images,
        };
        self.depth.events = Vec::new();
        self.depth.lease = Some(lease);
        Ok(Some(Commit {
            history,
            invalid,
            flight,
            new_queue,
        }))
    }

    pub(in crate::metal::native) fn depth_watched(&self) -> bool {
        self.depth.boundary.is_some()
    }
    pub(in crate::metal::native) fn depth_boundary(
        &self,
    ) -> Option<&crate::metal::queue::MtlCommandBuffer> {
        self.depth.boundary.as_ref().map(|b| &*b.cb)
    }
    pub(in crate::metal::native) fn depth_envelope(&self) -> Option<&Envelope> {
        self.depth.envelope.as_ref()
    }
    pub(super) fn depth_enqueued(&self) {
        if let Some(l) = &self.depth.lease {
            l.enqueued.store(true, Ordering::Release);
        }
    }
    pub(in crate::metal::native) fn depth_outcome(
        &mut self,
    ) -> impl FnOnce(Option<String>) -> Option<String> + Send + 'static + use<> {
        let lease = self
            .depth
            .boundary
            .is_some()
            .then(|| self.depth.lease.clone().unwrap());
        let failed = self.depth.failed.take();
        let deps = std::mem::take(&mut self.depth.dependencies);
        let notice = self.depth.notice.take();
        move |mut error| {
            if let (Some(lease), Some(failed)) = (lease, failed) {
                if failed.load(Ordering::Acquire) || deps.iter().any(|d| d.result() != SUCCESS) {
                    error.get_or_insert_with(|| {
                        "earlier ordered placement did not complete successfully".into()
                    });
                }
                if error.is_some() {
                    failed.store(true, Ordering::Release);
                }
                lease.status.store(
                    if error.is_some() { FAILED } else { SUCCESS },
                    Ordering::Release,
                );
                if error.is_none() {
                    if let Some(message) = notice {
                        log::warn!(target: "d3d", "{message}");
                    }
                }
            }
            error
        }
    }
}
