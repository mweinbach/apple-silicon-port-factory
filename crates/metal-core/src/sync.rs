//! Listener-backed `MTLSharedEvent` synchronization shared across all Metal 4 backends.
//!
//! * GPU signal/wait: [`SharedEvent::signal_gpu`] / [`SharedEvent::wait_gpu`] on `MTL4CommandQueue`.
//! * CPU signal: [`SharedEvent::signal_cpu`].
//! * Completion callbacks: one process-wide `USER_INTERACTIVE` `MTLSharedEventListener`.
//!   Callbacks run on a libdispatch thread (no Win32 TEB).

use crate::device::MtlDevice;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::AnyThread;
use objc2_metal::*;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

pub type MtlEvent = ProtocolObject<dyn MTLSharedEvent>;

/// Process-wide monotonic counter bumped whenever any `SharedEvent` observes a
/// new completion, avoiding cross-event lag when a caller waits on event B and
/// immediately polls event A while A's listener callback is still queued.
#[repr(align(128))]
struct AlignedEpoch(AtomicU64);

static ANY_EVENT_COMPLETED_EPOCH: AlignedEpoch = AlignedEpoch(AtomicU64::new(1));

#[inline]
fn bump_epoch() {
    ANY_EVENT_COMPLETED_EPOCH.0.fetch_add(1, Ordering::Release);
}

#[inline]
fn load_epoch() -> u64 {
    ANY_EVENT_COMPLETED_EPOCH.0.load(Ordering::Acquire)
}

/// Shared completion-tracking state kept behind `Arc` so in-flight listener
/// blocks never dangle if the owning [`SharedEvent`] is dropped early.
/// `completed` (written by the listener thread, read by pollers) is isolated
/// on its own 128-byte Apple Silicon cache line from `emitted`/`armed`.
#[repr(C, align(128))]
pub struct CompletionState {
    completed: AtomicU64,
    last_global_epoch: AtomicU64,
    _pad: [u64; 14],
    emitted: AtomicU64,
    armed: AtomicU64,
}

impl CompletionState {
    #[inline]
    pub fn completed(&self) -> u64 {
        self.completed.load(Ordering::Acquire)
    }

    #[inline]
    pub fn armed(&self) -> u64 {
        self.armed.load(Ordering::Acquire)
    }
}

struct Listener(Retained<MTLSharedEventListener>);
unsafe impl Send for Listener {}
unsafe impl Sync for Listener {}

/// Create a dedicated serial `USER_INTERACTIVE` `MTLSharedEventListener`.
pub fn new_listener(name: &str) -> Retained<MTLSharedEventListener> {
    let attr = dispatch2::DispatchQueueAttr::with_qos_class(
        dispatch2::DispatchQueueAttr::SERIAL,
        dispatch2::DispatchQoS::UserInteractive,
        0,
    );
    let q = dispatch2::DispatchQueue::new(name, Some(&attr));
    unsafe { MTLSharedEventListener::initWithDispatchQueue(MTLSharedEventListener::alloc(), &q) }
}

/// Process-wide `USER_INTERACTIVE` shared-event listener.
pub fn shared_listener() -> &'static MTLSharedEventListener {
    static L: OnceLock<Listener> = OnceLock::new();
    &L.get_or_init(|| Listener(new_listener("port.mtl.shared_event_listener")))
        .0
}

fn register_completion_listener(
    ev: &MtlEvent,
    state: Arc<CompletionState>,
    target: u64,
    on_observe: Option<fn()>,
) {
    let block = block2::RcBlock::new(
        move |_e_ptr: NonNull<ProtocolObject<dyn MTLSharedEvent>>, signaled_val: u64| {
            let actual = signaled_val.max(target);
            if let Some(cb) = on_observe {
                cb();
            }
            let prev = state.completed.fetch_max(actual, Ordering::AcqRel);
            if actual > prev {
                bump_epoch();
            }
            // Never re-enter `notifyListener:atValue:block:` from the serial listener
            // callback (deadlocks Metal's listener dispatch). Subsequent `completed()`
            // polls re-arm from the caller thread if `actual < emitted`.
            let _ = state
                .armed
                .compare_exchange(target, 0, Ordering::Release, Ordering::Relaxed);
        },
    );
    unsafe {
        ev.notifyListener_atValue_block(shared_listener(), target, &*block as *const _ as *mut _);
    }
}

