//! A Metal 4 command buffer can be deferred, batched, reused, or never
//! submitted. Tie staging to the recording (as for temporal_queue), and retain
//! it independently through feedback on *every* submission of that recording.

use super::{Copies, Recorder, Snapshot};
use crate::metal::queue::{self, GpuFeedbackHook, ListType, MtlCommandBuffer, MtlQueue};
use objc2::{define_class, ffi, msg_send, rc::Retained, runtime::ProtocolObject, AnyThread, DefinedClass};
use objc2_foundation::NSObject;
use objc2_metal::*;
use std::ptr::NonNull;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    mpsc, Arc, Mutex,
};

static ATTACHED: AtomicUsize = AtomicUsize::new(0);
static KEY: u8 = 0;

struct Pending {
    recorder: &'static Recorder,
    copies: Arc<Copies>,
    state: Mutex<State>,
}

enum State {
    Recorded(Box<Snapshot>),
    Submitted(Box<Snapshot>),
    Done,
}

impl Pending {
    fn submit(&self) {
        let mut state = self.state.lock().unwrap();
        match std::mem::replace(&mut *state, State::Done) {
            State::Recorded(s) => match self.copies.still_live(self.recorder) {
                Ok(()) => *state = State::Submitted(s),
                Err(e) => self.recorder.complete(Err(e)),
            },
            State::Submitted(_) => self
                .recorder
                .complete(Err("recording resubmitted before the first readback completed".into())),
            State::Done => {}
        }
    }

    fn completed(&self, fb: &ProtocolObject<dyn MTL4CommitFeedback>) {
        let mut state = self.state.lock().unwrap();
        let State::Submitted(mut snapshot) = std::mem::replace(&mut *state, State::Done) else { return };
        let result = if let Some(e) = fb.error() {
            Err(format!("Metal commit failed: {e}"))
        } else {
            self.copies.download(&mut snapshot)
        };
        drop(state);
        self.recorder.complete(result.and_then(|_| snapshot.write_new(&self.recorder.dest)));
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !matches!(self.state.get_mut().unwrap(), State::Done) {
            self.recorder.complete(Err("selected recording discarded without successful submission".into()));
        }
    }
}

// A replay also needs the actual commit error. A successful queue timeline
// signal alone would make a failed no-op look like a matching dispatch.
enum Feedback {
    Capture(Pending),
    Replay(mpsc::Sender<Result<(), String>>),
}

impl Drop for Feedback {
    fn drop(&mut self) {
        ATTACHED.fetch_sub(1, Ordering::Release);
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "PortDispatchSnapshotRecording"]
    #[ivars = Arc<Feedback>]
    struct Recording;
);

pub(super) fn attach(
    cb: &MtlCommandBuffer,
    recorder: &'static Recorder,
    snapshot: Snapshot,
    copies: Arc<Copies>,
) {
    associate(
        cb,
        Feedback::Capture(Pending {
            recorder,
            copies,
            state: Mutex::new(State::Recorded(Box::new(snapshot))),
        }),
    );
}

pub(in crate::metal::dispatch_snapshot) fn replay_feedback(
    cb: &MtlCommandBuffer,
) -> mpsc::Receiver<Result<(), String>> {
    let (tx, rx) = mpsc::channel();
    associate(cb, Feedback::Replay(tx));
    rx
}

fn associate(cb: &MtlCommandBuffer, feedback: Feedback) {
    ATTACHED.fetch_add(1, Ordering::Release);
    let obj = Recording::alloc().set_ivars(Arc::new(feedback));
    let obj: Retained<Recording> = unsafe { msg_send![super(obj), init] };
    unsafe {
        ffi::objc_setAssociatedObject(
            std::ptr::from_ref(cb).cast_mut().cast(),
            (&raw const KEY).cast(),
            Retained::as_ptr(&obj).cast_mut().cast(),
            ffi::OBJC_ASSOCIATION_RETAIN,
        )
    };
}

#[inline]
pub(crate) fn clear_recording(cb: &MtlCommandBuffer) {
    if ATTACHED.load(Ordering::Acquire) != 0 {
        unsafe {
            ffi::objc_setAssociatedObject(
                std::ptr::from_ref(cb).cast_mut().cast(),
                (&raw const KEY).cast(),
                std::ptr::null_mut(),
                ffi::OBJC_ASSOCIATION_RETAIN,
            )
        };
    }
}

#[inline]
pub(crate) fn commit(
    q: &MtlQueue,
    cbs: &[&MtlCommandBuffer],
    kind: ListType,
    hook: Option<GpuFeedbackHook>,
    writes: &[crate::metal::native::WriteFeedback],
) -> bool {
    ATTACHED.load(Ordering::Acquire) != 0 && commit_if_recorded(q, cbs, kind, hook, writes)
}

#[cold]
fn commit_if_recorded(
    q: &MtlQueue,
    cbs: &[&MtlCommandBuffer],
    kind: ListType,
    hook: Option<GpuFeedbackHook>,
    writes: &[crate::metal::native::WriteFeedback],
) -> bool {
    let mut selected = Vec::new();
    for &cb in cbs {
        let obj = unsafe {
            let p = ffi::objc_getAssociatedObject(std::ptr::from_ref(cb).cast(), (&raw const KEY).cast());
            Retained::<Recording>::retain(p.cast_mut().cast())
        };
        if let Some(recording) = obj {
            // There is only one selected dispatch per process. Seeing it twice
            // in this batch invalidates the capture in submit().
            if let Feedback::Capture(p) = &**recording.ivars() {
                p.submit();
            }
            selected.push(recording.ivars().clone());
        }
    }
    if selected.is_empty() {
        return false;
    }
    let mut ptrs: Vec<_> = cbs.iter().map(|&cb| NonNull::from(cb)).collect();
    let n = ptrs.len() as u32;
    let start = queue::now_uptime_ns();
    let writes = writes.to_vec();
    let handler = block2::RcBlock::new(move |fb: NonNull<ProtocolObject<dyn MTL4CommitFeedback>>| {
        let fb = unsafe { fb.as_ref() };
        for write in &writes {
            write.completed(fb.error().is_none());
        }
        if let Some(hook) = hook {
            hook(kind as u32, n, start, (fb.GPUStartTime() * 1e9) as u64, (fb.GPUEndTime() * 1e9) as u64);
        }
        for feedback in &selected {
            match &**feedback {
                Feedback::Capture(p) => p.completed(fb),
                Feedback::Replay(tx) => {
                    let _ = tx.send(match fb.error() {
                        None => Ok(()),
                        Some(e) => Err(format!("Metal replay failed: {e}")),
                    });
                }
            }
        }
    });
    let opts = MTL4CommitOptions::new();
    unsafe {
        opts.addFeedbackHandler(&*handler as *const _ as *mut _);
        q.commit_count_options(NonNull::new(ptrs.as_mut_ptr()).unwrap(), ptrs.len(), &opts);
    }
    true
}
