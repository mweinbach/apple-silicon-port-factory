//! ID3D12Fence on `MTLSharedEvent`.
//!
//! * GPU signal/wait: `MTL4CommandQueue signalEvent/waitForEvent`.
//! * CPU signal: `setSignaledValue`.
//! * `SetEventOnCompletion`: one process-wide `MTLSharedEventListener`; the
//!   callback runs on a libdispatch thread (no TEB), so callers must pass a
//!   TEB-free action (win32-rt's `Event::set` qualifies).

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::AnyThread;
use objc2_metal::*;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

pub type MtlEvent = ProtocolObject<dyn MTLSharedEvent>;

/// Process-wide monotonic counter bumped whenever any `Fence` observes a new
/// completion (via CPU signal, `wait_cpu`, `on_completion`, or the shared-event
/// listener). Used to guarantee zero cross-fence lag: if thread A waits on
/// fence B (or `Queue::wait_idle`) and immediately checks `fence_A.completed()`,
/// the changed epoch triggers a single hardware `signaledValue()` refresh even
/// while fence A's own listener callback is still queued on libdispatch.
#[repr(align(128))]
struct AlignedEpoch(AtomicU64);

static ANY_FENCE_COMPLETED_EPOCH: AlignedEpoch = AlignedEpoch(AtomicU64::new(1));

#[inline]
fn bump_any_fence_completed_epoch() {
    ANY_FENCE_COMPLETED_EPOCH.0.fetch_add(1, Ordering::Release);
}

#[inline]
fn load_any_fence_completed_epoch() -> u64 {
    ANY_FENCE_COMPLETED_EPOCH.0.load(Ordering::Acquire)
}

/// Shared completion-tracking state kept behind `Arc` so in-flight
/// `MTLSharedEventListener` blocks never dangle if `Fence` is dropped early.
/// Packed in a single 32-byte half-cache-line so `completed_raw()` touches one line.
#[repr(C)]
struct FenceCompletionState {
    /// Monotonic lower bound on `ev.signaledValue()`.
    completed: AtomicU64,
    /// Highest fence value actually emitted to Metal (`signalEvent_value` or
    /// `setSignaledValue`), excluding still-deferred coalesced signals.
    emitted: AtomicU64,
    /// Non-zero (`== armed target value`) while a `USER_INTERACTIVE`
    /// `MTLSharedEventListener` callback is in flight for this fence.
    armed: AtomicU64,
    /// Snapshot of `ANY_FENCE_COMPLETED_EPOCH` from the last hardware read.
    last_global_epoch: AtomicU64,
}

pub struct Fence {
    pub ev: Retained<MtlEvent>,
    /// Queue (address) that last enqueued a GPU signal of this fence, and the
    /// highest value it enqueued; 0 after a CPU signal.
    pub(crate) sig_queue: AtomicUsize,
    pub(crate) sig_value: AtomicU64,
    /// Non-zero when `AW2_FENCE_SIGNAL_COALESCE=1` holds an unflushed GPU signal
    /// for this fence on `q0` (`Queue` address).
    pub(crate) pending_sig_queue: AtomicUsize,
    pub(crate) pending_sig_value: AtomicU64,
    pub(crate) pending_sig_ns: AtomicU64,
    pub(crate) poll_count: AtomicU32,
    /// Highest fence value waited on by a non-elided `Queue::wait_with`,
    /// `Fence::wait_cpu`, or `Fence::on_completion`.
    /// When `emitted_sig_value() < wait_target`, `Queue::signal` flushes eagerly
    /// instead of deferring so GPU and CPU waits registered before their
    /// producer signals always make forward progress (including with `AW2_D3D_CS=0`).
    pub(crate) wait_target: AtomicU64,
    /// Listener-backed atomic completion cache eliminating per-poll ObjC
    /// `-[IOSurfaceSharedEvent signaledValue]` traffic.
    state: Arc<FenceCompletionState>,
}
unsafe impl Send for Fence {}
unsafe impl Sync for Fence {}

struct Listener(Retained<MTLSharedEventListener>);
unsafe impl Send for Listener {}
unsafe impl Sync for Listener {}

