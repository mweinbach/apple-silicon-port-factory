//! `ID3D12Fence` layered over [`metal_core::sync::SharedEvent`].
//!
//! Adds D3D12-specific deferred signal coalescing, queue-flush handshakes, and
//! timestamp-resolve draining on top of the shared `MTLSharedEvent` primitive.

pub use metal_core::sync::MtlEvent;
use metal_core::sync::{new_listener, SharedEvent};
use objc2::rc::Retained;
use objc2_metal::*;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;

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
    pub(crate) wait_target: AtomicU64,
    inner: SharedEvent,
}
unsafe impl Send for Fence {}
unsafe impl Sync for Fence {}

struct BarrierListener(Retained<MTLSharedEventListener>);
unsafe impl Send for BarrierListener {}
unsafe impl Sync for BarrierListener {}

impl Fence {
    pub fn new(initial: u64) -> Option<Fence> {
        let d = super::device()?;
        let inner =
            SharedEvent::new_on(&d.dev, initial, Some(super::query::drain_ready_cpu_ts_resolves))?;
        let ev = inner.ev.clone();
        Some(Fence {
            ev,
            sig_queue: Default::default(),
            sig_value: Default::default(),
            pending_sig_queue: Default::default(),
            pending_sig_value: Default::default(),
            pending_sig_ns: Default::default(),
            poll_count: Default::default(),
            wait_target: Default::default(),
            inner,
        })
    }

    #[inline]
    pub(crate) fn ev_key(&self) -> usize {
        self.inner.ev_key()
    }

    #[inline]
    pub(crate) fn emitted_sig_value(&self) -> u64 {
        self.inner.emitted_value()
    }

    #[inline]
    pub(crate) fn note_gpu_signal_emitted(&self, v: u64) {
        self.inner.note_gpu_signal_emitted(v);
    }

    #[inline]
    pub(crate) fn note_cpu_signal_applied(&self, v: u64) {
        self.inner.note_cpu_signal_applied(v);
    }

    #[inline]
    pub(crate) fn completed_raw(&self) -> u64 {
        self.inner.completed()
    }

    #[inline]
    fn flush_pending_for(&self, target_v: u64) {
        let q_addr = self.pending_sig_queue.load(Ordering::SeqCst);
        if q_addr != 0 && self.completed_raw() < target_v {
            super::queue::Queue::flush_fence_signals_by_addr(q_addr);
        }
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

    /// Terminal D3D device removal. Never takes a queue lock or drains a commit worker.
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
        self.inner.signal_cpu(v);
    }

    /// Block until the fence reaches `v` (or `timeout_ms`; `u64::MAX` = forever).
    pub fn wait_cpu(&self, v: u64, timeout_ms: u64) -> bool {
        if self.completed_raw() >= v {
            return true;
        }
        self.wait_target.fetch_max(v, Ordering::SeqCst);
        self.flush_pending_for(v);
        self.inner.wait_cpu(v, timeout_ms)
    }

    /// Run `f` once the fence reaches `v` (immediately if already reached).
    pub fn on_completion(&self, v: u64, f: Box<dyn FnOnce() + Send>) {
        if self.completed_raw() >= v {
            f();
            return;
        }
        self.wait_target.fetch_max(v, Ordering::SeqCst);
        self.flush_pending_for(v);
        self.on_completion_no_flush(v, f);
    }

    pub(crate) fn on_completion_no_flush(&self, v: u64, f: Box<dyn FnOnce() + Send>) {
        self.inner.on_completion(v, f);
    }

    /// Dedicated listener queue for GPU-awaited queue barriers so they cannot
    /// block behind ordinary guest completion listeners.
    pub(super) fn on_queue_barrier(&self, v: u64, f: Box<dyn FnOnce() + Send>) {
        static BARRIERS: OnceLock<BarrierListener> = OnceLock::new();
        let l = BARRIERS.get_or_init(|| BarrierListener(new_listener("port.mtl.queue_barriers")));
        self.inner.on_completion_with_listener(&l.0, v, f);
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
    fn listener_completion_cache_tracks_gpu_cpu_cross_fence_and_drop_safely() {
        let Some(q) = super::super::queue::Queue::new(
            super::super::queue::ListType::Direct,
            "fence_cache_test_q",
        ) else {
            return;
        };
        let Some(f_a) = Fence::new(0) else { return };
        let Some(f_b) = Fence::new(0) else { return };

        assert_eq!(f_a.completed(), 0);
        assert_eq!(f_a.inner.armed_value(), 0);

        f_a.signal_cpu(5);
        assert_eq!(f_a.completed(), 5);
        assert_eq!(f_a.inner.cached_completed(), 5);

        q.signal(&f_a, 6);
        q.signal(&f_b, 1);
        super::super::queue::Queue::flush_all_pending_work();
        let v0 = f_a.completed();
        assert!(v0 == 5 || v0 == 6);

        assert!(f_b.wait_cpu(1, 5000));
        assert_eq!(f_a.completed(), 6, "cross-fence completion must immediately expose f_a == 6");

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

        let f_multi = Fence::new(0).unwrap();
        let f_other = Fence::new(0).unwrap();
        f_multi.note_gpu_signal_emitted(3);
        assert_eq!(f_multi.completed_raw(), 0);
        assert_eq!(f_multi.inner.armed_value(), 1);

        let (tx, rx) = std::sync::mpsc::channel();
        f_other.on_completion(1, Box::new(move || { let _ = tx.send(()); }));

        f_multi.ev.setSignaledValue(1);
        let deadline_m1 = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while f_multi.completed_raw() < 1 {
            assert!(std::time::Instant::now() < deadline_m1);
            std::thread::yield_now();
        }
        f_other.signal_cpu(1);
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("global MTLSharedEventListener deadlocked after multi-signal callback");

        f_multi.ev.setSignaledValue(2);
        let deadline_m2 = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while f_multi.completed_raw() < 2 {
            assert!(std::time::Instant::now() < deadline_m2);
            std::thread::yield_now();
        }
        f_multi.ev.setSignaledValue(3);
        let deadline_m3 = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while f_multi.completed_raw() < 3 {
            assert!(std::time::Instant::now() < deadline_m3);
            std::thread::yield_now();
        }
        assert_eq!(f_multi.completed(), 3);

        let f_drop = Fence::new(0).unwrap();
        f_drop.note_gpu_signal_emitted(1);
        assert_eq!(f_drop.completed_raw(), 0);
        assert_ne!(f_drop.inner.armed_value(), 0);
        let state_ref = f_drop.inner.completion_state();
        let ev_keep = f_drop.ev.clone();
        drop(f_drop);
        ev_keep.setSignaledValue(1);
        let deadline2 = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while state_ref.armed() != 0 {
            assert!(std::time::Instant::now() < deadline2);
            std::thread::yield_now();
        }
        assert_eq!(state_ref.completed(), 1);
    }
}
