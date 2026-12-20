//! On Apple family 9, Metal 4 submits temporal MetalFX's Neural Engine request
//! synchronously in preCommit. When async commit offload (`PORT_ASYNC_ML_COMMIT`
//! or `PORT_ASYNC_COMMIT`) is enabled, keeping `MTL4FXTemporalScaler` inline on
//! the queue's `CommitWorker` avoids cross-queue `MTLEvent` round-trips and
//! classic `MTLCommandQueue` contention with Metal 4 passes. Only when async
//! commit offload is disabled do we split onto a classic `MTLCommandQueue` so
//! the caller thread does not block in preCommit.

use super::metalfx::{RetainedTemporalInputs, TemporalScaler};
use super::native::{self, WriteFeedback};
use super::queue::{GpuFeedbackHook, ListType, MtlCommandBuffer, MtlQueue};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, ffi, msg_send, AnyThread, DefinedClass};
use objc2_foundation::NSObject;
use objc2_metal::*;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub(super) fn preferred() -> bool {
    static USE_CLASSIC: OnceLock<bool> = OnceLock::new();
    *USE_CLASSIC.get_or_init(|| {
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
    native: OnceLock<Companion>,
}

struct Companion {
    q: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    event: Retained<ProtocolObject<dyn MTLEvent>>,
    next: AtomicU64,
}

// Metal queues/events can be used across threads. The enclosing D3D queue
// serializes submissions and its worker consumes them in FIFO order.
unsafe impl Send for Companion {}
unsafe impl Sync for Companion {}

impl Companion {
    fn new() -> Self {
        let d = super::device().expect("Metal device for closed temporal command list");
        let q = d
            .dev
            .newCommandQueue()
            .expect("MetalFX command queue allocation");
        q.setLabel(Some(&objc2_foundation::NSString::from_str(
            "Temporal MetalFX",
        )));
        d.with_committed_residency(|| q.addResidencySet(&d.residency));
        Self {
            q,
            event: d.dev.newEvent().expect("MetalFX queue event allocation"),
            next: AtomicU64::new(1),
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
        let output_ready = input_ready + 1;
        let cb = self
            .q
            .commandBuffer()
            .expect("MetalFX command buffer allocation");
        cb.encodeWaitForEvent_value(&self.event, input_ready);
        pass.scaler
            .lock()
            .unwrap()
            .encode_object((&*cb).as_ref(), &pass.inputs.borrowed());
        cb.encodeSignalEvent_value(&self.event, output_ready);
        if hook.is_some() || writes.is_some() {
            if let Some(write) = &writes {
                write.committing(1);
            }
            let committed = super::queue::now_uptime_ns();
            let handler =
                block2::RcBlock::new(move |cb: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
                    let cb = unsafe { cb.as_ref() };
                    if let Some(writes) = &writes {
                        writes.completed(cb.status() == MTLCommandBufferStatus::Completed && cb.error().is_none());
                    }
                    if let Some(hook) = hook {
                        hook(
                            kind as u32,
                            1,
                            committed,
                            (cb.GPUStartTime() * 1e9) as u64,
                            (cb.GPUEndTime() * 1e9) as u64,
                        );
                    }
                });
            unsafe { cb.addCompletedHandler(&*handler as *const _ as *mut _) };
        }
        q.signalEvent_value(&self.event, input_ready);
        // Serialize driver residency-set access with additions/removals just as
        // for the native Metal 4 segments on either side of this pass.
        super::device()
            .unwrap()
            .with_committed_residency(|| {
                #[cfg(target_os = "ios")]
                let _submission = crate::lifecycle::enter();
                cb.commit();
                #[cfg(target_os = "ios")]
                cb.waitUntilScheduled();
            });
        q.waitForEvent_value(&self.event, output_ready);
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
                let companion = self.native.get_or_init(Companion::new);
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
