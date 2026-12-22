//! D3D12 command stream (CS) thread.
//!
//! Command-list methods only capture their arguments (CPU descriptors are
//! still read at call time, as D3D12 specifies) into a per-list [`CmdBuf`];
//! batches are replayed into the Metal command list, and queue operations
//! (`ExecuteCommandLists`, `Signal`, `Wait`, allocator resets) run, in call
//! order on one thread. Metal encoding thus overlaps the game's recording
//! thread instead of running inline on it. `Present` and other operations
//! that need submitted work call [`flush`] first.
//!
//! `AW2_D3D_CS=0` encodes inline at call time (A/B switch).

use std::collections::VecDeque;
use std::marker::PhantomData;
use std::mem::MaybeUninit;
use std::sync::{Condvar, Mutex, OnceLock};

/// Encoding on the CS thread (default) vs. inline at call time.
#[inline]
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("AW2_D3D_CS").is_none_or(|v| v != "0");
        log::info!(target: "d3d", "D3D12 command stream thread: {}", if on { "on" } else { "off (AW2_D3D_CS=0)" });
        on
    })
}

/// Recorded commands replayed per batch once a list holds this many.
pub const BATCH: usize = 256;

#[repr(C)]
struct Hdr<S> {
    /// Runs (`s` non-null) or drops (`s` null) the closure at `p`.
    call: unsafe fn(*mut u8, *mut S),
    /// 16-byte units of closure storage following the header.
    units: usize,
}

unsafe fn shim<S, F: FnOnce(&mut S)>(p: *mut u8, s: *mut S) {
    let f = (p as *mut F).read();
    if !s.is_null() {
        f(&mut *s);
    }
}

/// Inline arena of type-erased `FnOnce(&mut S)` closures (no allocation per
/// command once the buffer has grown).
pub struct CmdBuf<S> {
    buf: Vec<MaybeUninit<u128>>,
    n: usize,
    _s: PhantomData<fn(&mut S)>,
}

// SAFETY: closures capture plain data, `Arc`s and raw pointers to D3D12
// objects the application keeps alive until the work executes (D3D12 object
// lifetime rules); they are run on exactly one thread at a time.
unsafe impl<S> Send for CmdBuf<S> {}

impl<S> Default for CmdBuf<S> {
    fn default() -> Self {
        CmdBuf { buf: Vec::new(), n: 0, _s: PhantomData }
    }
}