/// API-agnostic wrapper around `MTLSharedEvent` with an atomic listener-backed
/// completion cache eliminating per-poll ObjC `signaledValue` calls.
pub struct SharedEvent {
    pub ev: Retained<MtlEvent>,
    state: Arc<CompletionState>,
    on_observe: Option<fn()>,
}
unsafe impl Send for SharedEvent {}
unsafe impl Sync for SharedEvent {}

impl SharedEvent {
    pub fn new(initial: u64) -> Option<Self> {
        Self::new_with_observer(initial, None)
    }

    /// Create an event with an optional callback invoked whenever a higher value
    /// is observed (used by `d3d12-metal` to drain ready timestamp resolves).
    pub fn new_with_observer(initial: u64, on_observe: Option<fn()>) -> Option<Self> {
        let d = crate::device::device()?;
        Self::new_on(&d.dev, initial, on_observe)
    }

    pub fn new_on(dev: &MtlDevice, initial: u64, on_observe: Option<fn()>) -> Option<Self> {
        let ev = dev.newSharedEvent()?;
        ev.setSignaledValue(initial);
        Some(Self {
            ev,
            state: Arc::new(CompletionState {
                completed: AtomicU64::new(initial),
                last_global_epoch: AtomicU64::new(load_epoch()),
                _pad: [0; 14],
                emitted: AtomicU64::new(initial),
                armed: AtomicU64::new(0),
            }),
            on_observe,
        })
    }

    #[inline]
    pub fn ev_key(&self) -> usize {
        Retained::as_ptr(&self.ev) as usize
    }

    #[inline]
    pub fn emitted_value(&self) -> u64 {
        self.state.emitted.load(Ordering::Acquire)
    }

    #[inline]
    pub fn note_gpu_signal_emitted(&self, v: u64) {
        self.state.emitted.fetch_max(v, Ordering::SeqCst);
    }

    /// Record `v` as emitted and enqueue `signalEvent:value:` on `queue`.
    #[inline]
    pub fn signal_gpu(&self, queue: &ProtocolObject<dyn MTL4CommandQueue>, v: u64) {
        self.note_gpu_signal_emitted(v);
        queue.signalEvent_value(ProtocolObject::from_ref(&*self.ev), v);
    }

    /// Enqueue `waitForEvent:value:` on `queue`.
    #[inline]
    pub fn wait_gpu(&self, queue: &ProtocolObject<dyn MTL4CommandQueue>, v: u64) {
        queue.waitForEvent_value(ProtocolObject::from_ref(&*self.ev), v);
    }

    #[inline]
    pub fn note_cpu_signal_applied(&self, v: u64) {
        self.state.emitted.fetch_max(v, Ordering::SeqCst);
        let prev = self.state.completed.fetch_max(v, Ordering::AcqRel);
        if v > prev {
            bump_epoch();
        }
    }

    /// Immediately signal `v` from the CPU.
    #[inline]
    pub fn signal_cpu(&self, v: u64) {
        self.ev.setSignaledValue(v);
        self.note_cpu_signal_applied(v);
    }

    #[inline]
    pub fn record_observed(&self, v: u64) -> u64 {
        if v > self.state.completed.load(Ordering::Acquire) {
            if let Some(cb) = self.on_observe {
                cb();
            }
        }
        let prev = self.state.completed.fetch_max(v, Ordering::AcqRel);
        if v > prev {
            bump_epoch();
            v
        } else {
            prev
        }
    }

    #[cold]
    fn sync_from_hardware_on_epoch(&self, global_epoch: u64) -> u64 {
        let raw = self.ev.signaledValue();
        self.state
            .last_global_epoch
            .store(global_epoch, Ordering::Relaxed);
        self.record_observed(raw)
    }

    #[cold]
    fn poll_and_arm(&self, e: u64) -> u64 {
        let g = load_epoch();
        let raw = self.ev.signaledValue();
        self.state.last_global_epoch.store(g, Ordering::Relaxed);
        let cur = self.record_observed(raw);
        let cur_e = self.state.emitted.load(Ordering::Acquire).max(e);
        if cur >= cur_e {
            return cur;
        }
        if let Some(next) = cur.checked_add(1) {
            if self
                .state
                .armed
                .compare_exchange(0, next, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                register_completion_listener(&self.ev, Arc::clone(&self.state), next, self.on_observe);
            }
        }
        self.state.completed.load(Ordering::Acquire).max(cur)
    }

