//! Bounded cooperative worker pool and reusable byte-buffer pool for
//! DirectStorage asynchronous file I/O and parallel GDeflate tile decoding.

use std::collections::VecDeque;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

// ============================================================================
// Cooperative bounded worker pool
// ============================================================================

struct JobGroup {
    next: AtomicUsize,
    total: usize,
    remaining: AtomicUsize,
    panicked: AtomicBool,
    done_lock: Mutex<()>,
    done_cv: Condvar,
    func_ptr: usize,
    trampoline: unsafe fn(usize, usize),
}

impl JobGroup {
    #[inline]
    fn exec_one(&self, idx: usize) {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            (self.trampoline)(self.func_ptr, idx);
        }));
        if res.is_err() {
            self.panicked.store(true, Ordering::Release);
        }
        if self.remaining.fetch_sub(1, Ordering::AcqRel) == 1 {
            let _g = self.done_lock.lock().unwrap();
            self.done_cv.notify_all();
        }
    }
}

unsafe fn run_trampoline<F: Fn(usize) + Sync>(func_ptr: usize, idx: usize) {
    let f = &*(func_ptr as *const F);
    f(idx);
}

pub(super) struct DStoragePool {
    queue: Mutex<VecDeque<Arc<JobGroup>>>,
    cv: Condvar,
}

impl DStoragePool {
    fn new() -> &'static Self {
        static POOL: OnceLock<DStoragePool> = OnceLock::new();
        POOL.get_or_init(|| DStoragePool {
            queue: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
        })
    }

    fn ensure_workers_started(&'static self) {
        static STARTED: OnceLock<()> = OnceLock::new();
        STARTED.get_or_init(|| {
            let cpus = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4);
            let workers = cpus.saturating_sub(2).clamp(2, 6);
            for i in 0..workers {
                let _ = std::thread::Builder::new()
                    .name(format!("dstorage-worker-{i}"))
                    .spawn(move || {
                        set_worker_qos();
                        self.worker_loop();
                    });
            }
        });
    }

    fn worker_loop(&self) {
        loop {
            let group = {
                let mut q = self.queue.lock().unwrap();
                loop {
                    while let Some(front) = q.front() {
                        if front.next.load(Ordering::Relaxed) >= front.total {
                            q.pop_front();
                        } else {
                            break;
                        }
                    }
                    if let Some(g) = q.front() {
                        break Arc::clone(g);
                    }
                    q = self.cv.wait(q).unwrap();
                }
            };
            let idx = group.next.fetch_add(1, Ordering::Relaxed);
            if idx < group.total {
                group.exec_one(idx);
            }
        }
    }

    fn try_steal_other(&self, skip: &Arc<JobGroup>) -> Option<(Arc<JobGroup>, usize)> {
        let mut q = self.queue.lock().unwrap();
        while let Some(front) = q.front() {
            if front.next.load(Ordering::Relaxed) >= front.total {
                q.pop_front();
            } else {
                break;
            }
        }
        for g in q.iter() {
            if Arc::ptr_eq(g, skip) {
                continue;
            }
            let idx = g.next.fetch_add(1, Ordering::Relaxed);
            if idx < g.total {
                return Some((Arc::clone(g), idx));
            }
        }
        None
    }

    /// Execute `f(0..count)` across the shared DirectStorage worker pool and the
    /// calling thread, blocking until all `count` items complete.
    ///
    /// Safe under nested fan-out (e.g. batch requests fanning out multi-tile GDeflate)
    /// because waiting callers cooperatively drain queued work groups.
    pub(super) fn run_scoped<F: Fn(usize) + Sync>(&'static self, count: usize, f: &F) {
        if count == 0 {
            return;
        }
        if count == 1 {
            f(0);
            return;
        }
        self.ensure_workers_started();

        let group = Arc::new(JobGroup {
            next: AtomicUsize::new(0),
            total: count,
            remaining: AtomicUsize::new(count),
            panicked: AtomicBool::new(false),
            done_lock: Mutex::new(()),
            done_cv: Condvar::new(),
            func_ptr: f as *const F as usize,
            trampoline: run_trampoline::<F>,
        });

        {
            let mut q = self.queue.lock().unwrap();
            q.push_back(Arc::clone(&group));
            if count <= 2 {
                self.cv.notify_one();
            } else {
                self.cv.notify_all();
            }
        }

        // First drain our own group cooperatively.
        loop {
            let idx = group.next.fetch_add(1, Ordering::Relaxed);
            if idx >= group.total {
                break;
            }
            group.exec_one(idx);
        }

        // Wait for remaining in-flight items while helping other queued groups.
        while group.remaining.load(Ordering::Acquire) > 0 {
            if let Some((other, idx)) = self.try_steal_other(&group) {
                other.exec_one(idx);
                continue;
            }
            let guard = group.done_lock.lock().unwrap();
            if group.remaining.load(Ordering::Acquire) == 0 {
                break;
            }
            drop(group.done_cv.wait(guard).unwrap());
        }

        if group.panicked.load(Ordering::Acquire) {
            panic!("DirectStorage worker task panicked");
        }
    }
}