impl<S> CmdBuf<S> {
    #[inline]
    pub fn len(&self) -> usize {
        self.n
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    #[inline]
    pub fn push<F: FnOnce(&mut S)>(&mut self, f: F) {
        const { assert!(std::mem::size_of::<Hdr<S>>() == 16) };
        const { assert!(std::mem::align_of::<F>() <= 16) };
        let units = std::mem::size_of::<F>().div_ceil(16);
        let len = self.buf.len();
        self.buf.reserve(1 + units);
        unsafe {
            let p = self.buf.as_mut_ptr().add(len);
            (p as *mut Hdr<S>).write(Hdr { call: shim::<S, F>, units });
            (p.add(1) as *mut F).write(f);
            self.buf.set_len(len + 1 + units);
        }
        self.n += 1;
    }

    unsafe fn drain(&mut self, s: *mut S) {
        let base = self.buf.as_mut_ptr();
        let end = self.buf.len();
        // Consumed closures must not be run/dropped again if one panics.
        self.buf.set_len(0);
        self.n = 0;
        let mut i = 0;
        while i < end {
            let h = (base.add(i) as *const Hdr<S>).read();
            (h.call)(base.add(i + 1) as *mut u8, s);
            i += 1 + h.units;
        }
    }

    /// Run every closure in order against `s`, leaving the buffer empty.
    pub fn run(&mut self, s: &mut S) {
        unsafe { self.drain(s) }
    }

    /// Drop every closure without running it.
    pub fn clear(&mut self) {
        unsafe { self.drain(std::ptr::null_mut()) }
    }
}

impl<S> Drop for CmdBuf<S> {
    fn drop(&mut self) {
        self.clear();
    }
}

type Job = Box<dyn FnOnce() + Send>;

struct CsJob {
    run: Job,
    /// True for lightweight operations (`ExecuteCommandLists`, `Signal`, `Wait`,
    /// and deferred GPU drops) that stay strictly FIFO-ordered with earlier CS jobs
    /// without forcing buffered closed command buffers to flush to Metal first.
    /// False for command-list encoding batches (`CmdBuf::run`) and allocator resets:
    /// buffered closed CBs are flushed to Metal BEFORE running those jobs so the
    /// GPU never sits idle while the CS thread spends 0.5-1.5 ms encoding the next
    /// command list.
    queue_op: bool,
}

struct Cs {
    q: Mutex<State>,
    work: Condvar,
    idle: Condvar,
}

struct State {
    jobs: VecDeque<CsJob>,
    pushed: u64,
    done: u64,
    waiters: usize,
    sleeping: bool,
    last_wake: crate::wait_trace::WakeInfo,
}

static CS_ENCODE_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CS_FLUSH_WAIT_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CS_ENCODE_TOTAL_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CS_FLUSH_WAIT_TOTAL_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CS_JOBS_TOTAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static CS_MACH_PORT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static CS_HOST_TID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Stable 64-bit Darwin OS thread ID of the `d3d12-metal-cs` encoder thread (`0` if not started).
pub fn host_tid() -> u64 {
    CS_HOST_TID.load(std::sync::atomic::Ordering::Acquire)
}

/// Return and reset `(cs_encode_ns, cs_flush_wait_ns)` accumulated since the previous call.
pub fn take_perf_stats() -> (u64, u64) {
    (
        CS_ENCODE_NS.swap(0, std::sync::atomic::Ordering::Relaxed),
        CS_FLUSH_WAIT_NS.swap(0, std::sync::atomic::Ordering::Relaxed),
    )
}

/// Non-destructive monotonic CS thread counters:
/// `(encode_total_ns, flush_wait_total_ns, jobs_total, mach_thread_port)`.
pub fn cumulative_stats() -> (u64, u64, u64, u32) {
    (
        CS_ENCODE_TOTAL_NS.load(std::sync::atomic::Ordering::Relaxed),
        CS_FLUSH_WAIT_TOTAL_NS.load(std::sync::atomic::Ordering::Relaxed),
        CS_JOBS_TOTAL.load(std::sync::atomic::Ordering::Relaxed),
        CS_MACH_PORT.load(std::sync::atomic::Ordering::Acquire),
    )
}

thread_local! {
    static ON_CS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn cs() -> &'static Cs {
    static CS: OnceLock<Cs> = OnceLock::new();
    CS.get_or_init(|| {
        std::thread::Builder::new()
            .name("d3d12-metal-cs".into())
            .spawn(run_thread)
            .expect("spawn D3D12 command stream thread");
        Cs {
            q: Mutex::new(State {
                jobs: VecDeque::new(),
                pushed: 0,
                done: 0,
                waiters: 0,
                sleeping: false,
                last_wake: crate::wait_trace::WakeInfo::empty(),
            }),
            work: Condvar::new(),
            idle: Condvar::new(),
        }
    })
}

fn run_thread() {
    ON_CS.with(|c| c.set(true));
    #[cfg(target_vendor = "apple")]
    {
        CS_MACH_PORT.store(crate::thread::sched::current_port(), std::sync::atomic::Ordering::Release);
        CS_HOST_TID.store(crate::thread::sched::current_host_tid(), std::sync::atomic::Ordering::Release);
    }
    unsafe {
        // Encoding is latency-critical: same QoS as the game's render thread.
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
    }
    let cs = cs();
    loop {
        let job = {
            let mut st = cs.q.lock().unwrap();
            loop {
                if let Some(j) = st.jobs.pop_front() {
                    break j;
                }
                if d3d12_metal::metal::queue::has_pending_cbs() {
                    // Never sleep on an empty CS queue while closed command buffers
                    // sit uncommitted: flush them to Metal immediately so the GPU
                    // overlaps the recording thread's CPU work.
                    drop(st);
                    d3d12_metal::metal::queue::Queue::flush_all_pending_cbs();
                    st = cs.q.lock().unwrap();
                } else if d3d12_metal::metal::queue::has_pending_signals() {
                    st.sleeping = true;
                    let (new_st, timeout) = cs
                        .work
                        .wait_timeout(st, std::time::Duration::from_millis(2))
                        .unwrap();
                    st = new_st;
                    st.sleeping = false;
                    if timeout.timed_out() && st.jobs.is_empty() {
                        drop(st);
                        d3d12_metal::metal::queue::Queue::flush_all_pending_work();
                        st = cs.q.lock().unwrap();
                    }
                } else {
                    st.sleeping = true;
                    st = cs.work.wait(st).unwrap();
                    st.sleeping = false;
                }
            }
        };
        let t0 = crate::hitch::now_ns();
        // Flush any buffered closed command buffers before starting command-list
        // encoding or allocator reset so previously submitted work reaches the GPU
        // immediately rather than waiting behind the next list's encoding latency.
        if !job.queue_op && d3d12_metal::metal::queue::has_pending_cbs() {
            d3d12_metal::metal::queue::Queue::flush_all_pending_cbs();
        }
        objc2::rc::autoreleasepool(|_| (job.run)());
        let dt = crate::hitch::now_ns().saturating_sub(t0);
        CS_ENCODE_NS.fetch_add(dt, std::sync::atomic::Ordering::Relaxed);
        CS_ENCODE_TOTAL_NS.fetch_add(dt, std::sync::atomic::Ordering::Relaxed);
        CS_JOBS_TOTAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut st = cs.q.lock().unwrap();
        st.done += 1;
        if st.waiters > 0 {
            if crate::wait_trace::enabled() {
                st.last_wake = crate::wait_trace::record_signal_and_stamp(
                    crate::wait_trace::WaitObjKind::CsFlush,
                    st.done,
                    0,
                    crate::wait_trace::SignalContext::cs_thread(st.done),
                    crate::wait_trace::SIG_NOTIFY,
                    crate::wait_trace::SIG_FLAG_HAD_SLEEPERS,
                    None,
                );
            }
            cs.idle.notify_all();
        }
    }
}

/// Return this job's sequence so a caller that needs its result doesn't wait
/// for unrelated (possibly dependent) work enqueued by another thread.
pub(super) fn push_job(job: impl FnOnce() + Send + 'static, queue_op: bool) -> u64 {
    let cs = cs();
    let (seq, wake) = {
        let mut st = cs.q.lock().unwrap();
        st.jobs.push_back(CsJob { run: Box::new(job), queue_op });
        st.pushed += 1;
        let wake = st.sleeping;
        st.sleeping = false;
        (st.pushed, wake)
    };
    if wake {
        cs.work.notify_one();
    }
    seq
}

/// Run `job` (command-list encoding or allocator reset) on the CS thread after
/// everything submitted before it. Any previously buffered closed command
/// buffers are flushed to Metal before `job` runs.
pub fn submit(job: impl FnOnce() + Send + 'static) {
    push_job(job, false);
}

/// Run a lightweight operation (`ExecuteCommandLists`, `Signal`, `Wait`, or
/// deferred GPU drop) on the CS thread after everything submitted before it,
/// allowing adjacent queued submissions to coalesce into one Metal commit batch.
pub fn submit_queue_op(job: impl FnOnce() + Send + 'static) {
    push_job(job, true);
}

/// Defer dropping a GPU-backed object until every command previously queued on
/// the CS thread has been encoded and every live GPU queue has completed all
/// work submitted so far. Uses `queue_op: true` to preserve FIFO ordering without
/// triggering a premature Metal commit of buffered closed command buffers.
pub fn defer_gpu_drop<T: Send + 'static>(obj: T) {
    if enabled() && !ON_CS.with(|c| c.get()) {
        submit_queue_op(move || d3d12_metal::metal::queue::defer_release_all(obj));
    } else {
        d3d12_metal::metal::queue::defer_release_all(obj);
    }
}

