//! On Apple family 9, Metal 4 submits temporal MetalFX's Neural Engine request
//! synchronously in preCommit. When async commit offload (`PORT_ASYNC_ML_COMMIT`
//! or `PORT_ASYNC_COMMIT`) is enabled, keeping `MTL4FXTemporalScaler` inline on
//! the queue's `CommitWorker` avoids cross-queue `MTLEvent` round-trips. Only when
//! async commit offload is disabled do we split the pass onto a companion Metal 4
//! queue, whose own thread encodes and commits it so that the caller does not block
//! in preCommit.

use super::metalfx::{RetainedTemporalInputs, TemporalScaler};
use super::native::{self, WriteFeedback};
use super::queue::{GpuFeedbackHook, ListType, MtlCommandBuffer, MtlQueue};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, ffi, msg_send, AnyThread, DefinedClass};
use objc2_foundation::{NSObject, NSString};
use objc2_metal::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;

pub(super) fn preferred() -> bool {
    static USE_COMPANION: OnceLock<bool> = OnceLock::new();
    *USE_COMPANION.get_or_init(|| {
        cfg!(target_os = "macos")
            && !super::queue::async_ml_commit()
            && !super::queue::async_commit()
            && super::device().is_some_and(|d| {
                d.dev.supportsFamily(MTLGPUFamily::Apple9)
                    && !d.dev.supportsFamily(MTLGPUFamily::Apple10)
            })
    })
}

pub(super) struct Segment {
    pub cb: Retained<MtlCommandBuffer>,
    pub load_point: Option<Arc<native::render_load::Point>>,
    pub scaler: Arc<Mutex<TemporalScaler>>,
    pub inputs: RetainedTemporalInputs,
}

static RECORDINGS: AtomicUsize = AtomicUsize::new(0);
static RECORDING_KEY: u8 = 0;

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "PortMetalTemporalRecording"]
    #[ivars = Vec<Segment>]
    struct Recording;
);

impl Drop for Recording {
    fn drop(&mut self) {
        RECORDINGS.fetch_sub(1, Ordering::Release);
    }
}

fn set_recording(cb: &MtlCommandBuffer, recording: *mut AnyObject) {
    // The runtime retains the plan for exactly this recording of the reusable
    // command buffer, including when only a deferred submission owns that CB.
    unsafe {
        ffi::objc_setAssociatedObject(
            (cb as *const MtlCommandBuffer).cast_mut().cast(),
            (&raw const RECORDING_KEY).cast(),
            recording,
            ffi::OBJC_ASSOCIATION_RETAIN,
        );
    }
}

pub(super) fn attach_recording(cb: &MtlCommandBuffer, segments: Vec<Segment>) {
    let obj = Recording::alloc().set_ivars(segments);
    let obj: Retained<Recording> = unsafe { msg_send![super(obj), init] };
    RECORDINGS.fetch_add(1, Ordering::Release);
    set_recording(cb, Retained::as_ptr(&obj).cast_mut().cast());
}

pub(super) fn clear_recording(cb: &MtlCommandBuffer) {
    if RECORDINGS.load(Ordering::Acquire) != 0 {
        set_recording(cb, std::ptr::null_mut());
    }
}

fn recording(cb: &MtlCommandBuffer) -> Option<Retained<Recording>> {
    // The atomic retaining association keeps the result alive across a concurrent
    // reset. Retain it explicitly for the full submission.
    unsafe {
        let obj = ffi::objc_getAssociatedObject(
            (cb as *const MtlCommandBuffer).cast(),
            (&raw const RECORDING_KEY).cast(),
        );
        Retained::retain(obj.cast_mut().cast())
    }
}

pub(super) fn single_load_point(cb: &MtlCommandBuffer) -> Option<Arc<native::render_load::Point>> {
    let recording = recording(cb)?;
    let [pass] = recording.ivars().as_slice() else { return None };
    pass.load_point.clone()
}

/// One companion queue and timeline per D3D queue. Unrelated D3D queues can
/// therefore wait on each other's fences without blocking a shared MetalFX queue.
#[derive(Default)]
pub(super) struct TemporalQueue {
    companion: OnceLock<Companion>,
}

/// One pass to encode, commit and signal on the companion thread.
struct Job {
    scaler: Arc<Mutex<TemporalScaler>>,
    inputs: RetainedTemporalInputs,
    input_ready: u64,
    kind: ListType,
    hook: Option<GpuFeedbackHook>,
    writes: Option<WriteFeedback>,
}

// Retained Metal textures and fences can be used from any thread. The job moves
// to the single companion thread and is only read there.
unsafe impl Send for Job {}

struct Companion {
    event: Retained<ProtocolObject<dyn MTLSharedEvent>>,
    next: AtomicU64,
    jobs: Mutex<Option<Sender<Job>>>,
    thread: Option<JoinHandle<()>>,
}

// Metal events can be used across threads. The enclosing D3D queue serializes
// submissions and the companion thread consumes them in FIFO order.
unsafe impl Send for Companion {}
unsafe impl Sync for Companion {}

/// A command buffer and everything Metal 4 needs alive until `done` is signaled.
struct InFlight {
    cb: Retained<MtlCommandBuffer>,
    allocator: Retained<ProtocolObject<dyn MTL4CommandAllocator>>,
    job: Option<Job>,
    done: u64,
}

struct Worker {
    q: Retained<MtlQueue>,
    event: Retained<ProtocolObject<dyn MTLSharedEvent>>,
    in_flight: VecDeque<InFlight>,
}

// The Metal objects are created on the submitting thread and then used only here.
unsafe impl Send for Worker {}

