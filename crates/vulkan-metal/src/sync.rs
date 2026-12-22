//! Vulkan fences, binary/timeline semaphores, and events backed by `metal-core`'s
//! `MTLSharedEvent`-based [`metal_core::sync::SharedEvent`].

use metal_core::sync::SharedEvent as MtlFence;
use objc2::runtime::ProtocolObject;
use objc2_metal::MTL4CommandQueue;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

struct FenceState {
    target: u64,
    submitted: bool,
}

pub struct VkFenceObj {
    mtl: MtlFence,
    state: Mutex<FenceState>,
}

unsafe impl Send for VkFenceObj {}
unsafe impl Sync for VkFenceObj {}

impl VkFenceObj {
    pub fn new(signaled: bool) -> Option<Self> {
        Some(Self {
            mtl: MtlFence::new(0)?,
            state: Mutex::new(FenceState {
                target: 0,
                submitted: signaled,
            }),
        })
    }

    pub fn is_signaled(&self) -> bool {
        let st = self.state.lock().unwrap();
        st.submitted && self.mtl.completed() >= st.target
    }

    pub fn reset(&self) {
        let mut st = self.state.lock().unwrap();
        st.submitted = false;
    }

    pub fn signal_cpu(&self) {
        let mut st = self.state.lock().unwrap();
        st.target = st.target.wrapping_add(1);
        st.submitted = true;
        self.mtl.signal_cpu(st.target);
    }

    /// Arm this fence as pending and signal it once `ev` reaches `target` (or
    /// immediately if already reached), without blocking the calling thread.
    pub fn signal_after(self: &Arc<Self>, ev: &Arc<MtlFence>, target: u64) {
        let mut st = self.state.lock().unwrap();
        st.target = st.target.wrapping_add(1);
        st.submitted = true;
        let v = st.target;
        drop(st);
        if ev.completed() >= target {
            self.mtl.signal_cpu(v);
            return;
        }
        let weak = Arc::downgrade(self);
        ev.on_completion(
            target,
            Box::new(move || {
                if let Some(f) = weak.upgrade() {
                    let st = f.state.lock().unwrap();
                    if st.submitted && st.target == v {
                        f.mtl.signal_cpu(v);
                    }
                }
            }),
        );
    }

    pub fn enqueue_signal(&self, queue: &ProtocolObject<dyn MTL4CommandQueue>) {
        let mut st = self.state.lock().unwrap();
        st.target = st.target.wrapping_add(1);
        st.submitted = true;
        let v = st.target;
        drop(st);
        self.mtl.signal_gpu(queue, v);
    }

    fn wait_target(&self) -> Option<u64> {
        let st = self.state.lock().unwrap();
        st.submitted.then_some(st.target)
    }

    pub fn wait_many(fences: &[Arc<Self>], wait_all: bool, timeout_ns: u64) -> bool {
        if fences.is_empty() {
            return true;
        }
        if wait_all {
            let deadline = deadline_from_ns(timeout_ns);
            for f in fences {
                if !wait_single_fence(f, deadline) {
                    return false;
                }
            }
            return true;
        }
        // Wait for ANY fence to signal (register callbacks for instant wakeup).
        if fences.iter().any(|f| f.is_signaled()) {
            return true;
        }
        if timeout_ns == 0 {
            return false;
        }
        let deadline = deadline_from_ns(timeout_ns);
        let pair = Arc::new((Mutex::new(false), Condvar::new()));
        let mut armed_all = true;
        for f in fences {
            if let Some(target) = f.wait_target() {
                if f.mtl.completed() >= target {
                    return true;
                }
                let p = Arc::clone(&pair);
                f.mtl.on_completion(
                    target,
                    Box::new(move || {
                        let mut done = p.0.lock().unwrap();
                        *done = true;
                        p.1.notify_all();
                    }),
                );
            } else {
                armed_all = false;
            }
        }
        loop {
            if fences.iter().any(|f| f.is_signaled()) {
                return true;
            }
            let Some(rem) = remaining_duration(deadline) else {
                return false;
            };
            let slice = if armed_all {
                rem
            } else {
                rem.min(Duration::from_millis(2))
            };
            let guard = pair.0.lock().unwrap();
            if *guard {
                continue;
            }
            let _ = pair.1.wait_timeout(guard, slice).unwrap();
        }
    }
}

fn wait_single_fence(f: &VkFenceObj, deadline: Option<Instant>) -> bool {
    loop {
        if let Some(target) = f.wait_target() {
            if f.mtl.completed() >= target {
                return true;
            }
            let ms = match deadline {
                None => u64::MAX,
                Some(dl) => {
                    let now = Instant::now();
                    if now >= dl {
                        return false;
                    }
                    let ns = (dl - now).as_nanos();
                    ((ns + 999_999) / 1_000_000).max(1) as u64
                }
            };
            return f.mtl.wait_cpu(target, ms);
        }
        // Unsubmitted fence — wait briefly in case another thread submits concurrently.
        let Some(rem) = remaining_duration(deadline) else {
            return false;
        };
        if rem.is_zero() {
            return false;
        }
        std::thread::sleep(rem.min(Duration::from_millis(1)));
    }
}

pub enum SemaphoreKind {
    Binary {
        next_signal: AtomicU64,
        /// Optional GPU-side timeline dependency armed by `vkAcquireNextImageKHR`
        /// so acquires wait on the GPU without stalling the caller thread.
        external_wait: Mutex<Option<(Arc<MtlFence>, u64)>>,
    },
    Timeline,
}

pub struct VkSemaphoreObj {
    mtl: MtlFence,
    kind: SemaphoreKind,
}