/// Like [`defer_gpu_drop`], running `before_drop` in FIFO order on the CS thread
/// right before handing `obj` to the GPU release queue (so native retirement
/// stays ordered strictly after earlier async `ExecuteCommandLists` jobs).
pub fn defer_gpu_drop_with<T: Send + 'static>(obj: T, before_drop: impl FnOnce(&T) + Send + 'static) {
    if enabled() && !ON_CS.with(|c| c.get()) {
        submit_queue_op(move || {
            before_drop(&obj);
            d3d12_metal::metal::queue::defer_release_all(obj);
        });
    } else {
        before_drop(&obj);
        d3d12_metal::metal::queue::defer_release_all(obj);
    }
}

/// Block until every job submitted so far has run (no-op on the CS thread
/// itself; when the CS thread is disabled, still flushes any buffered GPU work).
pub fn flush() {
    if !enabled() {
        if d3d12_metal::metal::queue::has_pending_work() {
            d3d12_metal::metal::queue::Queue::flush_all_pending_work();
        }
        return;
    }
    if ON_CS.with(|c| c.get()) {
        return;
    }
    let target = cs().q.lock().unwrap().pushed;
    wait_for_replay(target);
    if d3d12_metal::metal::queue::has_pending_cbs() {
        d3d12_metal::metal::queue::Queue::flush_all_pending_cbs();
    }
}

/// Wait for CPU recording/admission results without forcing a Metal commit
/// or waiting for the GPU. In particular a queue may be waiting on a fence
/// the caller will signal only after ExecuteCommandLists returns.
pub(super) fn on_cs() -> bool {
    ON_CS.with(|c| c.get())
}