impl Listener {
    fn new(name: &str) -> Self {
        let attr = dispatch2::DispatchQueueAttr::with_qos_class(
            dispatch2::DispatchQueueAttr::SERIAL,
            dispatch2::DispatchQoS::UserInteractive,
            0,
        );
        let q = dispatch2::DispatchQueue::new(name, Some(&attr));
        let l = unsafe {
            MTLSharedEventListener::initWithDispatchQueue(MTLSharedEventListener::alloc(), &q)
        };
        Listener(l)
    }
}

fn listener() -> &'static MTLSharedEventListener {
    static L: OnceLock<Listener> = OnceLock::new();
    &L.get_or_init(|| Listener::new("port.mtl.shared_event_listener")).0
}

fn register_completion_listener(ev: &MtlEvent, state: Arc<FenceCompletionState>, target: u64) {
    let block = block2::RcBlock::new(
        move |_e_ptr: NonNull<ProtocolObject<dyn MTLSharedEvent>>, signaled_val: u64| {
            let actual = signaled_val.max(target);
            super::query::drain_ready_cpu_ts_resolves();
            let prev = state.completed.fetch_max(actual, Ordering::AcqRel);
            if actual > prev {
                bump_any_fence_completed_epoch();
            }
            // Clear our armed slot without re-entering `notifyListener:atValue:block:`
            // on `listener()`'s serial queue (Metal's shared-event listener dispatch is
            // non-reentrant and deadlocks if a callback registers another notification
            // on the same listener). If `actual < emitted`, the next caller of
            // `completed_raw()` sees `armed == 0` and re-arms from its own thread.
            let _ = state.armed.compare_exchange(target, 0, Ordering::Release, Ordering::Relaxed);
        },
    );
    unsafe {
        ev.notifyListener_atValue_block(listener(), target, &*block as *const _ as *mut _);
    }
}

impl Fence {
    pub fn new(initial: u64) -> Option<Fence> {
        let d = super::device()?;
        let ev = d.dev.newSharedEvent()?;
        ev.setSignaledValue(initial);
        Some(Fence {
            ev,
            sig_queue: Default::default(),
            sig_value: Default::default(),
            pending_sig_queue: Default::default(),
            pending_sig_value: Default::default(),
            pending_sig_ns: Default::default(),
            poll_count: Default::default(),
            wait_target: Default::default(),
            state: Arc::new(FenceCompletionState {
                completed: AtomicU64::new(initial),
                emitted: AtomicU64::new(initial),
                armed: AtomicU64::new(0),
                last_global_epoch: AtomicU64::new(load_any_fence_completed_epoch()),
            }),
        })
    }

    #[inline]
    pub(crate) fn ev_key(&self) -> usize {
        Retained::as_ptr(&self.ev) as usize
    }

    #[inline]
    pub(crate) fn emitted_sig_value(&self) -> u64 {
        self.state.emitted.load(Ordering::Acquire)
    }

    #[inline]
    pub(crate) fn note_gpu_signal_emitted(&self, v: u64) {
        self.state.emitted.fetch_max(v, Ordering::SeqCst);
    }

    #[inline]
    pub(crate) fn note_cpu_signal_applied(&self, v: u64) {
        self.state.emitted.fetch_max(v, Ordering::SeqCst);
        let prev = self.state.completed.fetch_max(v, Ordering::AcqRel);
        if v > prev {
            bump_any_fence_completed_epoch();
        }
    }

    #[inline]
    fn record_observed(&self, v: u64) -> u64 {
        if v > self.state.completed.load(Ordering::Acquire) {
            super::query::drain_ready_cpu_ts_resolves();
        }
        let prev = self.state.completed.fetch_max(v, Ordering::AcqRel);
        if v > prev {
            bump_any_fence_completed_epoch();
            v
        } else {
            prev
        }
    }

    #[cold]
    fn sync_from_hardware_on_epoch(&self, global_epoch: u64) -> u64 {
        let raw = self.ev.signaledValue();
        self.state.last_global_epoch.store(global_epoch, Ordering::Relaxed);
        self.record_observed(raw)
    }

