//! Associate the immutable checks with the logical Metal command buffer.
//! Raw submissions and deferred batches can both outlive the CommandList.
//! Metal 4 permits a single commit per recording. Rejected batches may retry.
use super::{
    registry::{admit_rays, registry, Pins},
    Plan,
};
use crate::metal::{binding::UploadRing, fence::Fence, queue::MtlCommandBuffer};
use objc2::{
    define_class, ffi, msg_send, rc::Retained, runtime::AnyObject, AnyThread, DefinedClass,
};
use objc2_foundation::NSObject;
use std::cell::OnceCell;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc, Mutex, OnceLock,
};

struct Recorded {
    claimed: AtomicBool,
    writes: OnceLock<Arc<super::ConfirmedWrites>>,
    depth: OnceLock<Arc<depth::Vote>>,
    trace: OnceLock<Arc<crate::metal::recipe_trace::Completion>>,
    visible_chunks: usize,
    plan: Box<Plan>,
    ring: Arc<Mutex<UploadRing>>,
    scratch: Option<Arc<Mutex<UploadRing>>>,
}

static RECORDINGS: AtomicUsize = AtomicUsize::new(0);
static KEY: u8 = 0;

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "PortMetalNativeBindings"]
    #[ivars = Recorded]
    struct Recording;
);

impl Drop for Recording {
    fn drop(&mut self) {
        RECORDINGS.fetch_sub(1, Ordering::Release);
    }
}

fn associate(cb: &MtlCommandBuffer, obj: *mut AnyObject) {
    // As in temporal_queue, use an atomic retaining association so the
    // recording lives exactly as long as this use of the command buffer.
    unsafe {
        ffi::objc_setAssociatedObject(
            (cb as *const MtlCommandBuffer).cast_mut().cast(),
            (&raw const KEY).cast(),
            obj,
            ffi::OBJC_ASSOCIATION_RETAIN,
        );
    }
}

fn recording(cb: &MtlCommandBuffer) -> Option<Retained<Recording>> {
    unsafe {
        let obj = ffi::objc_getAssociatedObject(
            (cb as *const MtlCommandBuffer).cast(),
            (&raw const KEY).cast(),
        );
        Retained::retain(obj.cast_mut().cast())
    }
}

// Called only after the whole native batch wins admission and before it
// can reach the commit worker. The single-use recording owns the callback.
pub(in crate::metal) fn trace_completion(
    cb: &MtlCommandBuffer,
    trace: Arc<crate::metal::recipe_trace::Completion>,
) -> bool {
    recording(cb).is_some_and(|r| r.ivars().trace.set(trace).is_ok())
}

mod depth;
mod feedback;
pub(in crate::metal) use feedback::{split_feedback, write_feedback, WriteFeedback};

/// A prepared batch may still hold the old logical buffer after list locks
/// have been released. Keep its checks, bytes and one-commit identity intact.
pub(in crate::metal) fn begin(cb: &mut Retained<MtlCommandBuffer>) -> Result<usize, String> {
    if RECORDINGS.load(Ordering::Acquire) != 0 {
        if let Some(r) = recording(cb) {
            let iv = r.ivars();
            // `CommandList::begin` has already verified `cb` is no longer in
            // any pending queue batch or commit worker. When a `Profile::Compat`
            // recording is already claimed and has no pending completion
            // feedback or temporal segments, detach it and reuse the
            // `MTL4CommandBuffer` instead of allocating a fresh one per reset.
            let reusable = super::registry::compat_relaxed_placements()
                && iv.claimed.load(Ordering::Acquire)
                && iv.plan.temporal_passes == 0
                && iv.writes.get().is_none()
                && iv.depth.get().is_none()
                && iv.trace.get().is_none();
            drop(r);
            if reusable {
                associate(cb, std::ptr::null_mut());
            } else {
                use objc2_metal::MTLDevice;
                *cb = crate::metal::device()
                    .and_then(|d| d.dev.newCommandBuffer())
                    .ok_or("cannot allocate a fresh native command buffer")?;
            }
        }
    }
    Ok(if super::registry::recording_views() {
        crate::metal::view_pool::reserve_native()
    } else {
        0
    })
}

