//! Bounded cooperative worker pool and reusable byte-buffer pool for
//! DirectStorage asynchronous file I/O and parallel GDeflate tile decoding.

use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::mem::MaybeUninit;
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
            loop {
                let idx = group.next.fetch_add(1, Ordering::Relaxed);
                if idx >= group.total {
                    break;
                }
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

fn take_cached(len: usize) -> Option<Vec<u8>> {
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
    let idx = best_idx?;
    let v = st.bufs.swap_remove(idx);
    st.total_cap = st.total_cap.saturating_sub(v.capacity());
    Some(v)
}

fn recycle_buf(mut v: Vec<u8>) {
    let cap = v.capacity();
    if cap == 0 || cap > MAX_POOLED_BUF_BYTES {
        return;
    }
    // Always reset logical length to 0 so returned capacity is never assumed
    // initialized on reuse without going through `UninitPooledBuf` or zeroing.
    v.clear();
    if let Ok(mut st) = buf_pool().lock() {
        if st.bufs.len() < MAX_POOLED_BUFS && st.total_cap + cap <= MAX_POOL_TOTAL_BYTES {
            st.total_cap += cap;
            st.bufs.push(v);
        }
    }
}

/// Owned, uninitialized byte buffer backed by a recycled `Vec<u8>` (or fresh
/// `Vec::with_capacity` without zero-fill).
///
/// Only exposes `&mut [MaybeUninit<u8>]` / `*mut u8` until the caller has
/// initialized every byte in `0..len` and promotes it via [`assume_init`].
/// If dropped before promotion, the backing allocation returns cleanly to the
/// pool with `len == 0`, preserving Rust's initialization invariant.
pub(super) struct UninitPooledBuf {
    buf: Vec<u8>,
    len: usize,
}

impl UninitPooledBuf {
    pub(super) fn acquire(len: usize) -> Self {
        if len == 0 {
            return Self {
                buf: Vec::new(),
                len: 0,
            };
        }
        let mut buf = take_cached(len).unwrap_or_else(|| Vec::with_capacity(len));
        buf.clear();
        debug_assert!(buf.capacity() >= len);
        Self { buf, len }
    }

    #[inline]
    pub(super) fn as_mut_uninit(&mut self) -> &mut [MaybeUninit<u8>] {
        &mut self.buf.spare_capacity_mut()[..self.len]
    }

    #[inline]
    pub(super) fn as_mut_ptr(&mut self) -> *mut u8 {
        self.buf.as_mut_ptr()
    }

    /// Promote into an initialized [`PooledBuf`].
    ///
    /// # Safety
    /// Every byte in `0..len` (where `len` was passed to [`acquire`]) must have
    /// been initialized prior to calling this method.
    #[inline]
    pub(super) unsafe fn assume_init(mut self) -> PooledBuf {
        let mut buf = std::mem::take(&mut self.buf);
        let len = self.len;
        self.len = 0;
        buf.set_len(len);
        PooledBuf { buf, len }
    }
}

impl Drop for UninitPooledBuf {
    fn drop(&mut self) {
        recycle_buf(std::mem::take(&mut self.buf));
    }
}

/// Owned, initialized byte buffer backed by a recycled `Vec<u8>`.
/// Invariant: `self.buf[..self.len]` is strictly initialized (`self.buf.len() >= self.len`).
pub(super) struct PooledBuf {
    buf: Vec<u8>,
    len: usize,
}

impl PooledBuf {
    #[inline]
    pub(super) fn empty() -> Self {
        Self {
            buf: Vec::new(),
            len: 0,
        }
    }

    /// Acquire a recycled buffer of `len` bytes with no redundant zero-fill on
    /// fresh allocation; caller must fully overwrite `0..len` before reading.
    #[inline]
    pub(super) fn acquire_uninit(len: usize) -> UninitPooledBuf {
        UninitPooledBuf::acquire(len)
    }

    /// Acquire a buffer of `len` zeroed bytes (fresh allocations use `calloc`
    /// via `vec![0; len]`; recycled buffers are explicitly cleared). Use this
    /// whenever exposing destination memory to untrusted guest decompressors
    /// so neither uninitialized heap nor stale bytes from prior requests leak.
    pub(super) fn acquire_zeroed(len: usize) -> Self {
        if len == 0 {
            return Self::empty();
        }
        let buf = match take_cached(len) {
            Some(mut v) => {
                v.clear();
                v.resize(len, 0);
                v
            }
            None => vec![0u8; len],
        };
        Self { buf, len }
    }

    /// Acquire a pooled buffer initialized with a copy of `src` without prior
    /// zero-initialization.
    pub(super) fn from_copy(src: &[u8]) -> Self {
        if src.is_empty() {
            return Self::empty();
        }
        let mut dst = UninitPooledBuf::acquire(src.len());
        // SAFETY: `dst` has capacity >= `src.len()`, `src` is valid for
        // `src.len()` bytes, the allocations do not overlap, and all
        // `src.len()` bytes are initialized before `assume_init`.
        unsafe {
            std::ptr::copy_nonoverlapping(src.as_ptr(), dst.as_mut_ptr(), src.len());
            dst.assume_init()
        }
    }

    /// Read exactly `len` bytes from `file` starting at `offset` directly into
    /// an uninitialized pooled buffer via `pread`, avoiding redundant zero-fill
    /// and never exposing unwritten bytes on short reads or EOF.
    pub(super) fn read_exact_at(file: &File, offset: u64, len: usize) -> io::Result<Self> {
        if len == 0 {
            return Ok(Self::empty());
        }
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let fd = file.as_raw_fd();
            let mut dst = UninitPooledBuf::acquire(len);
            let mut done = 0usize;
            while done < len {
                let off_u64 = offset
                    .checked_add(done as u64)
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "file offset overflow"))?;
                let off = libc::off_t::try_from(off_u64)
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "file offset overflow"))?;
                let rem = len - done;
                // SAFETY: `dst` owns at least `len` writable bytes; `done < len`
                // so `[done..done + rem]` stays strictly within the allocation.
                let n = unsafe {
                    libc::pread(
                        fd,
                        dst.as_mut_ptr().add(done) as *mut libc::c_void,
                        rem,
                        off,
                    )
                };
                if n < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(err);
                }
                if n == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "failed to fill whole buffer",
                    ));
                }
                done += n as usize;
            }
            // SAFETY: Loop exited only when `done == len`, so `pread` wrote all
            // `len` bytes of `dst`.
            Ok(unsafe { dst.assume_init() })
        }
        #[cfg(not(unix))]
        {
            let mut dst = Self::acquire_zeroed(len);
            std::os::windows::fs::FileExt::seek_read(file, &mut dst, offset)?;
            Ok(dst)
        }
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
        recycle_buf(std::mem::take(&mut self.buf));
    }
}