    #[cold]
    fn poll_and_arm(&self, e: u64) -> u64 {
        let g = load_any_fence_completed_epoch();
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
                register_completion_listener(&self.ev, Arc::clone(&self.state), next);
            }
        }
        self.state.completed.load(Ordering::Acquire).max(cur)
    }

    #[inline]
    pub(crate) fn completed_raw(&self) -> u64 {
        let c = self.state.completed.load(Ordering::Acquire);
        let e = self.state.emitted.load(Ordering::Acquire);
        if c >= e {
            return c;
        }
        if self.state.armed.load(Ordering::Acquire) != 0 {
            let g = load_any_fence_completed_epoch();
            if self.state.last_global_epoch.load(Ordering::Relaxed) == g {
                return c;
            }
            return self.sync_from_hardware_on_epoch(g);
        }
        self.poll_and_arm(e)
    }

    #[inline]
    fn flush_pending_for(&self, target_v: u64) {
        let q_addr = self.pending_sig_queue.load(Ordering::SeqCst);
        if q_addr != 0 && self.completed_raw() < target_v {
            super::queue::Queue::flush_fence_signals_by_addr(q_addr);
        }
        // If this fence is still incomplete, flush any buffered CBs / deferred
        // signals across live queues so transitive cross-queue dependencies
        // always make progress even when the CS thread is disabled (`AW2_D3D_CS=0`).
        if self.completed_raw() < target_v && super::queue::has_pending_work() {
            super::queue::Queue::flush_all_pending_work();
        }
    }

    pub fn completed(&self) -> u64 {
        let raw = self.completed_raw();
        let q_addr = self.pending_sig_queue.load(Ordering::Acquire);
        if q_addr == 0 {
            return raw;
        }
        let pv = self.pending_sig_value.load(Ordering::Acquire);
        if pv <= raw {
            return raw;
        }
        // The queue publishes a fresh poll count with each deferred batch. A later
        // command buffer flushes that batch, so polling needs no queue registry lock.
        let polls = self.poll_count.fetch_add(1, Ordering::AcqRel).saturating_add(1);
        if polls >= 8 {
            super::queue::Queue::flush_fence_signals_by_addr(q_addr);
            return self.completed_raw();
        }
        if polls == 1 || (polls & 3) == 0 {
            let now_ns = super::queue::now_uptime_ns();
            let enq_ns = self.pending_sig_ns.load(Ordering::Acquire);
            if now_ns.saturating_sub(enq_ns) >= 500_000 {
                super::queue::Queue::flush_fence_signals_by_addr(q_addr);
                return self.completed_raw();
            }
        }
        raw
    }

    /// Terminal D3D device removal. Only use on the device's guest fences.
    /// Wake already registered GPU waits, blocking CPU waits and listeners.
    /// Unlike a normal CPU signal this must never take a queue lock or drain
    /// a commit worker. The worker itself may be waiting for fault delivery.
    /// Metal shared event values are monotonic, so earlier, smaller signals
    /// still in flight cannot undo the terminal value.
    pub fn signal_device_removed(&self) {
        self.note_cpu_signal_applied(u64::MAX);
        self.ev.setSignaledValue(u64::MAX);
    }

    /// `ID3D12Fence::Signal` (CPU side).
    pub fn signal_cpu(&self, v: u64) {
        let q_addr = self.pending_sig_queue.load(Ordering::Acquire);
        if q_addr != 0
            && super::queue::Queue::resolve_for_cpu_signal(
                q_addr,
                self.ev_key(),
                self as *const Fence as usize,
                v,
            )
        {
            self.sig_queue.store(0, Ordering::Release);
            return;
        }
        let sig_q = self.sig_queue.swap(0, Ordering::AcqRel);
        if sig_q != 0 {
            super::queue::Queue::drain_commit_worker_by_addr(sig_q);
        }
        self.pending_sig_queue.store(0, Ordering::Release);
        self.pending_sig_value.store(0, Ordering::Release);
        self.poll_count.store(0, Ordering::Release);
        self.ev.setSignaledValue(v);
        self.note_cpu_signal_applied(v);
    }

    /// Block until the fence reaches `v` (or `timeout_ms`; `u64::MAX` =
    /// forever). Returns true when reached.
    pub fn wait_cpu(&self, v: u64, timeout_ms: u64) -> bool {
        if self.completed_raw() >= v {
            return true;
        }
        // Publish CPU wait target before reading `pending_sig_queue` (Dekker
        // `SeqCst` handshake with `Queue::signal`) so a signal issued on
        // another thread concurrently or later flushes eagerly even with
        // `AW2_D3D_CS=0`.
        self.wait_target.fetch_max(v, Ordering::SeqCst);
        self.flush_pending_for(v);
        if self.completed_raw() >= v {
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

    /// Run `f` once the fence reaches `v` (immediately if it already has).
    /// `f` runs on an arbitrary host thread.
    pub fn on_completion(&self, v: u64, f: Box<dyn FnOnce() + Send>) {
        if self.completed_raw() >= v {
            f();
            return;
        }
        // Publish CPU callback wait target before reading `pending_sig_queue`
        // (Dekker `SeqCst` handshake with `Queue::signal`) so registering
        // `SetEventOnCompletion(f, v, event)` before `Queue::signal(f, v)`
        // flushes eagerly even with `AW2_D3D_CS=0`.
        self.wait_target.fetch_max(v, Ordering::SeqCst);
        self.flush_pending_for(v);
        self.on_completion_no_flush(v, f);
    }

    /// Internal variant for `Queue`'s own `timeline` fence called while holding
    /// `Queue::submit` (cannot re-enter queue flush locks).
    pub(crate) fn on_completion_no_flush(&self, v: u64, f: Box<dyn FnOnce() + Send>) {
        self.notify(listener(), v, f);
    }

    /// The GPU waits for acknowledgement from this callback. Ordinary fence
    /// listeners may themselves wait on later GPU work, so never enqueue this
    /// on their serial dispatch queue.
    pub(super) fn on_queue_barrier(&self, v: u64, f: Box<dyn FnOnce() + Send>) {
        static BARRIERS: OnceLock<Listener> = OnceLock::new();
        let l = BARRIERS.get_or_init(|| Listener::new("port.mtl.queue_barriers"));
        self.notify(&l.0, v, f);
    }

    fn notify(&self, l: &MTLSharedEventListener, v: u64, f: Box<dyn FnOnce() + Send>) {
        if self.completed_raw() >= v {
            f();
            return;
        }
        let state = Arc::clone(&self.state);
        let cell = std::sync::Mutex::new(Some(f));
        let block = block2::RcBlock::new(move |_e: NonNull<ProtocolObject<dyn MTLSharedEvent>>, signaled_val: u64| {
            let actual = signaled_val.max(v);
            super::query::drain_ready_cpu_ts_resolves();
            let prev = state.completed.fetch_max(actual, Ordering::AcqRel);
            if actual > prev {
                bump_any_fence_completed_epoch();
            }
            if let Some(f) = cell.lock().unwrap().take() {
                f();
            }
        });
        unsafe { self.ev.notifyListener_atValue_block(l, v, &*block as *const _ as *mut _) };
    }
}

impl Drop for Fence {
    fn drop(&mut self) {
        let q_addr = self.pending_sig_queue.load(Ordering::Acquire);
        if q_addr != 0 {
            super::queue::Queue::detach_dropped_fence(
                q_addr,
                self.ev_key(),
                self as *const Fence as usize,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_event_listener_runs_at_user_interactive_qos() {
        let Some(fence) = Fence::new(0) else {
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        fence.on_completion(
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
        fence.signal_cpu(1);
        let observed = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("MTLSharedEventListener completion callback timed out");
        #[cfg(target_vendor = "apple")]
        assert_eq!(
            observed,
            libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE as u32,
            "MTLSharedEventListener dispatch queue must run at QOS_CLASS_USER_INTERACTIVE"
        );
    }

    #[test]
    fn listener_completion_cache_tracks_gpu_cpu_cross_fence_and_drop_safely() {
        let Some(q) = super::super::queue::Queue::new(
            super::super::queue::ListType::Direct,
            "fence_cache_test_q",
        ) else {
            return;
        };
        let Some(f_a) = Fence::new(0) else { return };
        let Some(f_b) = Fence::new(0) else { return };

        // Idle fast path: c == e == 0, never arms a listener.
        assert_eq!(f_a.completed(), 0);
        assert_eq!(f_a.state.armed.load(Ordering::Acquire), 0);

        // CPU signal updates completed immediately and monotonically.
        f_a.signal_cpu(5);
        assert_eq!(f_a.completed(), 5);
        assert_eq!(f_a.state.completed.load(Ordering::Acquire), 5);

        // Emit GPU signals on both fences and verify listener + cross-fence sync.
        q.signal(&f_a, 6);
        q.signal(&f_b, 1);
        super::super::queue::Queue::flush_all_pending_work();
        // First poll observes <= 6 and arms listener if still in flight.
        let v0 = f_a.completed();
        assert!(v0 == 5 || v0 == 6);

        // Waiting on `f_b` bumps `ANY_FENCE_COMPLETED_EPOCH`, guaranteeing zero lag
        // on `f_a.completed()` immediately afterward.
        assert!(f_b.wait_cpu(1, 5000));
        assert_eq!(f_a.completed(), 6, "cross-fence completion must immediately expose f_a == 6");

        // Second GPU signal without waiting on another fence: listener alone must advance `completed()`.
        q.signal(&f_a, 7);
        super::super::queue::Queue::flush_all_pending_work();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while f_a.completed() < 7 {
            assert!(
                std::time::Instant::now() < deadline,
                "listener-backed Fence::completed() failed to reach 7"
            );
            std::thread::yield_now();
        }
        assert_eq!(f_a.completed(), 7);

        // Multi-signal in-flight test: `emitted = 3` while `completed = 0`, arm at 1, then
        // signal 1 -> 2 -> 3 sequentially. The listener callback for 1 sees `actual (1) < emitted (3)`
        // and MUST NOT re-enter `notifyListener:atValue:block:` (which deadlocks Metal's serial
        // `MTLSharedEventListener`); other fences' `on_completion` callbacks must keep firing!
        let f_multi = Fence::new(0).unwrap();
        let f_other = Fence::new(0).unwrap();
        f_multi.note_gpu_signal_emitted(3);
        assert_eq!(f_multi.completed_raw(), 0);
        assert_eq!(f_multi.state.armed.load(Ordering::Acquire), 1);

        let (tx, rx) = std::sync::mpsc::channel();
        f_other.on_completion(1, Box::new(move || { let _ = tx.send(()); }));

        // Step 1 -> triggers callback with `actual (1) < emitted (3)`.
        f_multi.ev.setSignaledValue(1);
        let deadline_m1 = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while f_multi.completed_raw() < 1 {
            assert!(std::time::Instant::now() < deadline_m1, "multi-signal fence stuck at 0");
            std::thread::yield_now();
        }
        // `f_other` listener must fire promptly (proving global `listener()` did not deadlock).
        f_other.signal_cpu(1);
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("global MTLSharedEventListener deadlocked after multi-signal callback");

        // Steps 2 & 3 advance cleanly via caller-thread re-arming.
        f_multi.ev.setSignaledValue(2);
        let deadline_m2 = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while f_multi.completed_raw() < 2 {
            assert!(std::time::Instant::now() < deadline_m2, "multi-signal fence stuck at 1");
            std::thread::yield_now();
        }
        f_multi.ev.setSignaledValue(3);
        let deadline_m3 = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while f_multi.completed_raw() < 3 {
            assert!(std::time::Instant::now() < deadline_m3, "multi-signal fence stuck at 2");
            std::thread::yield_now();
        }
        assert_eq!(f_multi.completed(), 3);

        // Dropping a fence while a listener is armed for an unsignaled value must be race-free.
        let f_drop = Fence::new(0).unwrap();
        f_drop.note_gpu_signal_emitted(1);
        assert_eq!(f_drop.completed_raw(), 0);
        assert_ne!(f_drop.state.armed.load(Ordering::Acquire), 0);
        let state_ref = Arc::clone(&f_drop.state);
        let ev_keep = f_drop.ev.clone();
        drop(f_drop);
        ev_keep.setSignaledValue(1);
        let deadline2 = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while state_ref.armed.load(Ordering::Acquire) != 0 {
            assert!(
                std::time::Instant::now() < deadline2,
                "in-flight listener on dropped fence must clear armed cleanly"
            );
            std::thread::yield_now();
        }
        assert_eq!(state_ref.completed.load(Ordering::Acquire), 1);
    }
}