pub(in crate::metal) fn attach(
    cb: &MtlCommandBuffer,
    visible_chunks: usize,
    plan: Box<Plan>,
    ring: Arc<Mutex<UploadRing>>,
    scratch: Option<Arc<Mutex<UploadRing>>>,
) {
    let obj = Recording::alloc().set_ivars(Recorded {
        claimed: AtomicBool::new(false),
        writes: OnceLock::new(),
        depth: OnceLock::new(),
        trace: OnceLock::new(),
        visible_chunks,
        plan,
        ring,
        scratch,
    });
    let obj: Retained<Recording> = unsafe { msg_send![super(obj), init] };
    RECORDINGS.fetch_add(1, Ordering::Release);
    associate(cb, Retained::as_ptr(&obj).cast_mut().cast());
}

#[derive(Default)]
pub(in crate::metal) struct Hold {
    // Collect GPU diagnostics before releasing the corresponding ring.
    rays: Vec<crate::rt::native::Completion>,
    pins: Pins,
    rings: Vec<Arc<Mutex<UploadRing>>>,
}

/// Reserve each recording once, including across concurrent queues. Roll
/// back the entire batch on any error so a repaired descriptor can be retried.
#[derive(Default)]
struct Claims {
    recordings: Vec<Retained<Recording>>,
    accepted: bool,
}

impl Hold {
    pub(in crate::metal) fn depth_boundary(&self) -> Option<&MtlCommandBuffer> { self.pins.depth_boundary() }

    pub(in crate::metal) fn depth_commands(&self) -> Option<(&MtlCommandBuffer,&MtlCommandBuffer)> {
        self.pins.depth_envelope().map(|e|(&*e.before,&*e.after))
    }

    pub(in crate::metal) fn enqueued(&self) {
        self.pins.enqueued();
    }
}

impl Drop for Claims {
    fn drop(&mut self) {
        if !self.accepted {
            for r in &self.recordings {
                r.ivars().claimed.store(false, Ordering::Release);
            }
        }
    }
}