impl Worker {
    /// Reuse the oldest recording once the GPU has finished with it.
    fn recording(&mut self) -> Option<InFlight> {
        if self.in_flight.front().is_some_and(|r| self.event.signaledValue() >= r.done) {
            let mut r = self.in_flight.pop_front()?;
            r.job = None;
            r.allocator.reset();
            return Some(r);
        }
        let d = super::device()?;
        Some(InFlight {
            cb: d.dev.newCommandBuffer()?,
            allocator: d.dev.newCommandAllocator()?,
            job: None,
            done: 0,
        })
    }

    fn run(mut self, jobs: Receiver<Job>) {
        let event = self.event.clone();
        let event = ProtocolObject::from_ref(&*event);
        while let Ok(mut job) = jobs.recv() {
            objc2::rc::autoreleasepool(|_| {
                let (input_ready, output_ready) = (job.input_ready, job.input_ready + 1);
                self.q.waitForEvent_value(event, input_ready);
                if let Some(mut r) = self.recording() {
                    r.cb.beginCommandBufferWithAllocator(&r.allocator);
                    job.scaler.lock().unwrap().encode(&r.cb, &job.inputs.borrowed());
                    r.cb.endCommandBuffer();
                    let writes = job.writes.take().into_iter().collect();
                    super::queue::commit_native(&self.q, &[&r.cb], job.kind, job.hook, writes, true);
                    r.done = output_ready;
                    r.job = Some(job);
                    self.in_flight.push_back(r);
                } else {
                    // The D3D queue already waits for this value. Keep it running.
                    log::error!(target: "d3d", "metalfx: could not allocate a companion command buffer");
                }
                self.q.signalEvent_value(event, output_ready);
            });
        }
        // Inputs and allocators must outlive the GPU work that uses them.
        if let Some(last) = self.in_flight.back() {
            if !self.event.waitUntilSignaledValue_timeoutMS(last.done, 10_000) {
                log::error!(target: "d3d", "metalfx: companion queue did not drain, leaking its recordings");
                std::mem::forget(self.in_flight);
            }
        }
    }
}

impl Companion {
    fn new() -> Self {
        let d = super::device().expect("Metal device for closed temporal command list");
        let q = d.dev.newMTL4CommandQueue().expect("MetalFX command queue allocation");
        d.attach_residency(&q);
        let event = d.dev.newSharedEvent().expect("MetalFX queue event allocation");
        event.setLabel(Some(&NSString::from_str("Temporal MetalFX")));
        let worker = Worker { q, event: event.clone(), in_flight: VecDeque::new() };
        let (tx, rx) = channel();
        let thread = std::thread::Builder::new()
            .name("metalfx-companion".into())
            .spawn(move || worker.run(rx))
            .expect("spawn MetalFX companion thread");
        Self {
            event,
            next: AtomicU64::new(1),
            jobs: Mutex::new(Some(tx)),
            thread: Some(thread),
        }
    }

    fn submit(
        &self,
        q: &MtlQueue,
        pass: &Segment,
        kind: ListType,
        hook: Option<GpuFeedbackHook>,
        writes: Option<WriteFeedback>,
    ) {
        let input_ready = self.next.fetch_add(2, Ordering::Relaxed);
        let event = ProtocolObject::from_ref(&*self.event);
        q.signalEvent_value(event, input_ready);
        let job = Job {
            scaler: Arc::clone(&pass.scaler),
            inputs: pass.inputs.borrowed().retained(),
            input_ready,
            kind,
            hook,
            writes,
        };
        let sent = self.jobs.lock().unwrap().as_ref().is_some_and(|tx| tx.send(job).is_ok());
        if sent {
            q.waitForEvent_value(event, input_ready + 1);
        } else {
            log::error!(target: "d3d", "metalfx: companion thread is gone, skipping a temporal pass");
        }
    }
}

impl Drop for Companion {
    fn drop(&mut self) {
        // Closing the channel ends the worker once it has committed every pass.
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl TemporalQueue {
    pub(super) fn submit(
        &self,
        q: &MtlQueue,
        cbs: &[&MtlCommandBuffer],
        kind: ListType,
        hook: Option<GpuFeedbackHook>,
        commit_native: impl Fn(&[&MtlCommandBuffer], Vec<WriteFeedback>),
    ) {
        if RECORDINGS.load(Ordering::Acquire) == 0 {
            return commit_native(cbs, native::write_feedback(cbs));
        }
        let mut start = 0;
        for (i, cb) in cbs.iter().enumerate() {
            if let Some(recording) = recording(cb) {
                let companion = self.companion.get_or_init(Companion::new);
                // One vote for the prefix, one for each companion and
                // one for each continuation. Other lists in the prefix
                // retain their independent, single-commit feedback.
                let mut parts = native::split_feedback(cb, recording.ivars().len());
                let mut next = || parts.as_mut()?.next();
                let mut prefix = native::write_feedback(&cbs[start..i]);
                prefix.extend(next());
                commit_native(&cbs[start..=i], prefix);
                for pass in recording.ivars() {
                    companion.submit(q, pass, kind, hook, next());
                    let feedback = next().into_iter().collect();
                    if let Some(init) = pass.load_point.as_ref().and_then(|p| p.commands()) {
                        // One physical vote covers both command buffers after
                        // the companion wait, including any initialization error.
                        commit_native(&[init, &pass.cb], feedback);
                    } else {
                        commit_native(&[&pass.cb], feedback);
                    }
                }
                start = i + 1;
            }
        }
        if start < cbs.len() {
            commit_native(&cbs[start..], native::write_feedback(&cbs[start..]));
        }
    }
}