pub(super) fn wait_for_replay(target: u64) {
    if !enabled() || ON_CS.with(|c| c.get()) {
        return;
    }
    let cs = cs();
    let mut st = cs.q.lock().unwrap();
    if st.done < target {
        let t0 = crate::hitch::now_ns();
        let tracing = crate::wait_trace::enabled();
        if tracing {
            crate::wait_trace::begin_active_wait(
                crate::wait_trace::WaitObjKind::CsFlush,
                target,
                0,
                0,
                t0,
            );
        }
        st.waiters += 1;
        while st.done < target {
            st = cs.idle.wait(st).unwrap();
        }
        st.waiters -= 1;
        let wake = st.last_wake;
        let t1 = crate::hitch::now_ns();
        let dt = t1.saturating_sub(t0);
        CS_FLUSH_WAIT_NS.fetch_add(dt, std::sync::atomic::Ordering::Relaxed);
        CS_FLUSH_WAIT_TOTAL_NS.fetch_add(dt, std::sync::atomic::Ordering::Relaxed);
        crate::hitch::record_cs_flush(dt);
        if tracing {
            let mut w = wake;
            if !w.is_present() {
                w.source = crate::wait_trace::SignalSource::CsThread as u8;
                w.confidence = crate::wait_trace::WakeConfidence::Unresolved as u8;
            }
            crate::wait_trace::record_wait_end(
                crate::wait_trace::WaitObjKind::CsFlush,
                target,
                0,
                t0,
                t1,
                crate::wait_trace::WaitOutcome::Signaled,
                0,
                w,
            );
        }
    }
}

/// `Send` wrapper for raw pointers captured by CS jobs.
pub struct SendPtr<T>(pub *const T);
unsafe impl<T> Send for SendPtr<T> {}
impl<T> Clone for SendPtr<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for SendPtr<T> {}

impl<T> SendPtr<T> {
    /// By-value accessor: closures then capture the whole (`Send`) wrapper
    /// rather than the raw-pointer field.
    #[inline(always)]
    pub fn get(self) -> *const T {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    #[test]
    fn non_queue_op_flushes_pending_cbs_while_adjacent_queue_ops_coalesce() {
        if !enabled() || d3d12_metal::metal::device().is_none() {
            return;
        }
        use d3d12_metal::metal::cmdlist::{CommandAllocator, CommandList};
        use d3d12_metal::metal::queue::{ListType, Queue};
        use d3d12_metal::metal::resource::Resource;
        use d3d12_metal::types::{dim, heap_type, HeapProperties, ResourceDesc};

        let q = Arc::new(Queue::new(ListType::Direct, "cs drain-aware flush test").unwrap());
        let make_buf = |ty: u32, fill: u32| {
            let d = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: 64,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            let r = Resource::new_committed_default(&d, &HeapProperties { Type: ty, ..Default::default() }, "cs_flush_test").unwrap();
            if let Some(p) = r.cpu_ptr() {
                unsafe { *(p as *mut u32) = fill };
            }
            Arc::new(r)
        };
        let src = make_buf(heap_type::UPLOAD, 0xCAFE_BABE);
        let dst = make_buf(heap_type::READBACK, 0);
        let alloc = Arc::new(CommandAllocator::new(ListType::Direct).unwrap());
        let list = Arc::new(Mutex::new(CommandList::new(ListType::Direct).unwrap()));

        // Gate the CS thread so we can enqueue a queue_op followed by a non-queue_op
        // deterministically and verify `has_pending_cbs()` is flushed BEFORE the
        // non-queue_op runs.
        let gate = Arc::new(Barrier::new(2));
        let g2 = gate.clone();
        submit(move || {
            g2.wait();
        });

        let q1 = q.clone();
        let l1 = list.clone();
        let a1 = alloc.clone();
        let s1 = src.clone();
        let d1 = dst.clone();
        submit_queue_op(move || {
            let mut l = l1.lock().unwrap();
            l.begin(&a1).unwrap();
            l.copy_buffer(&d1, 0, &s1, 0, 16).unwrap();
            l.close().unwrap();
            let _ = q1.execute_command_lists(&mut [&mut *l]);
        });
        let seen_pending = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let sp = seen_pending.clone();
        submit(move || {
            sp.store(
                d3d12_metal::metal::queue::has_pending_cbs(),
                std::sync::atomic::Ordering::SeqCst,
            );
        });
        gate.wait();
        flush();
        assert!(
            !seen_pending.load(std::sync::atomic::Ordering::SeqCst),
            "pending CBs from an earlier queue_op must be flushed before a subsequent non-queue_op encoding job runs"
        );
        q.wait_idle();
        assert_eq!(unsafe { *(dst.cpu_ptr().unwrap() as *const u32) }, 0xCAFE_BABE);
    }
}