pub(super) fn dstorage_pool() -> &'static DStoragePool {
    DStoragePool::new()
}

/// Set lower-than-render QoS (`USER_INITIATED` vs render/CS `USER_INTERACTIVE`)
/// so background streaming/GDeflate bursts never preempt frame rendering.
pub(super) fn set_worker_qos() {
    #[cfg(target_vendor = "apple")]
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INITIATED, 0);
    }
}

// ============================================================================
// Reusable zero-rezeroing byte buffer pool
// ============================================================================

const MAX_POOLED_BUFS: usize = 64;
const MAX_POOLED_BUF_BYTES: usize = 16 * 1024 * 1024;
const MAX_POOL_TOTAL_BYTES: usize = 96 * 1024 * 1024;

struct BufPoolInner {
    bufs: Vec<Vec<u8>>,
    total_cap: usize,
}

fn buf_pool() -> &'static Mutex<BufPoolInner> {
    static POOL: OnceLock<Mutex<BufPoolInner>> = OnceLock::new();
    POOL.get_or_init(|| {
        Mutex::new(BufPoolInner {
            bufs: Vec::with_capacity(MAX_POOLED_BUFS),
            total_cap: 0,
        })
    })
}

/// Owned byte buffer backed by a recycled `Vec<u8>` whose initialized high-water
/// length is preserved across reuses to avoid repeated page faults and `__bzero`.
pub(super) struct PooledBuf {
    buf: Vec<u8>,
    len: usize,
}

impl PooledBuf {
    pub(super) fn acquire(len: usize) -> Self {
        if len == 0 {
            return Self {
                buf: Vec::new(),
                len: 0,
            };
        }
        let mut chosen: Option<Vec<u8>> = None;
        {
            let mut st = buf_pool().lock().unwrap();
            // Best-fit search: pick the smallest cached buffer with capacity >= len
            // (and <= 4x len so a 4 KiB request doesn't hold onto an 8 MiB buffer).
            let max_waste = len.saturating_mul(4).max(256 * 1024);
            let mut best_idx: Option<usize> = None;
            let mut best_cap = usize::MAX;
            for (i, v) in st.bufs.iter().enumerate() {
                let cap = v.capacity();
                if cap >= len && cap <= max_waste && cap < best_cap {
                    best_cap = cap;
                    best_idx = Some(i);
                }
            }
            if let Some(idx) = best_idx {
                let v = st.bufs.swap_remove(idx);
                st.total_cap = st.total_cap.saturating_sub(v.capacity());
                chosen = Some(v);
            }
        }
        let mut buf = match chosen {
            Some(mut v) => {
                if v.len() < len {
                    v.resize(len, 0);
                }
                v
            }
            None => vec![0u8; len],
        };
        if buf.len() < len {
            buf.resize(len, 0);
        }
        Self { buf, len }
    }

    /// Decompose into raw heap parts `(ptr, len, init_len, cap)` for handoff
    /// across FFI/custom-decompression buffers without dropping the allocation.
    pub(super) fn into_raw_parts(mut self) -> (*mut u8, usize, usize, usize) {
        let mut v = std::mem::take(&mut self.buf);
        let len = self.len;
        self.len = 0;
        let ptr = v.as_mut_ptr();
        let init_len = v.len();
        let cap = v.capacity();
        std::mem::forget(v);
        (ptr, len, init_len, cap)
    }

    /// Reconstruct a [`PooledBuf`] from parts previously returned by [`into_raw_parts`].
    pub(super) unsafe fn from_raw_parts(
        ptr: *mut u8,
        len: usize,
        init_len: usize,
        cap: usize,
    ) -> Self {
        let buf = Vec::from_raw_parts(ptr, init_len, cap);
        Self { buf, len }
    }
}

impl Deref for PooledBuf {
    type Target = [u8];

    #[inline]
    fn deref(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl DerefMut for PooledBuf {
    #[inline]
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.buf[..self.len]
    }
}

impl Drop for PooledBuf {
    fn drop(&mut self) {
        let v = std::mem::take(&mut self.buf);
        let cap = v.capacity();
        if cap == 0 || cap > MAX_POOLED_BUF_BYTES {
            return;
        }
        if let Ok(mut st) = buf_pool().lock() {
            if st.bufs.len() < MAX_POOLED_BUFS && st.total_cap + cap <= MAX_POOL_TOTAL_BYTES {
                st.total_cap += cap;
                st.bufs.push(v);
            }
        }
    }
}
