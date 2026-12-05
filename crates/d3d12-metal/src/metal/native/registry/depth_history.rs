//! Submission history for opaque depth placements. A compatibility clear
//! really replaces the source. A subsequent Execute starts a fresh alias
//! interval, but that alone cannot make the old depth/stencil bytes valid.
use super::{
    depth_order::{Envelope, Values},
    depth_reuse::placement,
    handoff::QueueId,
    strict_native, Class, MtlTexture, Pins, Range, RecordedResource, Resident, Resource, Slot,
    View,
};
use crate::metal::native::{
    record::{Check, Source},
    Input, Plan, Step,
};
use dxil_metal::{native_dxil::ResourceKind, ShaderProducer, ShaderStage};
use objc2_metal::{MTL4RenderPassDescriptor, MTLLoadAction, MTLStoreAction, MTLTextureType};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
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
    tests: HashSet<usize>,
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
    passes: HashMap<usize, bool>,
    direct: bool,
    opaque: bool,
    boundary: Option<super::depth_order::Boundary>,
    pub(super) lease: Option<Arc<Lease>>,
    pub(super) envelope: Option<Envelope>,
    dependencies: Vec<Arc<Lease>>,
    notice: Option<String>,
    failed: Option<Arc<AtomicBool>>,
}

fn overlaps(a: Range, b: Range) -> bool {
    a.heap == b.heap && a.lo < b.hi && b.lo < a.hi
}

impl Contacts {
    pub(super) fn touch(&mut self, r: Range) {
        self.events.push((r, Use::Unknown));
    }
    pub(super) fn named(&mut self, r: Range) {
        self.events.push((r, Use::Named));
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
                .and_modify(|ok| *ok &= *test)
                .or_insert(*test);
        }
    }
    pub(in crate::metal::native) fn finish_depth_list(&mut self, plan: &Plan) -> Result<(), String> {
        for (r, _) in &plan.depth.passes {
            if !self.allocations.contains_key(&(r.0.as_ptr() as usize)) {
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
    ) -> Result<(), String> {
        if let Some(&usage) = plan.depth.fixed.get(&i) {
            self.depth.classify(r.0.as_ptr() as usize, usage);
        }
        Ok(())
    }
    pub(in crate::metal::native) fn depth_dispatch(&mut self, direct: bool) {
        self.depth.direct = direct;
    }
    pub(in crate::metal::native) fn depth_input(&mut self, plan: &Plan, i: usize, input: &Input) {
        if let Input::Attachment { resource, .. } = input {
            let id = resource.0.as_ptr() as usize;
            if plan.depth.tests.contains(&i) && self.depth.passes.get(&id) == Some(&true) {
                self.depth.classify(id, Use::DepthTest);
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
struct Flight {
    lease: Weak<Lease>,
    touched: Vec<Range>,
    protected: Vec<Range>,
    opaque: bool,
}
type Markers = HashMap<usize, Invalid>;
#[derive(Default)]
struct History {
    invalid: Markers,
    flying: Vec<Flight>,
    // Raw callers can consume a diagnostic. That cannot repair a device
    // whose physical restoration failed. Keep failure for the queue lifetime.
    queues: Vec<(Weak<Mutex<Option<String>>>, Arc<AtomicBool>)>,
}
pub(super) struct Commit {
    history: MutexGuard<'static, History>,
    invalid: Markers,
    flight: Flight,
}
impl Commit {
    // All checks, including the other placement proofs, have succeeded.
    pub(super) fn publish(self) {
        let Self {
            mut history,
            invalid,
            flight,
        } = self;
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
            return Err("native queue lost after failed depth placement execution".into());
        }
        if touched.is_empty() && !self.depth.opaque {
            return Ok(None);
        }
        history
            .flying
            .retain(|f| f.lease.upgrade().is_some_and(|l| l.result() != SUCCESS));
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
                    "invalidated opaque depth placement {:#x}, heap {:#x} [{:#x},{:#x}), {usage:?}. Require a real whole initialization or an uninterrupted, same-queue read of the intact copy",
                    r.owner,r.heap,r.lo,r.hi)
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
            let texture =
                |r: &Arc<Resident>| r.depth_parent.clone().ok_or("missing typed depth parent");
            self.depth.envelope = Some(Envelope::new(
                &*texture(&copy)?,
                &*texture(&src)?,
                &*texture(&target)?,
                p.values,
            )?);
            self.depth.notice=Some(format!(
                "D3D12 compatibility read after missing alias barrier. Temporarily restored invalidated opaque depth {:?} at heap {:#x} [{:#x},{:#x}) from its independent whole copy {:?} at heap {:#x} [{:#x},{:#x}). Repeated the unchanged full replacement clear {:?} [{:#x},{:#x}), depth {:?}, stencil {}. No portable data inheritance",
                src.generation,p.src.heap,p.src.lo,p.src.hi,copy.generation,p.copy.heap,p.copy.lo,p.copy.hi,
                target.generation,p.target.lo,p.target.hi,p.values.depth,p.values.stencil));
        }
        for f in &history.flying {
            if !(intersects(&f.protected, &touched)
                || intersects(&protected, &f.touched)
                || f.opaque && !protected.is_empty()
                || self.depth.opaque && !f.protected.is_empty())
            {
                continue;
            }
            let Some(other) = f.lease.upgrade() else {
                continue;
            };
            if other.result() == SUCCESS {
                continue;
            }
            if other.result() == FAILED || !queue.is_some_and(|q| other.ordered(q)) {
                return Err(
                    "overlapping depth placement reserved by a failed or unordered submission"
                        .into(),
                );
            }
        }
        if !protected.is_empty() && queue.is_none() {
            return Err("depth placement recovery requires an observed public queue".into());
        }
        if !protected.is_empty() {
            self.depth.boundary = Some(super::depth_order::Boundary::new()?);
            self.depth.failed = Some(fault.unwrap_or_else(|| {
                let f = Arc::new(AtomicBool::new(false));
                history.queues.push((lease.queue.clone(), f.clone()));
                f
            }));
        }
        let flight = Flight {
            lease: Arc::downgrade(&lease),
            touched,
            protected,
            opaque: self.depth.opaque,
        };
        self.depth.events = Vec::new();
        self.depth.lease = Some(lease);
        Ok(Some(Commit {
            history,
            invalid,
            flight,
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
                        "earlier ordered depth placement did not complete successfully".into()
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
                        log::warn!(target:"d3d","{message}");
                    }
                }
            }
            error
        }
    }
}