// The private timing queue waits for synchronous commit feedback and reads
// its reports itself. All public queues use ordered completion below.
#[cfg(target_os = "macos")]
impl Hold {
    pub(in crate::metal) fn check_reports(&self) -> Result<(), String> {
        self.pins.reports.iter().try_for_each(|r| r.check())?;
        for msg in self.pins.pair_notices.iter().filter_map(|n| n.get()) {
            log::warn!(target: "d3d", "{msg}");
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
pub(in crate::metal) fn admit(
    cb: &MtlCommandBuffer,
    guarded: bool,
) -> Result<Option<Hold>, String> {
    // Private timing owns this closed recording through feedback. Reject
    // before publication. An untracked lease alone cannot validate a guard.
    if guarded && recording(cb).is_none() {
        return Err("missing native admission for guarded timing".into());
    }
    admit_observed([cb], None::<fn(String)>, None, false).map(|(hold, _)| hold)
}

/// An observed ray batch or guarded mip dispatch uses a private shared event. The queue signals 1
/// after the GPU writes the diagnostics and waits for 2 before publishing
/// its timeline or any later guest signals. Keep all other batches unchanged.
pub(in crate::metal) fn admit_observed<'a>(
    cbs: impl IntoIterator<Item = &'a MtlCommandBuffer>,
    on_fault: Option<impl FnOnce(String) + Send + 'static>,
    errors: Option<&Arc<Mutex<Option<String>>>>,
    unplaced_present: bool,
) -> Result<(Option<Hold>, Option<Arc<Fence>>), String> {
    // Raw work can outlive the last attached recording, and can race
    // creation of placed images. Strict history must see it in both cases.
    if RECORDINGS.load(Ordering::Acquire) == 0 && !super::registry::strict_native() {
        return Ok((None, None));
    }
    let mut hold = Hold::default();
    let mut claims = Claims::default();
    let mut writes = Vec::new();
    let mut complete = true;
    // Keep a single live owner set from the first native recording to the
    // last. A concurrent retirement cannot split a named handoff in two.
    let registry_guard = OnceCell::new();
    // The cache borrows publications from this admission only. A retry
    // must walk the final writes again, even for identical recordings.
    let mut pages = super::indexed::Cache::default();
    for (i, cb) in cbs.into_iter().enumerate() {
        let Some(recording) = recording(cb) else {
            complete &= unplaced_present;
            continue;
        };
        if recording.ivars().claimed.swap(true, Ordering::AcqRel) {
            return Err(format!("command buffer {i}, native Metal 4 recording already submitted or repeated in batch. Begin and record the command list again"));
        }
        claims.recordings.push(recording);
        let recorded = claims.recordings.last().unwrap().ivars();
        hold.pins.visible_chunks = recorded.visible_chunks;
        hold.rings.push(recorded.ring.clone());
        hold.rings.extend(recorded.scratch.iter().cloned());
        let live = registry_guard.get_or_init(|| registry().read().unwrap());
        recorded
            .plan
            .admit_groups(live, &mut hold.pins, &mut pages, cb)
            .map_err(|e| format!("command buffer {i}, {e}"))?;
        admit_rays(&recorded.plan.rays, live, &mut hold.pins, &recorded.ring)
            .map_err(|e| format!("command buffer {i}, {e}"))?;
        writes.push(hold.pins.take_writes(live, &recorded.plan));
    }
    drop(pages);
    if claims.recordings.is_empty() && !super::registry::strict_native() {
        return Ok((None, None));
    }
    hold.pins.finish_batch();
    // Finish every fallible step before taking ownership of any completion.
    // A rejected batch can still be repaired and retried by Rust callers.
    let watch_rays = on_fault.is_some()
        && claims.recordings.iter().any(|r| !r.ivars().plan.rays.is_empty());
    let watch_reports = (!hold.pins.reports.is_empty() || hold.pins.has_handoffs())
        && (errors.is_some() || on_fault.is_some());
    let mut observe = if watch_rays || watch_reports {
        Some(Arc::new(Fence::new(0).ok_or("native completion event allocation failed")?))
    } else {
        None
    };
    let live = registry_guard.get().map(|guard| &**guard);
    let completed = hold.pins.publish_placements(errors, &mut observe, complete, live)?;
    drop(registry_guard);
    let joined = hold.pins.depth_watched().then(|| {
        let extra = hold.pins.depth_envelope();
        let join = depth::Join::new(claims.recordings.len() + if extra.is_some() { 2 } else { 0 });
        for r in &claims.recordings {
            r.ivars().depth.set(join.vote()).unwrap_or_else(|_| unreachable!("one depth vote per recording"));
        }
        if let Some(e) = extra {
            for cb in [&*e.before, &*e.after] {
                attach(cb, 0, Box::default(), hold.rings[0].clone(), None);
                let r = recording(cb).expect("new private depth recording");
                r.ivars().claimed.store(true, Ordering::Release);
                r.ivars().depth.set(join.vote()).unwrap_or_else(|_| unreachable!("new depth vote"));
            }
        }
        join
    });
    let all_parts_observed = claims.recordings.len() == 1 || joined.is_some();
    for (recording, writes) in claims.recordings.iter().zip(writes) {
        if let Some(writes) = hold.pins.commit_writes(writes, all_parts_observed) {
            recording.ivars().writes.set(writes).unwrap_or_else(|_| unreachable!("one admission per recording"));
        }
        hold.rays
            .extend(recording.ivars().plan.rays.iter().map(|r| r.completion()));
    }
    claims.accepted = true;
    hold.pins.publish_loads();
    hold.pins.warn_copy();
    for warning in hold.pins.handoff_warnings.drain(..) {
        log::warn!(target: "d3d", "{warning}");
    }
    let gate = observe.map(|gate| {
        let errors = errors.cloned();
        let reports = std::mem::take(&mut hold.pins.reports);
        let rays = std::mem::take(&mut hold.rays);
        let done = gate.clone();
        let depth_outcome = hold.pins.depth_outcome();
        gate.on_queue_barrier(
            1,
            Box::new(move || {
                let mut first = None;
                for ray in rays {
                    if let Err(e) = ray.check() {
                        first.get_or_insert(e);
                    }
                }
                for report in &reports {
                    if let Err(e) = report.check() {
                        first.get_or_insert(e);
                    }
                }
                let finish = move |physical: bool| {
                    if !physical {
                        first.get_or_insert_with(|| "failed or incomplete physical placement execution".into());
                    }
                    let first = depth_outcome(first);
                    let success = first.is_none();
                    if let Some(e) = first {
                        if let Some(on_fault) = on_fault {
                            on_fault(e);
                        } else if let Some(errors) = errors {
                            log::error!(target: "d3d", "native queue completion: {e}");
                            *errors.lock().unwrap() = Some(e);
                        }
                    }
                    completed(success);
                    // A private event, with no deferred signals or queue backpointer.
                    done.signal_cpu(2);
                };
                if let Some(join) = joined {
                    join.ordered(Box::new(finish));
                } else {
                    finish(true);
                }
            }),
        );
        gate
    });
    let retain = !hold.rings.is_empty() || hold.pins.holds_untracked_work();
    Ok((retain.then_some(hold), gate))
}