unsafe impl Send for VkSemaphoreObj {}
unsafe impl Sync for VkSemaphoreObj {}

impl VkSemaphoreObj {
    pub fn new_binary() -> Option<Self> {
        Some(Self {
            mtl: MtlFence::new(0)?,
            kind: SemaphoreKind::Binary {
                next_signal: AtomicU64::new(0),
                external_wait: Mutex::new(None),
            },
        })
    }

    pub fn new_timeline(initial: u64) -> Option<Self> {
        Some(Self {
            mtl: MtlFence::new(initial)?,
            kind: SemaphoreKind::Timeline,
        })
    }

    pub fn is_timeline(&self) -> bool {
        matches!(self.kind, SemaphoreKind::Timeline)
    }

    pub fn counter_value(&self) -> u64 {
        self.mtl.completed()
    }

    pub fn signal_cpu(&self, value: u64) {
        match &self.kind {
            SemaphoreKind::Binary {
                next_signal,
                external_wait,
            } => {
                *external_wait.lock().unwrap() = None;
                let v = next_signal.fetch_add(1, Ordering::AcqRel) + 1;
                self.mtl.signal_cpu(v);
            }
            SemaphoreKind::Timeline => {
                self.mtl.signal_cpu(value);
            }
        }
    }

    /// Arm a binary semaphore so the next `enqueue_wait` emits a GPU wait on
    /// `ev >= target` instead of blocking the CPU on acquire.
    pub fn set_external_wait(&self, ev: Arc<MtlFence>, target: u64) {
        if let SemaphoreKind::Binary { external_wait, .. } = &self.kind {
            if ev.completed() >= target {
                self.signal_cpu(0);
            } else {
                *external_wait.lock().unwrap() = Some((ev, target));
            }
        } else {
            self.signal_cpu(0);
        }
    }

    pub fn enqueue_signal(&self, queue: &ProtocolObject<dyn MTL4CommandQueue>, value: u64) {
        match &self.kind {
            SemaphoreKind::Binary {
                next_signal,
                external_wait,
            } => {
                *external_wait.lock().unwrap() = None;
                let v = next_signal.fetch_add(1, Ordering::AcqRel) + 1;
                self.mtl.signal_gpu(queue, v);
            }
            SemaphoreKind::Timeline => {
                self.mtl.signal_gpu(queue, value);
            }
        }
    }

    pub fn enqueue_wait(&self, queue: &ProtocolObject<dyn MTL4CommandQueue>, value: u64) {
        match &self.kind {
            SemaphoreKind::Binary {
                next_signal,
                external_wait,
            } => {
                if let Some((ev, target)) = external_wait.lock().unwrap().take() {
                    if ev.completed() < target {
                        ev.wait_gpu(queue, target);
                    }
                    return;
                }
                let v = next_signal.load(Ordering::Acquire);
                if v > 0 {
                    self.mtl.wait_gpu(queue, v);
                }
            }
            SemaphoreKind::Timeline => {
                if value > 0 {
                    self.mtl.wait_gpu(queue, value);
                }
            }
        }
    }

    pub fn wait_many(items: &[(Arc<Self>, u64)], wait_all: bool, timeout_ns: u64) -> bool {
        if items.is_empty() {
            return true;
        }
        let deadline = deadline_from_ns(timeout_ns);
        if wait_all {
            for (sem, target) in items {
                if sem.mtl.completed() >= *target {
                    continue;
                }
                let ms = match deadline {
                    None => u64::MAX,
                    Some(dl) => {
                        let now = Instant::now();
                        if now >= dl {
                            return false;
                        }
                        let ns = (dl - now).as_nanos();
                        ((ns + 999_999) / 1_000_000).max(1) as u64
                    }
                };
                if !sem.mtl.wait_cpu(*target, ms) {
                    return false;
                }
            }
            return true;
        }
        if items.iter().any(|(s, v)| s.mtl.completed() >= *v) {
            return true;
        }
        if timeout_ns == 0 {
            return false;
        }
        let pair = Arc::new((Mutex::new(false), Condvar::new()));
        for (s, v) in items {
            let p = Arc::clone(&pair);
            s.mtl.on_completion(
                *v,
                Box::new(move || {
                    let mut done = p.0.lock().unwrap();
                    *done = true;
                    p.1.notify_all();
                }),
            );
        }
        loop {
            if items.iter().any(|(s, v)| s.mtl.completed() >= *v) {
                return true;
            }
            let Some(rem) = remaining_duration(deadline) else {
                return false;
            };
            let guard = pair.0.lock().unwrap();
            if *guard {
                continue;
            }
            let _ = pair.1.wait_timeout(guard, rem).unwrap();
        }
    }
}

pub struct VkEventObj {
    set: AtomicBool,
}

impl VkEventObj {
    pub fn new() -> Self {
        Self {
            set: AtomicBool::new(false),
        }
    }
    pub fn is_set(&self) -> bool {
        self.set.load(Ordering::Acquire)
    }
    pub fn set(&self) {
        self.set.store(true, Ordering::Release);
    }
    pub fn reset(&self) {
        self.set.store(false, Ordering::Release);
    }
}

fn deadline_from_ns(timeout_ns: u64) -> Option<Instant> {
    if timeout_ns == u64::MAX {
        None
    } else {
        Instant::now().checked_add(Duration::from_nanos(timeout_ns))
    }
}

fn remaining_duration(deadline: Option<Instant>) -> Option<Duration> {
    match deadline {
        None => Some(Duration::from_secs(3600)),
        Some(dl) => {
            let now = Instant::now();
            if now >= dl {
                None
            } else {
                Some(dl - now)
            }
        }
    }
}