    /// Latest known signaled value (fast-path atomic read when idle or armed).
    #[inline]
    pub fn completed(&self) -> u64 {
        let c = self.state.completed.load(Ordering::Acquire);
        let e = self.state.emitted.load(Ordering::Acquire);
        if c >= e {
            return c;
        }
        if self.state.armed.load(Ordering::Acquire) != 0 {
            let g = load_epoch();
            if self.state.last_global_epoch.load(Ordering::Relaxed) == g {
                return c;
            }
            return self.sync_from_hardware_on_epoch(g);
        }
        self.poll_and_arm(e)
    }

    /// Block until the event reaches `v` (or `timeout_ms`; `u64::MAX` = forever).
    pub fn wait_cpu(&self, v: u64, timeout_ms: u64) -> bool {
        if self.completed() >= v {
            return true;
        }
        let reached = if timeout_ms == u64::MAX {
            loop {
                if self.ev.waitUntilSignaledValue_timeoutMS(v, 1000) {
                    break true;
                }
            }
        } else {
            self.ev.waitUntilSignaledValue_timeoutMS(v, timeout_ms)
        };
        if reached {
            let actual = self.ev.signaledValue().max(v);
            self.record_observed(actual);
        }
        reached
    }

    /// Invoke `f` once the event reaches `v` (immediately if already reached).
    pub fn on_completion(&self, v: u64, f: Box<dyn FnOnce() + Send>) {
        self.on_completion_with_listener(shared_listener(), v, f);
    }

    /// Like [`Self::on_completion`], dispatching through an explicit listener queue.
    pub fn on_completion_with_listener(
        &self,
        listener: &MTLSharedEventListener,
        v: u64,
        f: Box<dyn FnOnce() + Send>,
    ) {
        if self.completed() >= v {
            f();
            return;
        }
        let state = Arc::clone(&self.state);
        let on_observe = self.on_observe;
        let cell = std::sync::Mutex::new(Some(f));
        let block = block2::RcBlock::new(
            move |_e: NonNull<ProtocolObject<dyn MTLSharedEvent>>, signaled_val: u64| {
                let actual = signaled_val.max(v);
                if let Some(cb) = on_observe {
                    cb();
                }
                let prev = state.completed.fetch_max(actual, Ordering::AcqRel);
                if actual > prev {
                    bump_epoch();
                }
                if let Some(f) = cell.lock().unwrap().take() {
                    f();
                }
            },
        );
        unsafe {
            self.ev
                .notifyListener_atValue_block(listener, v, &*block as *const _ as *mut _);
        }
    }

    #[inline]
    pub fn completion_state(&self) -> Arc<CompletionState> {
        Arc::clone(&self.state)
    }

    #[inline]
    pub fn armed_value(&self) -> u64 {
        self.state.armed.load(Ordering::Acquire)
    }

    #[inline]
    pub fn cached_completed(&self) -> u64 {
        self.state.completed.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_event_listener_runs_at_user_interactive_qos() {
        let Some(ev) = SharedEvent::new(0) else {
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        ev.on_completion(
            1,
            Box::new(move || {
                #[cfg(target_vendor = "apple")]
                let qos = unsafe {
                    extern "C" {
                        fn qos_class_self() -> libc::qos_class_t;
                    }
                    qos_class_self() as u32
                };
                #[cfg(not(target_vendor = "apple"))]
                let qos = 0u32;
                let _ = tx.send(qos);
            }),
        );
        ev.signal_cpu(1);
        let observed = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("MTLSharedEventListener completion callback timed out");
        #[cfg(target_vendor = "apple")]
        assert_eq!(
            observed,
            libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE as u32
        );
    }

    #[test]
    fn signal_gpu_advances_completed_on_poll_without_wait() {
        let Some(dev) = crate::device::device() else {
            return;
        };
        let queue = dev.dev.newMTL4CommandQueue().expect("queue");
        let ev = SharedEvent::new_on(&dev.dev, 0, None).expect("event");
        ev.signal_gpu(&queue, 1);
        assert_eq!(ev.emitted_value(), 1);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while ev.completed() < 1 {
            assert!(
                std::time::Instant::now() < deadline,
                "signal_gpu must update emitted so completed() polls advance"
            );
            std::thread::yield_now();
        }
    }
}
