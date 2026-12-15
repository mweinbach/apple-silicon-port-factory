//! Windows threads: TEB setup, static TLS via the loader, thread objects,
//! APC queue, FLS and TLS slots.

use crate::handles::{self, Guarded, KObject, WaitGuard, Waitable};
use crate::teb;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard, Once, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};

const TERM_NONE: u8 = 0;
const TERM_REQUESTED: u8 = 1;
const TERM_DELIVERED: u8 = 2;
const TERM_ACKED: u8 = 3;

pub type ThreadProc = unsafe extern "win64" fn(*mut c_void) -> u32;
pub type ApcProc = unsafe extern "win64" fn(usize);
pub type IoCompletionRoutine = unsafe extern "win64" fn(u32, u32, usize);

#[derive(Clone, Copy)]
pub enum ApcItem {
    /// The native APC ABI carries three full-width pointer arguments.
    Native { func: usize, params: [usize; 3] },
    /// A plain thread alert interrupts an alertable wait without a callback.
    Alert,
    User {
        func: ApcProc,
        param: usize,
    },
    IoCompletion {
        func: usize,
        err_code: u32,
        bytes: u32,
        overlapped: usize,
        flags: u32,
    },
}

/// Windows maximum thread suspend count (`MAXIMUM_SUSPEND_COUNT`).
pub const MAXIMUM_SUSPEND_COUNT: u32 = 127;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ThreadPhase {
    /// Thread has been created but has not yet cleared `wait_resumed()`.
    Starting,
    /// Thread cleared `wait_resumed()` and is executing with a valid Mach port.
    Live,
    /// Thread entered teardown (`finish_current_thread`); never Mach-suspend again.
    Exiting,
}

struct SuspendState {
    count: u32,
    phase: ThreadPhase,
    /// True while the thread itself is parked inside `suspend()` on `resume_cv`.
    self_suspended: bool,
    /// Darwin Mach thread port (`pthread_mach_thread_np`), non-zero only while `Live`.
    mach_port: u32,
    /// True iff we currently hold an active Mach `thread_suspend` (depth 1) on `mach_port`.
    kernel_suspended: bool,
}

pub struct ThreadObj {
    pub tid: AtomicUsize,
    pub teb: AtomicUsize,
    pub exit_code: Guarded<Option<u32>>,
    pub apcs: Mutex<Vec<ApcItem>>,
    /// Address-independent, coalescing alert used by NtWaitForAlertByThreadId.
    pub(crate) tid_alert: OnceLock<Arc<handles::Event>>,
    pub(crate) dll_detach_started: AtomicBool,
    /// Lock-free mirror of `!apcs.is_empty()` for zero-overhead `has_pending_apc()`.
    pub has_apc: AtomicBool,
    pub name: Mutex<String>,
    suspend: Mutex<SuspendState>,
    resume_cv: Condvar,
    pub pthread: AtomicUsize,
    /// Stable 64-bit Darwin OS thread ID (`pthread_threadid_np`) for cross-crate profiling correlation.
    pub host_tid: AtomicU64,
    pub priority: std::sync::atomic::AtomicI32,
    /// Set when another thread calls `SetThreadPriority` on this thread; cleared and applied
    /// via `pthread_set_qos_class_self_np` at the thread's next wait/entry boundary.
    pub pending_qos: AtomicBool,
    /// Active Darwin `pthread_override_t` handle applied by cross-thread priority raises
    /// (`0` when none). Always paired with `pthread_override_qos_class_end_np` on flush/exit/drop.
    qos_override: AtomicUsize,
    /// True for the process's initial guest thread (`is_initial` in `spawn_with_start_address`),
    /// which stays in `QOS_CLASS_USER_INTERACTIVE` at `THREAD_PRIORITY_NORMAL` unless explicitly
    /// lowered (`prio < 0`) or opted down via `PORT_IOS_NORMAL_QOS=initiated`.
    is_initial: bool,
    /// Per-thread Windows affinity mask (`0` = inherit process affinity mask).
    pub affinity_mask: AtomicUsize,
    /// Per-thread Windows processor group (`0` on single-group systems).
    pub affinity_group: AtomicU16,
    /// Single-group Win32 scheduling hint, 64 if no processor is preferred.
    pub(crate) ideal_processor: AtomicU8,
    /// Explicit Windows CPU sets, or zero to inherit the process defaults.
    pub(crate) selected_cpu_sets: AtomicUsize,
    /// Win32 priority-boost override and process revision (zero inherits).
    pub(crate) boost_policy: AtomicU64,
    /// Guest Win32 start address recorded by `CreateThread` (`ThreadQuerySetWin32StartAddress`).
    pub start_address: AtomicUsize,
    /// Creation timestamp in 100ns FILETIME ticks (`ThreadTimes`).
    pub creation_time: AtomicU64,
    /// Exit timestamp in 100ns FILETIME ticks (`0` while live; captured on thread teardown).
    pub exit_time: AtomicU64,
    /// Terminal kernel CPU time in 100ns ticks, snapshotted before clearing the Mach port.
    pub final_kernel_time: AtomicU64,
    /// Terminal user CPU time in 100ns ticks, snapshotted before clearing the Mach port.
    pub final_user_time: AtomicU64,
    /// Set by `NtSetInformationThread(ThreadHideFromDebugger)`.
    pub hide_from_debugger: AtomicBool,
    /// Only the target's signal handler can advance REQUESTED to DELIVERED.
    /// A blocked signal must not cause a lock guard or wait to exit early.
    terminate_state: AtomicU8,
    /// Per-thread nesting depth of runtime critical sections where `SIGUSR1` must defer
    /// calling `pthread_exit` until all internal locks have been released. Mutated only
    /// by the owning thread and synchronized with `sigusr1_terminate_handler` via
    /// `compiler_fence(Ordering::SeqCst)`.
    defer_terminate: AtomicU32,
    /// Custom mmap stack allocation `(base_ptr, total_len)` owned by a `spawn`ed thread.
    /// Taken once by whichever exit path reaps it first (`finish_current_thread` or `terminate_thread`).
    stack_alloc: Mutex<Option<(usize, usize)>>,
    /// The TEB and its private call-context owner travel together when a
    /// guest switches fibers across host pthreads.
    pub(crate) sspi_call: Mutex<Option<crate::heap::ProcessView>>,
    /// Current activity kind (`hitch::ActKind as u8`; 0 = idle). Lock-free for watchdog inspection.
    pub act_kind: AtomicU8,
    /// Monotonic timestamp (ns) when current activity began.
    pub act_start_ns: AtomicU64,
    /// Optional activity argument (e.g. fence value, lock address, byte count).
    pub act_arg: AtomicU64,
    /// Stable globally unique wait-trace identity.
    pub obj_id: u64,
    /// Lock-free signal stamp for wait-to-wake tracing when this thread exits.
    pub last_signal: crate::wait_trace::LastSignalStamp,
}

impl ThreadObj {
    fn new(suspended: bool, is_initial: bool) -> Arc<Self> {
        Arc::new(ThreadObj {
            tid: AtomicUsize::new(0),
            teb: AtomicUsize::new(0),
            exit_code: Guarded::new(None),
            apcs: Mutex::new(Vec::new()),
            tid_alert: OnceLock::new(),
            dll_detach_started: AtomicBool::new(false),
            has_apc: AtomicBool::new(false),
            name: Mutex::new(String::new()),
            suspend: Mutex::new(SuspendState {
                count: suspended as u32,
                phase: ThreadPhase::Starting,
                self_suspended: false,
                mach_port: 0,
                kernel_suspended: false,
            }),
            resume_cv: Condvar::new(),
            pthread: AtomicUsize::new(0),
            host_tid: AtomicU64::new(0),
            priority: std::sync::atomic::AtomicI32::new(0),
            pending_qos: AtomicBool::new(false),
            qos_override: AtomicUsize::new(0),
            is_initial,
            affinity_mask: AtomicUsize::new(0),
            affinity_group: AtomicU16::new(0),
            ideal_processor: AtomicU8::new(64),
            selected_cpu_sets: AtomicUsize::new(0),
            boost_policy: AtomicU64::new(0),
            start_address: AtomicUsize::new(0),
            creation_time: AtomicU64::new(crate::types::now_filetime()),
            exit_time: AtomicU64::new(0),
            final_kernel_time: AtomicU64::new(0),
            final_user_time: AtomicU64::new(0),
            hide_from_debugger: AtomicBool::new(false),
            terminate_state: AtomicU8::new(TERM_NONE),
            defer_terminate: AtomicU32::new(0),
            stack_alloc: Mutex::new(None),
            sspi_call: Mutex::new(None),
            act_kind: AtomicU8::new(0),
            act_start_ns: AtomicU64::new(0),
            act_arg: AtomicU64::new(0),
            obj_id: crate::wait_trace::next_object_id(),
            last_signal: crate::wait_trace::LastSignalStamp::new(),
        })
    }

    pub fn exit_code(&self) -> Option<u32> {
        let g = handles::wait_lock();
        *self.exit_code.get(&g)
    }

    /// Return this thread's live Darwin Mach port (`0` if not yet started or already exiting).
    pub fn mach_port(&self) -> u32 {
        let s = defer_lock(&self.suspend);
        if s.phase == ThreadPhase::Live {
            s.mach_port
        } else {
            0
        }
    }

    /// True iff this thread is currently held in a Mach `thread_suspend` (e.g. via `SuspendThread`).
    pub fn is_kernel_suspended(&self) -> bool {
        self.suspend.lock().unwrap_or_else(|e| e.into_inner()).kernel_suspended
    }

    fn is_current_thread(&self, mach_port: u32) -> bool {
        if current_thread_object().is_some_and(|c| std::ptr::eq(&*c, self)) {
            return true;
        }
        #[cfg(target_vendor = "apple")]
        if mach_port != 0 && mach_port == sched::current_port() {
            return true;
        }
        #[cfg(not(target_vendor = "apple"))]
        let _ = mach_port;
        let p = self.pthread.load(Ordering::Relaxed);
        p != 0 && p == (unsafe { libc::pthread_self() } as usize)
    }

    /// Suspends this thread, returning the previous suspend count or a Win32 error code.
    ///
    /// - Before the thread clears its `CREATE_SUSPENDED` start gate (`Starting`), only
    ///   the userspace suspend count is updated; the thread stays blocked on `resume_cv`.
    /// - Once `Live`, transitioning `0 -> 1` issues a single Mach `thread_suspend(mach_port)`
    ///   under `self.suspend`; nested suspends only increment `count`.
    /// - Self-suspension never calls Mach `thread_suspend` (which would deadlock while holding
    ///   `self.suspend`); it parks on `resume_cv`, releasing the mutex so another thread can
    ///   resume it cleanly.
    pub fn suspend(&self) -> Result<u32, u32> {
        let _defer = TerminateDeferGuard::enter();
        let mut s = self.suspend.lock().unwrap();
        if s.phase == ThreadPhase::Exiting {
            return Err(crate::types::err::ERROR_ACCESS_DENIED);
        }
        if s.count >= MAXIMUM_SUSPEND_COUNT {
            // STATUS_SUSPEND_COUNT_EXCEEDED -> ERROR_SIGNAL_REFUSED (156)
            return Err(156);
        }

        if self.is_current_thread(s.mach_port) {
            let prev = s.count;
            s.count += 1;
            s.self_suspended = true;
            while s.count > 0
                && s.phase != ThreadPhase::Exiting
                && self.terminate_state.load(Ordering::Acquire) == TERM_NONE
            {
                s = self.resume_cv.wait(s).unwrap();
            }
            s.self_suspended = false;
            drop(s);
            sched::flush_pending_qos();
            return Ok(prev);
        }

        let prev = s.count;
        match s.phase {
            ThreadPhase::Starting => {
                s.count += 1;
                Ok(prev)
            }
            ThreadPhase::Live => {
                if prev == 0 && !s.self_suspended {
                    #[cfg(target_vendor = "apple")]
                    {
                        let port = s.mach_port;
                        if port == 0 {
                            return Err(crate::types::err::ERROR_ACCESS_DENIED);
                        }
                        let kr = sched::thread_suspend_port(port);
                        if kr != 0 {
                            return Err(crate::types::err::ERROR_ACCESS_DENIED);
                        }
                        s.kernel_suspended = true;
                    }
                }
                s.count += 1;
                Ok(prev)
            }
            ThreadPhase::Exiting => Err(crate::types::err::ERROR_ACCESS_DENIED),
        }
    }

    /// Decrements the suspend count and resumes execution when transitioning `1 -> 0`.
    /// Returns the previous suspend count, or a Win32 error code if Mach resume fails.
    pub fn resume_checked(&self) -> Result<u32, u32> {
        let mut s = defer_lock(&self.suspend);
        let prev = s.count;
        if prev == 0 {
            return Ok(0);
        }
        if prev == 1 && s.kernel_suspended {
            #[cfg(target_vendor = "apple")]
            {
                let port = s.mach_port;
                if port != 0 {
                    let kr = sched::thread_resume_port(port);
                    if kr != 0 {
                        s.kernel_suspended = false;
                        s.count = 0;
                        return Err(crate::types::err::ERROR_ACCESS_DENIED);
                    }
                }
            }
            s.kernel_suspended = false;
        }
        s.count -= 1;
        if s.count == 0 {
            self.resume_cv.notify_all();
        }
        Ok(prev)
    }

    /// Returns previous suspend count (or `u32::MAX` on error).
    pub fn resume(&self) -> u32 {
        self.resume_checked().unwrap_or(u32::MAX)
    }

    fn snapshot_times_from_port(&self, port: u32) {
        if let Some((kernel, user)) = sched::thread_cpu_times_100ns(port) {
            self.final_kernel_time.fetch_max(kernel, Ordering::AcqRel);
            self.final_user_time.fetch_max(user, Ordering::AcqRel);
        }
    }

    /// Return `(creation_time, exit_time, kernel_time, user_time)` in 100ns FILETIME ticks.
    /// Live threads query Mach `THREAD_BASIC_INFO` under the suspend lock; exited threads
    /// return the terminal snapshot captured before clearing the Mach port.
    pub fn times_100ns(&self) -> (u64, u64, u64, u64) {
        let created = self.creation_time.load(Ordering::Relaxed);
        let s = defer_lock(&self.suspend);
        match s.phase {
            ThreadPhase::Exiting => (
                created,
                self.exit_time.load(Ordering::Acquire),
                self.final_kernel_time.load(Ordering::Acquire),
                self.final_user_time.load(Ordering::Acquire),
            ),
            ThreadPhase::Live => {
                let port = if s.mach_port != 0 {
                    s.mach_port
                } else if self.is_current_thread(0) {
                    sched::current_port()
                } else {
                    0
                };
                let (k, u) = sched::thread_cpu_times_100ns(port).unwrap_or((
                    self.final_kernel_time.load(Ordering::Acquire),
                    self.final_user_time.load(Ordering::Acquire),
                ));
                (created, 0, k, u)
            }
            ThreadPhase::Starting => (created, 0, 0, 0),
        }
    }

    fn wait_resumed(&self) -> bool {
        let _defer = TerminateDeferGuard::enter();
        let mut s = self.suspend.lock().unwrap();
        while s.count > 0 && self.terminate_state.load(Ordering::Acquire) == TERM_NONE {
            s = self.resume_cv.wait(s).unwrap();
        }
        if self.terminate_state.load(Ordering::Acquire) != TERM_NONE {
            let _ = self.exit_time.compare_exchange(
                0,
                crate::types::now_filetime(),
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            s.phase = ThreadPhase::Exiting;
            // Clear ACT_SLOT before `_defer` drops so `thread_main` runs its normal
            // `CREATE_SUSPENDED` teardown (freeing TEB + reaping stack) instead of
            // short-circuiting through `pthread_exit`.
            ACT_SLOT.with(|c| c.set(std::ptr::null()));
            return false;
        }
        s.phase = ThreadPhase::Live;
        #[cfg(target_vendor = "apple")]
        {
            s.mach_port = sched::current_port();
            self.host_tid.store(sched::current_host_tid(), Ordering::Release);
        }
        true
    }

    fn mark_exiting(&self) {
        let mut s = defer_lock(&self.suspend);
        if s.phase == ThreadPhase::Exiting {
            return;
        }
        if s.mach_port != 0 {
            self.snapshot_times_from_port(s.mach_port);
        }
        let _ = self.exit_time.compare_exchange(
            0,
            crate::types::now_filetime(),
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        #[cfg(target_vendor = "apple")]
        if s.kernel_suspended && s.mach_port != 0 {
            let _ = sched::thread_resume_port(s.mach_port);
            s.kernel_suspended = false;
        }
        s.phase = ThreadPhase::Exiting;
        s.mach_port = 0;
        s.count = 0;
        sched::clear_qos_override(self);
        self.resume_cv.notify_all();
    }
}

impl Drop for ThreadObj {
    fn drop(&mut self) {
        sched::clear_qos_override(self);
        let s = self.suspend.get_mut().unwrap_or_else(|e| e.into_inner());
        #[cfg(target_vendor = "apple")]
        if s.kernel_suspended && s.mach_port != 0 {
            let _ = sched::thread_resume_port(s.mach_port);
            s.kernel_suspended = false;
        }
    }
}

impl KObject for ThreadObj {
    fn type_name(&self) -> &'static str {
        "Thread"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn waitable(&self) -> Option<&dyn Waitable> {
        Some(self)
    }
}

impl Waitable for ThreadObj {
    fn is_signaled(&self, g: &WaitGuard, _tid: u32) -> bool {
        self.exit_code.get(g).is_some()
    }
    fn acquire(&self, _g: &WaitGuard, _tid: u32) -> bool {
        false
    }
    fn wait_obj_kind(&self) -> crate::wait_trace::WaitObjKind {
        crate::wait_trace::WaitObjKind::Thread
    }
    fn wait_obj_id(&self) -> u64 {
        self.obj_id
    }
    fn signal_stamp(&self) -> Option<&crate::wait_trace::LastSignalStamp> {
        Some(&self.last_signal)
    }
}

fn publish_thread_exit(obj: &ThreadObj, code: u32) {
    let tid = obj.tid.load(Ordering::Relaxed) as u32;
    crate::misc::mscorwks::abandon_mutexes(tid);
    defer_lock(&obj.sspi_call).take();
    {
        let g = handles::wait_lock();
        obj.exit_code.get(&g).get_or_insert(code);
    }
    let wake = if crate::wait_trace::enabled() {
        Some(crate::wait_trace::record_signal_and_stamp(
            crate::wait_trace::WaitObjKind::Thread,
            obj.obj_id,
            0,
            crate::wait_trace::SignalContext::thread_exit(tid),
            crate::wait_trace::SIG_EXIT,
            0,
            Some(&obj.last_signal),
        ))
    } else {
        None
    };
    handles::notify_object_key_with_wake(obj as *const ThreadObj as usize, usize::MAX, wake.as_ref());
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<ThreadObj>>> = const { RefCell::new(None) };
    static ACT_SLOT: Cell<*const ThreadObj> = const { Cell::new(std::ptr::null()) };
    static FLS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

static THREADS: Mutex<Vec<Arc<ThreadObj>>> = Mutex::new(Vec::new());
static INITIAL_TID: AtomicU32 = AtomicU32::new(0);

/// Windows TID of the process's initial guest thread (`0` if not yet spawned).
pub fn initial_tid() -> u32 {
    INITIAL_TID.load(Ordering::Acquire)
}

/// Query Mach `THREAD_BASIC_INFO` CPU time `(kernel_100ns, user_100ns)` for an arbitrary live
/// Darwin Mach thread port (e.g. host runtime threads like `d3d12-metal-cs`).
pub fn mach_thread_cpu_100ns(port: u32) -> Option<(u64, u64)> {
    #[cfg(target_vendor = "apple")]
    {
        sched::thread_cpu_times_100ns(port)
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        let _ = port;
        None
    }
}

/// Take the current thread's `ThreadObj` context (for cooperative fiber handoff).
pub(crate) fn take_current_thread_context() -> Option<Arc<ThreadObj>> {
    ACT_SLOT.with(|c| c.set(std::ptr::null()));
    CURRENT.with(|c| c.borrow_mut().take())
}

/// Install a `ThreadObj` context on the current OS thread (for cooperative fiber handoff).
pub(crate) fn install_current_thread_context(obj: Option<Arc<ThreadObj>>) {
    let ptr = obj.as_ref().map_or(std::ptr::null(), |o| &**o as *const ThreadObj);
    ACT_SLOT.with(|c| c.set(ptr));
    CURRENT.with(|c| *c.borrow_mut() = obj);
}

struct ReapReq {
    pthread: usize,
    mem: usize,
    len: usize,
}

fn stack_reaper_tx() -> &'static Mutex<mpsc::Sender<ReapReq>> {
    static TX: OnceLock<Mutex<mpsc::Sender<ReapReq>>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<ReapReq>();
        let _ = std::thread::Builder::new()
            .name("win32-stack-reaper".into())
            .spawn(move || {
                while let Ok(req) = rx.recv() {
                    unsafe {
                        // `pthread_join` guarantees the thread has completely exited
                        // and is no longer executing on its custom mmap stack before munmap.
                        let rc = libc::pthread_join(req.pthread as libc::pthread_t, std::ptr::null_mut());
                        if rc == 0 {
                            libc::munmap(req.mem as *mut c_void, req.len);
                        } else {
                            log::warn!(
                                "stack reaper: pthread_join({:#x}) failed (rc={rc}); skipping munmap",
                                req.pthread
                            );
                        }
                    }
                }
            });
        Mutex::new(tx)
    })
}

fn enqueue_stack_reap_for(obj: &ThreadObj, pthread: usize) -> bool {
    if pthread == 0 {
        return false;
    }
    if let Some((mem, len)) = defer_lock(&obj.stack_alloc).take() {
        let _ = defer_lock(stack_reaper_tx()).send(ReapReq { pthread, mem, len });
        return true;
    }
    false
}

#[inline(always)]
unsafe fn try_exit_if_terminated(obj: *const ThreadObj) {
    if (*obj).terminate_state.load(Ordering::Acquire) == TERM_DELIVERED
        && (*obj)
            .terminate_state
            .compare_exchange(TERM_DELIVERED, TERM_ACKED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    {
        libc::pthread_exit(std::ptr::null_mut());
    }
}

/// A delivered termination signal must interrupt deferred runtime waits.
#[inline(always)]
pub(crate) fn is_current_terminate_requested() -> bool {
    let p = ACT_SLOT.with(|c| c.get());
    !p.is_null() && unsafe { (*p).terminate_state.load(Ordering::Acquire) == TERM_DELIVERED }
}

/// Increment the current thread's termination-deferral nesting depth.
/// Must be paired 1-for-1 with [`defer_terminate_leave`].
#[inline(always)]
pub(crate) fn defer_terminate_enter() {
    let p = ACT_SLOT.with(|c| c.get());
    if !p.is_null() {
        unsafe {
            let d = (*p).defer_terminate.load(Ordering::Relaxed);
            (*p).defer_terminate.store(d.wrapping_add(1), Ordering::Relaxed);
        }
        std::sync::atomic::compiler_fence(Ordering::SeqCst);
    }
}

/// Decrement the current thread's termination-deferral nesting depth, exiting cleanly
/// at the outermost safe point if `TerminateThread` requested termination while deferred.
#[inline(always)]
pub(crate) fn defer_terminate_leave() {
    let p = ACT_SLOT.with(|c| c.get());
    if !p.is_null() {
        std::sync::atomic::compiler_fence(Ordering::SeqCst);
        unsafe {
            let prev = (*p).defer_terminate.load(Ordering::Relaxed);
            let next = prev.saturating_sub(1);
            (*p).defer_terminate.store(next, Ordering::Relaxed);
            std::sync::atomic::compiler_fence(Ordering::SeqCst);
            if next == 0 {
                try_exit_if_terminated(p);
            }
        }
    }
}

/// RAII guard that defers asynchronous `SIGUSR1` termination while a runtime lock
/// or critical section is held. `!Send` by virtue of holding `*const ThreadObj`.
pub(crate) struct TerminateDeferGuard {
    obj: *const ThreadObj,
}

impl TerminateDeferGuard {
    #[inline(always)]
    pub(crate) fn enter() -> Self {
        let p = ACT_SLOT.with(|c| c.get());
        if !p.is_null() {
            unsafe {
                let d = (*p).defer_terminate.load(Ordering::Relaxed);
                (*p).defer_terminate.store(d.wrapping_add(1), Ordering::Relaxed);
            }
            std::sync::atomic::compiler_fence(Ordering::SeqCst);
        }
        TerminateDeferGuard { obj: p }
    }
}

impl Drop for TerminateDeferGuard {
    #[inline(always)]
    fn drop(&mut self) {
        let p = self.obj;
        if !p.is_null() {
            std::sync::atomic::compiler_fence(Ordering::SeqCst);
            unsafe {
                let prev = (*p).defer_terminate.load(Ordering::Relaxed);
                let next = prev.saturating_sub(1);
                (*p).defer_terminate.store(next, Ordering::Relaxed);
                std::sync::atomic::compiler_fence(Ordering::SeqCst);
                if next == 0 && !ACT_SLOT.with(|c| c.get()).is_null() {
                    try_exit_if_terminated(p);
                }
            }
        }
    }
}

/// Wraps a lock guard so `TerminateDeferGuard` is entered BEFORE acquiring the lock
/// and dropped AFTER the lock guard unlocks (struct fields drop in declaration order).
pub(crate) struct DeferLockGuard<G> {
    guard: G,
    _defer: TerminateDeferGuard,
}

impl<G: Deref> Deref for DeferLockGuard<G> {
    type Target = G::Target;
    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        &*self.guard
    }
}

impl<G: DerefMut> DerefMut for DeferLockGuard<G> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut *self.guard
    }
}

#[inline]
pub(crate) fn defer_lock<T>(m: &Mutex<T>) -> DeferLockGuard<MutexGuard<'_, T>> {
    let _defer = TerminateDeferGuard::enter();
    let guard = m.lock().unwrap_or_else(|e| e.into_inner());
    DeferLockGuard { guard, _defer }
}

#[inline]
pub(crate) fn defer_read<T>(rw: &RwLock<T>) -> DeferLockGuard<RwLockReadGuard<'_, T>> {
    let _defer = TerminateDeferGuard::enter();
    let guard = rw.read().unwrap_or_else(|e| e.into_inner());
    DeferLockGuard { guard, _defer }
}

#[inline]
pub(crate) fn defer_write<T>(rw: &RwLock<T>) -> DeferLockGuard<RwLockWriteGuard<'_, T>> {
    let _defer = TerminateDeferGuard::enter();
    let guard = rw.write().unwrap_or_else(|e| e.into_inner());
    DeferLockGuard { guard, _defer }
}

extern "C" fn sigusr1_terminate_handler(_sig: libc::c_int) {
    // Async-signal-safe: reads only thread-local Cell pointer and atomics, zero mutexes.
    // While inside a runtime critical section (`defer_terminate > 0`), return without
    // calling `pthread_exit` (interrupting blocking syscalls with EINTR) so the thread
    // exits cleanly once all internal locks have been released.
    let p = ACT_SLOT.with(|c| c.get());
    if !p.is_null() {
        unsafe {
            let _ = (*p).terminate_state.compare_exchange(
                TERM_REQUESTED, TERM_DELIVERED, Ordering::AcqRel, Ordering::Acquire,
            );
            if (*p).defer_terminate.load(Ordering::Relaxed) == 0 {
                try_exit_if_terminated(p);
            }
        }
    }
}

fn install_terminate_signal_handler() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = sigusr1_terminate_handler as *const () as usize;
        sa.sa_flags = 0; // Do not set SA_RESTART so blocking syscalls are interrupted immediately.
        libc::sigemptyset(&mut sa.sa_mask);
        libc::sigaction(libc::SIGUSR1, &sa, std::ptr::null_mut());
    });
}

/// Terminate `obj` with `code`, matching Windows `TerminateThread` semantics:
/// - Already-exited threads succeed without altering their exit code.
/// - Self-termination records `code`, signals waiters, skips `DLL_THREAD_DETACH`, and exits.
/// - `CREATE_SUSPENDED` threads abort before running their guest entry point.
/// - Live other threads are interrupted via `SIGUSR1` -> `pthread_exit` (deferred cleanly
///   past any held runtime locks), signaled with `code`, and their custom mmap stack is
///   safely reclaimed after `pthread_join`.
pub fn terminate_thread(obj: &Arc<ThreadObj>, code: u32) -> bool {
    if obj.exit_code().is_some() {
        return true;
    }
    if obj.is_current_thread(obj.mach_port()) {
        ACT_SLOT.with(|c| c.set(std::ptr::null()));
        obj.mark_exiting();
        let t = teb::current_raw();
        let pthread = unsafe { libc::pthread_self() as usize };
        obj.pthread.store(0, Ordering::Release);
        crate::user32::message::retire_terminated_queue(obj.tid.load(Ordering::Acquire) as u32);
        publish_thread_exit(obj, code);
        obj.teb.store(0, Ordering::Relaxed);
        // Push retired CPU sample BEFORE removing `obj` from `THREADS` so a concurrent
        // `all_threads()` followed by `take_retired_thread_samples()` can never miss the thread.
        record_retired_thread_sample(obj, true);
        defer_lock(&THREADS).retain(|o| !Arc::ptr_eq(o, obj));
        CURRENT.with(|c| *c.borrow_mut() = None);
        unsafe {
            teb::uninstall();
            if !t.is_null() {
                teb::free_teb(t);
            }
        }
        enqueue_stack_reap_for(obj, pthread);
        unsafe { libc::pthread_exit(std::ptr::null_mut()) }
    }

    install_terminate_signal_handler();
    let (was_starting, pthread) = {
        let mut s = defer_lock(&obj.suspend);
        if s.phase == ThreadPhase::Exiting {
            return true;
        }
        let _ = obj.terminate_state.compare_exchange(
            TERM_NONE,
            TERM_REQUESTED,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        if s.phase == ThreadPhase::Starting {
            let _ = obj.exit_time.compare_exchange(
                0,
                crate::types::now_filetime(),
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            s.count = 0;
            s.phase = ThreadPhase::Exiting;
            obj.resume_cv.notify_all();
            (true, 0usize)
        } else {
            if s.mach_port != 0 {
                obj.snapshot_times_from_port(s.mach_port);
            }
            #[cfg(target_vendor = "apple")]
            if s.kernel_suspended && s.mach_port != 0 {
                let _ = sched::thread_resume_port(s.mach_port);
                s.kernel_suspended = false;
            }
            s.count = 0;
            s.self_suspended = false;
            obj.resume_cv.notify_all();
            (false, obj.pthread.load(Ordering::Acquire))
        }
    };

    if !was_starting {
        if pthread == 0 {
            if obj.exit_code().is_none()
                && obj
                    .terminate_state
                    .compare_exchange(TERM_REQUESTED, TERM_NONE, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                return false;
            }
        } else {
            let kill_rc = unsafe { libc::pthread_kill(pthread as libc::pthread_t, libc::SIGUSR1) };
            let mut confirmed = if kill_rc == libc::ESRCH {
                true
            } else if kill_rc == 0 {
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
                let mut last_signal = std::time::Instant::now();
                while obj.terminate_state.load(Ordering::Acquire) != TERM_ACKED
                    && obj.exit_code().is_none()
                    && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(std::time::Duration::from_micros(200));
                    if last_signal.elapsed() >= std::time::Duration::from_millis(2) {
                        let rc = unsafe { libc::pthread_kill(pthread as libc::pthread_t, libc::SIGUSR1) };
                        if rc == libc::ESRCH {
                            break;
                        }
                        last_signal = std::time::Instant::now();
                    }
                }
                obj.terminate_state.load(Ordering::Acquire) == TERM_ACKED
                    || obj.exit_code().is_some()
                    || unsafe { libc::pthread_kill(pthread as libc::pthread_t, 0) } == libc::ESRCH
            } else {
                false
            };
            if !confirmed {
                // Atomically cancel only if the target did not just commit to exiting.
                if obj.terminate_state.fetch_update(Ordering::AcqRel, Ordering::Acquire, |s| {
                    matches!(s, TERM_REQUESTED | TERM_DELIVERED).then_some(TERM_NONE)
                }) != Err(TERM_ACKED) && obj.exit_code().is_none() {
                    // Do not publish an exit code or signal waiters when the target thread
                    // has not confirmed termination (e.g. SIGUSR1 blocked or signal delivery
                    // failed) — otherwise callers waiting on the handle could free resources
                    // still in use by the running thread.
                    log::warn!(
                        "TerminateThread: target thread did not confirm termination (pthread_kill rc={kill_rc})"
                    );
                    return false;
                }
                confirmed = true;
            }
            let _ = confirmed;
        }
    }

    obj.mark_exiting();
    if !was_starting && obj.terminate_state.load(Ordering::Acquire) == TERM_ACKED {
        crate::user32::message::retire_terminated_queue(obj.tid.load(Ordering::Acquire) as u32);
    }
    publish_thread_exit(obj, code);
    record_retired_thread_sample(obj, false);
    defer_lock(&THREADS).retain(|o| !Arc::ptr_eq(o, obj));
    if !was_starting && obj.terminate_state.load(Ordering::Acquire) == TERM_ACKED {
        let p = obj.pthread.swap(0, Ordering::AcqRel);
        enqueue_stack_reap_for(obj, p);
    }
    true
}

/// Fast, allocation-free entry into a tracked thread activity. Returns previous `(kind, start_ns, arg)`.
#[inline(always)]
pub fn enter_activity(kind: u8, start_ns: u64, arg: u64) -> (u8, u64, u64) {
    let p = ACT_SLOT.with(|c| c.get());
    if p.is_null() {
        return (0, 0, 0);
    }
    unsafe {
        let t = &*p;
        if t.pending_qos.load(Ordering::Relaxed) {
            sched::flush_pending_qos_for(t);
        }
        let pk = t.act_kind.load(Ordering::Relaxed);
        let ps = t.act_start_ns.load(Ordering::Relaxed);
        let pa = t.act_arg.load(Ordering::Relaxed);
        t.act_start_ns.store(start_ns, Ordering::Relaxed);
        t.act_arg.store(arg, Ordering::Relaxed);
        t.act_kind.store(kind, Ordering::Release);
        (pk, ps, pa)
    }
}

/// Fast, allocation-free exit from a tracked thread activity.
#[inline(always)]
pub fn leave_activity(prev: (u8, u64, u64)) {
    let p = ACT_SLOT.with(|c| c.get());
    if p.is_null() {
        return;
    }
    unsafe {
        let t = &*p;
        t.act_start_ns.store(prev.1, Ordering::Relaxed);
        t.act_arg.store(prev.2, Ordering::Relaxed);
        t.act_kind.store(prev.0, Ordering::Release);
    }
}

pub fn current_thread_object() -> Option<Arc<ThreadObj>> {
    CURRENT.with(|c| c.borrow().clone())
}

/// Return the current thread's `ThreadObj`, lazily attaching a lightweight
/// `ThreadObj` for host/test threads that did not enter via [`spawn`].
/// This guarantees issuing-thread APC queues (`ReadFileEx`, `WriteFileEx`,
/// `ReadDirectoryChangesW`) work on every thread, including the initial thread.
pub fn ensure_current_thread_object() -> Arc<ThreadObj> {
    if let Some(obj) = current_thread_object() {
        return obj;
    }
    let obj = ThreadObj::new(false, false);
    let teb_ptr = teb::current();
    let tid = teb::thread_id();
    obj.tid.store(tid as usize, Ordering::Relaxed);
    obj.teb.store(teb_ptr as usize, Ordering::Relaxed);
    obj.pthread.store(unsafe { libc::pthread_self() as usize }, Ordering::Relaxed);
    {
        let mut s = defer_lock(&obj.suspend);
        s.phase = ThreadPhase::Live;
        #[cfg(target_vendor = "apple")]
        {
            s.mach_port = sched::current_port();
            obj.host_tid.store(sched::current_host_tid(), Ordering::Release);
        }
    }
    install_current_thread_context(Some(obj.clone()));
    obj
}

pub fn find_by_tid(tid: u32) -> Option<Arc<ThreadObj>> {
    defer_lock(&THREADS).iter().find(|t| t.tid.load(Ordering::Relaxed) as u32 == tid).cloned()
}

/// Snapshot of all live Windows thread objects.
pub fn all_threads() -> Vec<Arc<ThreadObj>> {
    defer_lock(&THREADS).clone()
}

/// Terminal CPU sample recorded for a Windows thread right before it leaves `THREADS`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetiredThreadCpuSample {
    pub tid: u32,
    pub name: String,
    pub start_address: usize,
    pub kernel_100ns: u64,
    pub user_100ns: u64,
}

static RETIRED_SAMPLES_ENABLED: AtomicBool = AtomicBool::new(false);
static RETIRED_SAMPLES: Mutex<Vec<RetiredThreadCpuSample>> = Mutex::new(Vec::new());

/// Opt in to preserving terminal CPU samples for exiting Windows threads (used by
/// per-frame profilers so threads that exit between Presents are not dropped).
pub fn enable_retired_thread_samples() {
    RETIRED_SAMPLES_ENABLED.store(true, Ordering::Release);
}

/// Drain terminal CPU samples for Windows threads that exited since the last call.
pub fn take_retired_thread_samples() -> Vec<RetiredThreadCpuSample> {
    if !RETIRED_SAMPLES_ENABLED.load(Ordering::Acquire) {
        return Vec::new();
    }
    std::mem::take(&mut *defer_lock(&RETIRED_SAMPLES))
}

fn record_retired_thread_sample(obj: &ThreadObj, is_current: bool) {
    if !RETIRED_SAMPLES_ENABLED.load(Ordering::Acquire) {
        return;
    }
    let tid = obj.tid.load(Ordering::Relaxed) as u32;
    if tid == 0 {
        return;
    }
    let (_, _, mut k, mut u) = obj.times_100ns();
    #[cfg(target_vendor = "apple")]
    if is_current {
        if let Some((ck, cu)) = sched::thread_cpu_times_100ns(sched::current_port()) {
            k = k.max(ck);
            u = u.max(cu);
        }
    }
    #[cfg(not(target_vendor = "apple"))]
    let _ = is_current;
    let name = obj.name.lock().map(|g| g.clone()).unwrap_or_default();
    let start_address = obj.start_address.load(Ordering::Relaxed);
    let mut retired = defer_lock(&RETIRED_SAMPLES);
    if retired.len() < 16_384 {
        retired.push(RetiredThreadCpuSample {
            tid,
            name,
            start_address,
            kernel_100ns: k,
            user_100ns: u,
        });
    }
}

/// All live TEBs (the loader extends static TLS of every thread when a DLL
/// with a TLS directory is loaded at runtime).
pub fn all_tebs() -> Vec<*mut u8> {
    defer_lock(&THREADS)
        .iter()
        .map(|t| t.teb.load(Ordering::Relaxed) as *mut u8)
        .filter(|t| !t.is_null())
        .collect()
}

/// Default stack size for new threads (from the exe's SizeOfStackReserve).
pub static DEFAULT_STACK_SIZE: AtomicUsize = AtomicUsize::new(1 << 20);

/// Per-thread host setup hook (the loader installs its sigaltstack here).
pub static THREAD_START_HOOK: OnceLock<fn()> = OnceLock::new();

struct StartInfo {
    obj: Arc<ThreadObj>,
    body: Box<dyn FnOnce() -> u32 + Send>,
    stack_lo: usize,
    stack_hi: usize,
    is_initial: bool,
}

/// Set in forked difftest children (single-threaded after `fork`): [`spawn`] fails with
/// `EAGAIN` and starts nothing, so `CreateThread` / `_beginthreadex` return failure
/// identically for the guest and lifted runs and no thread outlives the run that made it.
pub static NO_SPAWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// Keep the bottom of the mapping separate from the usable pthread stack.
// This is one 16 KiB page on Apple Silicon, including for a 4 KiB guest.
const STACK_GUARD_SIZE: usize = 0x4000;

/// Re-arm the fixed guard owned by this thread. An adopted pthread, a
/// fiber, or a redirected guest TEB has no matching owned guard. Never
/// derive the address passed to mprotect from guest-controlled fields.
pub(crate) fn restore_current_stack_guard() -> bool {
    let Some(obj) = current_thread_object() else { return false };
    let t = teb::current_raw();
    if t.is_null() || obj.teb.load(Ordering::Acquire) != t as usize {
        return false;
    }
    let allocation = defer_lock(&obj.stack_alloc);
    let Some((base, total)) = *allocation else { return false };
    let low = base + STACK_GUARD_SIZE;
    let high = base + total;
    unsafe {
        if obj.pthread.load(Ordering::Acquire) != libc::pthread_self() as usize
            || teb::field::<usize>(t, teb::off::STACK_BASE) != high
            || teb::field::<usize>(t, teb::off::STACK_LIMIT) != low
            || teb::field::<usize>(t, teb::off::DEALLOCATION_STACK) != low
        {
            return false;
        }
        libc::mprotect(base as *mut c_void, STACK_GUARD_SIZE, libc::PROT_NONE) == 0
    }
}

/// Create a host thread that runs Windows code. `body` runs after the TEB and
/// static TLS are set up (and after DLL_THREAD_ATTACH unless `is_initial`).
pub fn spawn(
    body: Box<dyn FnOnce() -> u32 + Send>,
    stack_size: usize,
    suspended: bool,
    is_initial: bool,
) -> std::io::Result<Arc<ThreadObj>> {
    spawn_with_start_address(body, stack_size, suspended, is_initial, 0)
}

/// Like [`spawn`], publishing `start_address` on the `ThreadObj` BEFORE `pthread_create`
/// so `NtQueryInformationThread(ThreadQuerySetWin32StartAddress)` sees the entry address
/// immediately from `DLL_THREAD_ATTACH` and the thread's own entry function.
pub fn spawn_with_start_address(
    body: Box<dyn FnOnce() -> u32 + Send>,
    stack_size: usize,
    suspended: bool,
    is_initial: bool,
    start_address: usize,
) -> std::io::Result<Arc<ThreadObj>> {
    if NO_SPAWN.load(Ordering::Relaxed) {
        return Err(std::io::Error::from_raw_os_error(libc::EAGAIN));
    }
    let page = 0x4000usize;
    let size = ((stack_size.max(8 * 1024 * 1024)) + page - 1) & !(page - 1);
    let guard = STACK_GUARD_SIZE;
    let total = size + guard;
    unsafe {
        let mem = libc::mmap(
            std::ptr::null_mut(),
            total,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        );
        if mem == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error());
        }
        libc::mprotect(mem, guard, libc::PROT_NONE);
        let lo = mem as usize + guard;
        let hi = lo + size;
        let obj = ThreadObj::new(suspended, is_initial);
        let tid = teb::alloc_tid();
        obj.tid.store(tid as usize, Ordering::Relaxed);
        if crate::wait_trace::enabled() {
            crate::wait_trace::register_obj_meta(obj.obj_id, crate::wait_trace::ObjMeta::Thread(tid));
        }
        if is_initial {
            INITIAL_TID.store(tid, Ordering::Release);
        }
        obj.start_address.store(start_address, Ordering::Release);
        *defer_lock(&obj.stack_alloc) = Some((mem as usize, total));
        defer_lock(&THREADS).push(obj.clone());
        let info = Box::new(StartInfo {
            obj: obj.clone(),
            body,
            stack_lo: lo,
            stack_hi: hi,
            is_initial,
        });
        let info_ptr = Box::into_raw(info);
        let mut attr: libc::pthread_attr_t = std::mem::zeroed();
        libc::pthread_attr_init(&mut attr);
        pthread_attr_setstack(&mut attr, lo as *mut c_void, size);
        // Keep joinable so the stack reaper can `pthread_join` and safely `munmap`
        // the custom mmap stack after the thread has completely exited.
        libc::pthread_attr_setdetachstate(&mut attr, libc::PTHREAD_CREATE_JOINABLE);
        sched::configure_attr_qos(&mut attr, 0, is_initial);
        let mut th: libc::pthread_t = std::mem::zeroed();
        let rc = libc::pthread_create(&mut th, &attr, thread_main, info_ptr as *mut c_void);
        libc::pthread_attr_destroy(&mut attr);
        if rc != 0 {
            drop(Box::from_raw(info_ptr));
            let _ = defer_lock(&obj.stack_alloc).take();
            libc::munmap(mem, total);
            defer_lock(&THREADS).retain(|o| !Arc::ptr_eq(o, &obj));
            obj.mark_exiting();
            return Err(std::io::Error::from_raw_os_error(rc));
        }
        {
            let s = defer_lock(&obj.suspend);
            if s.phase != ThreadPhase::Exiting {
                obj.pthread.store(th as usize, Ordering::Release);
            }
        }
        Ok(obj)
    }
}

extern "C" fn thread_main(arg: *mut c_void) -> *mut c_void {
    let info = unsafe { Box::from_raw(arg as *mut StartInfo) };
    // Ensure SIGUSR1 is unblocked on every spawned guest thread so TerminateThread
    // does not inherit a blocked signal mask from an embedding host process.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGUSR1);
        libc::pthread_sigmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut());
    }
    if let Some(h) = THREAD_START_HOOK.get() {
        h();
    }
    let obj = info.obj.clone();
    {
        let s = defer_lock(&obj.suspend);
        if s.phase != ThreadPhase::Exiting {
            obj.pthread.store(unsafe { libc::pthread_self() } as usize, Ordering::Release);
        }
    }
    struct ExitGuard(Arc<ThreadObj>);
    impl Drop for ExitGuard {
        fn drop(&mut self) {
            self.0.mark_exiting();
            self.0.pthread.store(0, Ordering::Release);
            let p = unsafe { libc::pthread_self() as usize };
            enqueue_stack_reap_for(&self.0, p);
        }
    }
    let _exit_guard = ExitGuard(obj.clone());
    let t = unsafe { teb::init_thread(info.stack_hi, info.stack_lo, obj.tid.load(Ordering::Relaxed) as u32) };
    obj.teb.store(t as usize, Ordering::Relaxed);
    ACT_SLOT.with(|c| c.set(&*obj as *const ThreadObj));
    CURRENT.with(|c| *c.borrow_mut() = Some(obj.clone()));
    if !obj.wait_resumed() {
        ACT_SLOT.with(|c| c.set(std::ptr::null()));
        CURRENT.with(|c| *c.borrow_mut() = None);
        // The terminating caller may not have removed us from THREADS
        // yet. Finish any in-flight TLS slot initialization before free.
        {
            let _threads = defer_lock(&THREADS);
            obj.teb.store(0, Ordering::Relaxed);
        }
        unsafe {
            teb::uninstall();
            if !t.is_null() {
                teb::free_teb(t);
            }
        }
        return std::ptr::null_mut();
    }
    obj.pending_qos.store(false, Ordering::Release);
    sched::apply_self_qos(obj.priority.load(Ordering::Acquire));
    sched::clear_qos_override(&obj);
    let aff = obj.affinity_mask.load(Ordering::Relaxed);
    if aff != 0 || obj.selected_cpu_sets.load(Ordering::Acquire) != 0
        || crate::kernel32::sysinfo::default_cpu_sets() != 0 || obj.ideal_processor.load(Ordering::Acquire) < 64
    {
        let pm = crate::kernel32::process::current_process_affinity_mask();
        sched::apply_affinity_mask(&obj, aff, pm);
    }
    if let Some(l) = crate::try_loader() {
        l.thread_attach(t, info.is_initial);
    }
    let code = (info.body)();
    finish_current_thread(code);
    std::ptr::null_mut()
}

/// Thread teardown: FLS callbacks, DLL_THREAD_DETACH, signal waiters, release
/// the borrowed TSD slots, and schedule custom stack reclamation.
pub fn finish_current_thread(code: u32) {
    crate::user32::misc::forget_thread_hotkeys(teb::thread_id());
    crate::kernel32::process::clear_current_thread_execution_state();
    ACT_SLOT.with(|c| c.set(std::ptr::null()));
    let obj = current_thread_object();
    if let Some(ref obj) = obj {
        obj.mark_exiting();
    }
    run_fls_callbacks();
    // Release inherited Shell, OLE and error references while guest TLS,
    // the TEB, and modules containing IUnknown::Release are still live.
    unsafe {
        crate::misc::shdocvw::clear_thread_desktops();
        crate::misc::imm32::clear_thread_state();
        crate::misc::shcore::clear_thread_state();
        crate::misc::ole32::clear_thread_state();
    }
    let t = teb::current_raw();
    if !t.is_null() && !obj.as_ref().is_some_and(|worker| {
        worker.dll_detach_started.swap(true, Ordering::AcqRel)
    }) {
        if let Some(l) = crate::try_loader() {
            l.thread_detach(t);
        }
    }
    discard_current_fls();
    // DllMain can still use RPC allocators during DLL_THREAD_DETACH.
    crate::misc::rpcrt4::clear_thread_state();
    // Unlike adopted threads, CreateThread workers have no AdoptGuard.
    // Retire USER state before waiters can observe a signaled thread.
    unsafe { crate::misc::msctf::retire_thread_state(teb::thread_id()) };
    crate::user32::message::detach_queue(teb::thread_id());
    if let Some(ref obj) = obj {
        obj.pthread.store(0, Ordering::Release);
        publish_thread_exit(obj, code);
        obj.teb.store(0, Ordering::Relaxed);
        // Push retired CPU sample BEFORE removing `obj` from `THREADS` so a concurrent
        // `all_threads()` followed by `take_retired_thread_samples()` can never miss the thread.
        record_retired_thread_sample(obj, true);
        defer_lock(&THREADS).retain(|o| !Arc::ptr_eq(o, obj));
    }
    CURRENT.with(|c| *c.borrow_mut() = None);
    unsafe {
        teb::uninstall();
        if !t.is_null() {
            teb::free_teb(t);
        }
    }
    if let Some(ref obj) = obj {
        let pthread = unsafe { libc::pthread_self() as usize };
        enqueue_stack_reap_for(obj, pthread);
    }
}

/// `ExitThread` from Windows code: tear down and exit the host thread.
pub fn exit_current_thread(code: u32) -> ! {
    finish_current_thread(code);
    unsafe { libc::pthread_exit(std::ptr::null_mut()) }
}

#[inline(always)]
pub fn has_pending_apc() -> bool {
    let p = ACT_SLOT.with(|c| c.get());
    if p.is_null() {
        return false;
    }
    unsafe { (*p).has_apc.load(Ordering::Acquire) }
}

thread_local! {
    static ALERT_ONLY: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn take_alert_delivery() -> bool {
    ALERT_ONLY.with(|slot| slot.replace(false))
}

pub fn run_pending_apcs() {
    let mut alerted = false;
    let mut called = false;
    sched::flush_pending_qos();
    if let Some(t) = current_thread_object() {
        loop {
            let next = {
                let mut q = defer_lock(&t.apcs);
                if q.is_empty() {
                    t.has_apc.store(false, Ordering::Release);
                    None
                } else {
                    let item = q.remove(0);
                    if q.is_empty() {
                        t.has_apc.store(false, Ordering::Release);
                    }
                    Some(item)
                }
            };
            match next {
                Some(ApcItem::Alert) => alerted = true,
                Some(ApcItem::Native { func, params }) => {
                    called = true;
                    // A null native routine only wakes the alertable wait.
                    if func != 0 && crate::has_guest_dispatcher()
                        && !crate::is_unregistered_host_text(func)
                        && crate::kernel32::memory::inaccessible(func, 1, false).is_none()
                    {
                        unsafe {
                            crate::call_guest8(func, params[0] as u64, params[1] as u64, params[2] as u64, 0, 0, 0, 0, 0);
                        }
                    }
                }
                Some(ApcItem::User { func, param }) => unsafe {
                    called = true;
                    crate::call_guest8(func as usize, param as u64, 0, 0, 0, 0, 0, 0, 0);
                },
                Some(ApcItem::IoCompletion { func, err_code, bytes, overlapped, flags }) => unsafe {
                    called = true;
                    crate::call_guest8(
                        func,
                        err_code as u64,
                        bytes as u64,
                        overlapped as u64,
                        flags as u64,
                        0,
                        0,
                        0,
                        0,
                    );
                },
                None => break,
            }
        }
    }
    ALERT_ONLY.with(|slot| slot.set(alerted && !called));
}

pub(crate) fn queue_native_apc(t: &ThreadObj, routine: Option<usize>, params: [usize; 3]) {
    {
        let mut q = defer_lock(&t.apcs);
        if let Some(func) = routine {
            q.push(ApcItem::Native { func, params });
        } else if !q.iter().any(|item| matches!(item, ApcItem::Alert)) {
            q.push(ApcItem::Alert);
        }
        t.has_apc.store(true, Ordering::Release);
    }
    handles::notify_thread_apc(t.tid.load(Ordering::Relaxed) as u32);
}

pub fn queue_apc(t: &ThreadObj, f: ApcProc, param: usize) {
    {
        let mut q = defer_lock(&t.apcs);
        q.push(ApcItem::User { func: f, param });
        t.has_apc.store(true, Ordering::Release);
    }
    // `notify_thread_apc` issues a SeqCst fence before checking ALERTABLE_WAITERS,
    // waking ONLY this specific thread if it is in an alertable wait.
    handles::notify_thread_apc(t.tid.load(Ordering::Relaxed) as u32);
}

pub fn queue_io_completion_apc(t: &ThreadObj, func: IoCompletionRoutine, err_code: u32, bytes: u32, overlapped: usize) {
    queue_io_completion_apc_with_flags(t, func as usize, err_code, bytes, overlapped, 0);
}

/// Queue an I/O completion APC carrying an explicit 4th `dwFlags` argument
/// (`LPWSAOVERLAPPED_COMPLETION_ROUTINE(dwError, cbTransferred, lpOverlapped, dwFlags)`).
pub fn queue_io_completion_apc_with_flags(
    t: &ThreadObj,
    func: usize,
    err_code: u32,
    bytes: u32,
    overlapped: usize,
    flags: u32,
) {
    {
        let mut q = defer_lock(&t.apcs);
        q.push(ApcItem::IoCompletion { func, err_code, bytes, overlapped, flags });
        t.has_apc.store(true, Ordering::Release);
    }
    handles::notify_thread_apc(t.tid.load(Ordering::Relaxed) as u32);
}

// ---------------------------------------------------------------------------
// TLS slots (TEB.TlsSlots / TlsExpansionSlots)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum TlsSlot {
    Free,
    Guest,
    Runtime,
}
const TLS_COUNT: usize = teb::TLS_MINIMUM_AVAILABLE + teb::TLS_EXPANSION_SLOTS;
static TLS_BITMAP: Mutex<[TlsSlot; TLS_COUNT]> = Mutex::new([TlsSlot::Free; TLS_COUNT]);

pub const TLS_OUT_OF_INDEXES: u32 = 0xFFFF_FFFF;

pub fn tls_alloc() -> u32 {
    allocate_tls(TlsSlot::Guest, TLS_COUNT)
}

/// Process-lifetime inline TLS index for a builtin. A guest can read or
/// overwrite the value, but cannot free the index and reassign its owner.
pub(crate) struct RuntimeTls(Mutex<Option<u32>>);

impl RuntimeTls {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(None))
    }

    pub(crate) fn index(&self) -> Option<u32> {
        // Adopt foreign threads before taking the lock: attachment can
        // call back into a builtin. Don't cache temporary slot exhaustion.
        teb::current();
        let mut slot = defer_lock(&self.0);
        if slot.is_none() {
            let i = allocate_tls(TlsSlot::Runtime, teb::TLS_MINIMUM_AVAILABLE);
            if i != TLS_OUT_OF_INDEXES {
                *slot = Some(i);
            }
        }
        *slot
    }
}

fn allocate_tls(owner: TlsSlot, limit: usize) -> u32 {
    let current = teb::current();
    let mut b = defer_lock(&TLS_BITMAP);
    match b[..limit].iter().position(|x| *x == TlsSlot::Free) {
        Some(i) => {
            b[i] = owner;
            // Keep the thread list locked until the last slot write. A
            // snapshot of TEB addresses can outlive a terminating worker.
            let threads = defer_lock(&THREADS);
            let live = threads.iter().map(|t| t.teb.load(Ordering::Relaxed) as *mut u8);
            for t in live.filter(|t| !t.is_null()).chain(std::iter::once(current)) {
                unsafe { tls_slot_ptr(t, i as u32, false).map(|p| p.write_unaligned(0)) };
            }
            i as u32
        }
        None => TLS_OUT_OF_INDEXES,
    }
}

pub fn tls_free(i: u32) -> bool {
    let mut b = defer_lock(&TLS_BITMAP);
    match b.get_mut(i as usize) {
        Some(x) if *x == TlsSlot::Guest => {
            *x = TlsSlot::Free;
            true
        }
        _ => false,
    }
}

pub fn tls_valid(i: u32) -> bool {
    defer_lock(&TLS_BITMAP).get(i as usize).is_some_and(|x| *x != TlsSlot::Free)
}

/// Pointer to slot `i` in `teb` (allocating the expansion array if `create`).
pub unsafe fn tls_slot_ptr(t: *mut u8, i: u32, create: bool) -> Option<*mut usize> {
    let i = i as usize;
    if i < teb::TLS_MINIMUM_AVAILABLE {
        return Some(t.add(teb::off::TLS_SLOTS + i * 8) as *mut usize);
    }
    let j = i - teb::TLS_MINIMUM_AVAILABLE;
    if j >= teb::TLS_EXPANSION_SLOTS {
        return None;
    }
    let mut exp: usize = teb::field(t, teb::off::TLS_EXPANSION_SLOTS);
    if exp == 0 {
        if !create {
            return None;
        }
        exp = libc::calloc(teb::TLS_EXPANSION_SLOTS, 8) as usize;
        teb::set_field(t, teb::off::TLS_EXPANSION_SLOTS, exp);
    }
    Some((exp as *mut usize).add(j))
}

// ---------------------------------------------------------------------------
// FLS (fiber-local storage; lock-free slot validity & callback lookup)
// ---------------------------------------------------------------------------

pub type FlsCallback = unsafe extern "win64" fn(*mut c_void);
const MAX_FLS_SLOTS: usize = 4096;
// Protected by the allocator lock. Builtin indices live for the process;
// guest FlsFree must not redirect their cleanup to a replacement callback.
static FLS_RESERVED: Mutex<[bool; MAX_FLS_SLOTS]> = Mutex::new([false; MAX_FLS_SLOTS]);
static FLS_ALLOCATED: [AtomicBool; MAX_FLS_SLOTS] = [const { AtomicBool::new(false) }; MAX_FLS_SLOTS];
static FLS_CALLBACKS: [AtomicUsize; MAX_FLS_SLOTS] = [const { AtomicUsize::new(0) }; MAX_FLS_SLOTS];
pub const FLS_OUT_OF_INDEXES: u32 = 0xFFFF_FFFF;

pub fn fls_alloc(cb: Option<FlsCallback>) -> u32 {
    allocate_fls(cb, false)
}

pub(crate) fn reserve_runtime_fls(cb: FlsCallback) -> Option<u32> {
    crate::register_native_va(cb as usize as u64, cb as usize);
    let index = allocate_fls(Some(cb), true);
    (index != FLS_OUT_OF_INDEXES).then_some(index)
}

fn allocate_fls(cb: Option<FlsCallback>, runtime: bool) -> u32 {
    let mut reserved = defer_lock(&FLS_RESERVED);
    // Wine 12.0-rc2 dlls/ntdll/thread.c, RtlFlsAlloc: index zero is
    // reserved, including when the first callback passed in is NULL.
    for i in 1..MAX_FLS_SLOTS {
        if !FLS_ALLOCATED[i].load(Ordering::Relaxed) {
            reserved[i] = runtime;
            FLS_CALLBACKS[i].store(cb.map_or(0, |f| f as usize), Ordering::Relaxed);
            FLS_ALLOCATED[i].store(true, Ordering::Release);
            return i as u32;
        }
    }
    FLS_OUT_OF_INDEXES
}

pub fn fls_free(i: u32) -> bool {
    let idx = i as usize;
    if idx >= MAX_FLS_SLOTS {
        return false;
    }
    let cb = {
        let reserved = defer_lock(&FLS_RESERVED);
        if reserved[idx] || !FLS_ALLOCATED[idx].load(Ordering::Relaxed) {
            return false;
        }
        let cb = FLS_CALLBACKS[idx].swap(0, Ordering::Relaxed);
        FLS_ALLOCATED[idx].store(false, Ordering::Release);
        cb
    };
    // Windows calls the callback for the current thread's value (all threads, really).
    let v = fls_get(i);
    fls_set(i, 0);
    if cb != 0 && v != 0 {
        unsafe {
            crate::call_guest8(cb, v as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
    true
}

#[inline]
pub fn fls_valid(i: u32) -> bool {
    FLS_ALLOCATED.get(i as usize).is_some_and(|a| a.load(Ordering::Acquire))
}

pub fn fls_get(i: u32) -> usize {
    FLS.with(|f| f.borrow().get(i as usize).copied().unwrap_or(0))
}

pub fn fls_set(i: u32, v: usize) {
    FLS.with(|f| {
        let mut f = f.borrow_mut();
        if f.len() <= i as usize {
            f.resize(i as usize + 1, 0);
        }
        f[i as usize] = v;
    });
    crate::ntdll::teardown::mirror_fls(i as usize, v);
}

pub(crate) fn discard_current_fls() {
    FLS.with(|f| *f.borrow_mut() = Vec::new());
    crate::ntdll::teardown::clear_fls_view(true);
}

pub(crate) fn run_fls_callbacks() {
    crate::ntdll::teardown::clear_fls_view(false);
    let vals: Vec<usize> = FLS.with(|f| std::mem::take(&mut *f.borrow_mut()));
    for (i, v) in vals.into_iter().enumerate() {
        if v == 0 || i >= MAX_FLS_SLOTS {
            continue;
        }
        if FLS_ALLOCATED[i].load(Ordering::Acquire) {
            let cb = FLS_CALLBACKS[i].load(Ordering::Acquire);
            if cb != 0 {
                unsafe {
                    crate::call_guest8(cb, v as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

extern "C" {
    // Not bound by the libc crate for apple targets.
    fn pthread_attr_setstack(attr: *mut libc::pthread_attr_t, addr: *mut c_void, size: usize) -> libc::c_int;
}

// ---------------------------------------------------------------------------
// Host scheduling (SetThreadPriority, audio realtime promotion)
// ---------------------------------------------------------------------------

/// Mach scheduling of host threads. Win32 priorities map to
/// `THREAD_PRECEDENCE_POLICY` importance (relative to the task's base
/// priority); a realtime thread (the WASAPI render client's thread) gets
/// `THREAD_TIME_CONSTRAINT_POLICY`. Only plain mach/pthread calls (no TSD
/// slots 6/11/12, no CoreFoundation), so this is safe on Win32 threads.
pub mod sched {
    use super::ThreadObj;
    use std::sync::atomic::Ordering;

    const THREAD_TIME_CONSTRAINT_POLICY: i32 = 2;
    const THREAD_TIME_CONSTRAINT_POLICY_COUNT: u32 = 4;
    const THREAD_PRECEDENCE_POLICY: i32 = 3;
    const THREAD_PRECEDENCE_POLICY_COUNT: u32 = 1;
    #[cfg(target_os = "macos")]
    const THREAD_AFFINITY_POLICY: i32 = 4;
    #[cfg(target_os = "macos")]
    const THREAD_AFFINITY_POLICY_COUNT: u32 = 1;
    #[cfg(target_os = "macos")]
    const THREAD_AFFINITY_TAG_NULL: i32 = 0;

    /// `thread_time_constraint_policy_data_t` (all times in mach absolute units).
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct TimeConstraint {
        pub period: u32,
        pub computation: u32,
        pub constraint: u32,
        pub preemptible: i32,
    }

    #[repr(C)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }

    extern "C" {
        fn pthread_mach_thread_np(t: libc::pthread_t) -> u32;
        #[cfg(target_vendor = "apple")]
        fn pthread_threadid_np(t: libc::pthread_t, thread_id: *mut u64) -> libc::c_int;
        fn thread_policy_set(thread: u32, flavor: i32, info: *const i32, count: u32) -> i32;
        fn thread_policy_get(thread: u32, flavor: i32, info: *mut i32, count: *mut u32, get_default: *mut u32) -> i32;
        fn mach_timebase_info(info: *mut Timebase) -> i32;
        #[cfg(target_vendor = "apple")]
        fn thread_suspend(target_act: u32) -> i32;
        #[cfg(target_vendor = "apple")]
        fn thread_resume(target_act: u32) -> i32;
        #[cfg(target_vendor = "apple")]
        fn pthread_attr_set_qos_class_np(
            attr: *mut libc::pthread_attr_t,
            qos_class: libc::qos_class_t,
            relative_priority: libc::c_int,
        ) -> libc::c_int;
        #[cfg(target_vendor = "apple")]
        fn pthread_get_qos_class_np(
            pthread: libc::pthread_t,
            qos_class: *mut libc::qos_class_t,
            relative_priority: *mut libc::c_int,
        ) -> libc::c_int;
        #[cfg(target_vendor = "apple")]
        fn pthread_override_qos_class_start_np(
            pthread: libc::pthread_t,
            qos_class: libc::qos_class_t,
            relative_priority: libc::c_int,
        ) -> *mut std::ffi::c_void;
        #[cfg(target_vendor = "apple")]
        fn pthread_override_qos_class_end_np(override_obj: *mut std::ffi::c_void) -> libc::c_int;
    }

    #[cfg(target_vendor = "apple")]
    pub(super) fn thread_suspend_port(port: u32) -> i32 {
        unsafe { thread_suspend(port) }
    }

    #[cfg(target_vendor = "apple")]
    pub(super) fn thread_resume_port(port: u32) -> i32 {
        unsafe { thread_resume(port) }
    }

    fn cached_timebase() -> (u32, u32) {
        static TB: std::sync::OnceLock<(u32, u32)> = std::sync::OnceLock::new();
        *TB.get_or_init(|| {
            let mut tb = Timebase { numer: 0, denom: 0 };
            unsafe { mach_timebase_info(&mut tb) };
            (tb.numer, tb.denom)
        })
    }

    fn thread_priority_disabled() -> bool {
        static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *OFF.get_or_init(|| {
            let val = std::env::var("PORT_THREAD_PRIORITY")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .or_else(|| {
                    std::env::var("AW2_THREAD_PRIORITY")
                        .ok()
                        .filter(|v| !v.trim().is_empty())
                });
            val.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off"))
        })
    }

    #[cfg(target_vendor = "apple")]
    fn ios_normal_qos_initiated() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| {
            cfg!(target_os = "ios")
                && std::env::var("PORT_IOS_NORMAL_QOS")
                    .is_ok_and(|v| v.eq_ignore_ascii_case("initiated"))
        })
    }

    /// Nanoseconds -> mach absolute time units (1:1 under Rosetta, 125/3 ns
    /// per tick on native Apple silicon).
    pub fn ns_to_abs(ns: u64) -> u32 {
        let (numer, denom) = cached_timebase();
        if numer == 0 || denom == 0 {
            return ns.min(u32::MAX as u64) as u32;
        }
        (ns as u128 * denom as u128 / numer as u128).min(u32::MAX as u128) as u32
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct MachTimeValue {
        seconds: i32,
        microseconds: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct MachThreadBasicInfo {
        user_time: MachTimeValue,
        system_time: MachTimeValue,
        cpu_usage: i32,
        policy: i32,
        run_state: i32,
        flags: i32,
        suspend_count: i32,
        sleep_time: i32,
    }

    /// Query Mach `THREAD_BASIC_INFO` for `port`, returning `Some((kernel_100ns, user_100ns))`.
    pub fn thread_cpu_times_100ns(port: u32) -> Option<(u64, u64)> {
        if port == 0 {
            return None;
        }
        const THREAD_BASIC_INFO: i32 = 3;
        extern "C" {
            fn thread_info(target_act: u32, flavor: i32, thread_info_out: *mut i32, count: *mut u32) -> i32;
        }
        let mut info = MachThreadBasicInfo::default();
        let mut count = (std::mem::size_of::<MachThreadBasicInfo>() / std::mem::size_of::<u32>()) as u32;
        let kr = unsafe {
            thread_info(port, THREAD_BASIC_INFO, &mut info as *mut _ as *mut i32, &mut count)
        };
        if kr != 0 {
            return None;
        }
        let user = (info.user_time.seconds.max(0) as u64)
            .saturating_mul(10_000_000)
            .saturating_add((info.user_time.microseconds.max(0) as u64).saturating_mul(10));
        let kernel = (info.system_time.seconds.max(0) as u64)
            .saturating_mul(10_000_000)
            .saturating_add((info.system_time.microseconds.max(0) as u64).saturating_mul(10));
        Some((kernel, user))
    }

    /// Mach thread port of the current thread (no reference to release).
    pub fn current_port() -> u32 {
        unsafe { pthread_mach_thread_np(libc::pthread_self()) }
    }

    /// Stable 64-bit Darwin thread ID (`pthread_threadid_np`) of the current thread.
    pub fn current_host_tid() -> u64 {
        #[cfg(target_vendor = "apple")]
        {
            let mut tid = 0u64;
            unsafe {
                let _ = pthread_threadid_np(0 as libc::pthread_t, &mut tid);
            }
            tid
        }
        #[cfg(not(target_vendor = "apple"))]
        {
            0
        }
    }

    /// Mach port of a Win32 thread object (`None` if it has no host pthread yet).
    pub fn port_of(t: &ThreadObj) -> Option<u32> {
        let cur = super::current_thread_object();
        if cur.is_some_and(|c| std::ptr::eq(&*c, t)) {
            return Some(current_port());
        }
        {
            let s = super::defer_lock(&t.suspend);
            if s.phase == super::ThreadPhase::Exiting {
                return None;
            }
            if s.mach_port != 0 {
                return Some(s.mach_port);
            }
        }
        // Detached pthreads free their struct on exit.
        if t.exit_code().is_some() {
            return None;
        }
        match t.pthread.load(Ordering::Relaxed) {
            0 => None,
            p => Some(unsafe { pthread_mach_thread_np(p as libc::pthread_t) }),
        }
    }

    /// Precedence importance for a Win32 thread priority (IDLE -15 ..
    /// TIME_CRITICAL 15). The kernel clamps the result to the user range.
    pub fn importance_for(prio: i32) -> i32 {
        match prio {
            i32::MIN..=-15 => -16,     // THREAD_PRIORITY_IDLE
            -14..=-2 => -6,            // LOWEST (and IDLE+n)
            -1 => -3,                  // BELOW_NORMAL
            0 => 0,                    // NORMAL
            1 => 3,                    // ABOVE_NORMAL
            2..=14 => 6,               // HIGHEST
            15.. => 15,                // TIME_CRITICAL
        }
    }

    pub fn set_importance(port: u32, importance: i32) -> Result<(), i32> {
        let kr = unsafe { thread_policy_set(port, THREAD_PRECEDENCE_POLICY, &importance, THREAD_PRECEDENCE_POLICY_COUNT) };
        if kr == 0 { Ok(()) } else { Err(kr) }
    }

    pub fn importance(port: u32) -> Option<i32> {
        let mut v = 0i32;
        let mut n = THREAD_PRECEDENCE_POLICY_COUNT;
        let mut def = 0u32;
        let kr = unsafe { thread_policy_get(port, THREAD_PRECEDENCE_POLICY, &mut v, &mut n, &mut def) };
        (kr == 0).then_some(v)
    }

    #[cfg(target_vendor = "apple")]
    pub(crate) fn qos_for_thread_priority(
        prio: i32,
        is_initial: bool,
    ) -> (libc::qos_class_t, libc::c_int) {
        let normal_initiated = ios_normal_qos_initiated();
        match prio {
            i32::MIN..=-15 => (libc::qos_class_t::QOS_CLASS_BACKGROUND, 0),
            -14..=-2 => (libc::qos_class_t::QOS_CLASS_UTILITY, 0),
            // Keep `THREAD_PRIORITY_BELOW_NORMAL` (`-1`) P-core-eligible inside
            // `QOS_CLASS_USER_INITIATED` (at lower relative priority than `NORMAL`
            // workers) rather than `QOS_CLASS_UTILITY`: XNU restricts `UTILITY`
            // below `QOS_CLASS_DEFAULT` and onto E-cores, and Win32 CV/event waits
            // do not propagate QoS across `__ulock_wait`, causing 75–170 ms
            // priority-inversion stalls when interactive threads wait on `-1` workers.
            -1 => (libc::qos_class_t::QOS_CLASS_USER_INITIATED, -4),
            0 if is_initial && !normal_initiated => {
                (libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, -1)
            }
            0 => (libc::qos_class_t::QOS_CLASS_USER_INITIATED, 0),
            1 => (libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, -1),
            2.. => (libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0),
        }
    }

    #[cfg(all(test, target_vendor = "apple"))]
    pub(crate) fn qos_for_win_priority(prio: i32) -> (libc::qos_class_t, libc::c_int) {
        qos_for_thread_priority(prio, false)
    }

    #[cfg(target_vendor = "apple")]
    fn current_is_initial() -> bool {
        let p = super::ACT_SLOT.with(|c| c.get());
        !p.is_null() && unsafe { (*p).is_initial }
    }

    #[cfg(target_vendor = "apple")]
    fn qos_rank(qos: libc::qos_class_t) -> u32 {
        match qos {
            libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE => 5,
            libc::qos_class_t::QOS_CLASS_USER_INITIATED => 4,
            libc::qos_class_t::QOS_CLASS_DEFAULT => 3,
            libc::qos_class_t::QOS_CLASS_UTILITY => 2,
            libc::qos_class_t::QOS_CLASS_BACKGROUND => 1,
            _ => 0,
        }
    }

    /// Set the initial Darwin QoS class on `pthread_attr_t` before `pthread_create` so newly
    /// spawned Windows threads start on the right core class immediately.
    pub(super) fn configure_attr_qos(attr: *mut libc::pthread_attr_t, prio: i32, is_initial: bool) {
        #[cfg(target_vendor = "apple")]
        {
            if thread_priority_disabled() {
                return;
            }
            let (qos, rel) = qos_for_thread_priority(prio, is_initial);
            unsafe {
                let _ = pthread_attr_set_qos_class_np(attr, qos, rel);
            }
        }
        #[cfg(not(target_vendor = "apple"))]
        {
            let _ = (attr, prio, is_initial);
        }
    }

    /// Query the calling thread's current Darwin `(qos_class, relative_priority)`.
    #[cfg(all(test, target_vendor = "apple"))]
    pub(crate) fn current_qos() -> Option<(libc::qos_class_t, libc::c_int)> {
        let mut qos = libc::qos_class_t::QOS_CLASS_UNSPECIFIED;
        let mut rel: libc::c_int = 0;
        let rc = unsafe { pthread_get_qos_class_np(libc::pthread_self(), &mut qos, &mut rel) };
        (rc == 0).then_some((qos, rel))
    }

    /// Return a short Darwin QoS label (`"UI"`, `"IN"`, `"DF"`, `"UT"`, `"BG"`, or `""`)
    /// for a live guest `ThreadObj` (cold-path diagnostic helper for wait-trace reports).
    pub(crate) fn qos_label_for_thread(t: &ThreadObj) -> &'static str {
        #[cfg(target_vendor = "apple")]
        {
            let s = super::defer_lock(&t.suspend);
            if s.phase != super::ThreadPhase::Live {
                return "";
            }
            let pth = t.pthread.load(Ordering::Acquire);
            if pth == 0 {
                return "";
            }
            let mut qos = libc::qos_class_t::QOS_CLASS_UNSPECIFIED;
            let mut rel: libc::c_int = 0;
            let rc = unsafe { pthread_get_qos_class_np(pth as libc::pthread_t, &mut qos, &mut rel) };
            drop(s);
            if rc != 0 {
                return "";
            }
            match qos {
                libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE => "UI",
                libc::qos_class_t::QOS_CLASS_USER_INITIATED => "IN",
                libc::qos_class_t::QOS_CLASS_DEFAULT => "DF",
                libc::qos_class_t::QOS_CLASS_UTILITY => "UT",
                libc::qos_class_t::QOS_CLASS_BACKGROUND => "BG",
                _ => "UN",
            }
        }
        #[cfg(not(target_vendor = "apple"))]
        {
            let _ = t;
            ""
        }
    }

    /// End and clear any active cross-thread Darwin QoS override held on `t`.
    pub(super) fn clear_qos_override(t: &ThreadObj) {
        #[cfg(target_vendor = "apple")]
        {
            let prev = t.qos_override.swap(0, Ordering::AcqRel);
            if prev != 0 {
                unsafe {
                    let _ = pthread_override_qos_class_end_np(prev as *mut std::ffi::c_void);
                }
            }
        }
        #[cfg(not(target_vendor = "apple"))]
        {
            let _ = t;
        }
    }

    /// Apply Darwin QoS class matching a Win32 priority on the calling thread.
    ///
    /// Tiers threads cleanly across Apple Silicon P/E-core QoS bands so critical
    /// interactive work (`HIGHEST`/`TIME_CRITICAL`, `ABOVE_NORMAL`, the initial guest
    /// main thread at `NORMAL`, and host render/encoder/audio threads) stays in
    /// `QOS_CLASS_USER_INTERACTIVE`, ordinary `NORMAL` and `BELOW_NORMAL` workers land
    /// in `QOS_CLASS_USER_INITIATED` (P-core capable, with `BELOW_NORMAL` at `-4`
    /// relative priority so it yields to `NORMAL` workers without suffering E-core
    /// starvation below `QOS_CLASS_DEFAULT`), `LOWEST` threads land in
    /// `QOS_CLASS_UTILITY` (E-core preferred), and `IDLE` threads land in
    /// `QOS_CLASS_BACKGROUND`.
    pub fn apply_self_qos(prio: i32) {
        #[cfg(target_vendor = "apple")]
        {
            apply_self_qos_with_initial(prio, current_is_initial());
        }
        #[cfg(not(target_vendor = "apple"))]
        {
            let _ = prio;
        }
    }

    #[cfg(target_vendor = "apple")]
    fn apply_self_qos_with_initial(prio: i32, is_initial: bool) {
        if thread_priority_disabled() {
            return;
        }
        let (qos, rel) = qos_for_thread_priority(prio, is_initial);
        unsafe {
            libc::pthread_set_qos_class_self_np(qos, rel);
        }
    }

    /// Apply any deferred cross-thread `SetThreadPriority` QoS update on the current thread.
    /// Fast path is a single lock-free atomic load (~1 ns) when no cross-thread update is pending.
    #[inline(always)]
    pub fn flush_pending_qos() {
        let p = super::ACT_SLOT.with(|c| c.get());
        if p.is_null() {
            return;
        }
        unsafe {
            let t = &*p;
            if t.pending_qos.load(Ordering::Acquire) {
                flush_pending_qos_for(t);
            }
        }
    }

    #[cold]
    #[inline(never)]
    pub(super) fn flush_pending_qos_for(t: &ThreadObj) {
        if t.pending_qos.swap(false, Ordering::AcqRel) {
            let prio = t.priority.load(Ordering::Acquire);
            #[cfg(target_vendor = "apple")]
            apply_self_qos_with_initial(prio, t.is_initial);
            #[cfg(not(target_vendor = "apple"))]
            apply_self_qos(prio);
            // Per Apple `<pthread/qos.h>`: set the new self QoS BEFORE ending any
            // cross-thread override so the thread's effective QoS never dips in between.
            clear_qos_override(t);
        }
    }

    /// Promote the calling thread (e.g. the game's presenting render thread) to
    /// `QOS_CLASS_USER_INTERACTIVE` so it receives P-core scheduling alongside the
    /// Metal command-stream encoder and present threads.
    pub fn promote_current_thread_interactive() {
        #[cfg(target_vendor = "apple")]
        {
            if thread_priority_disabled() {
                return;
            }
            unsafe {
                libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
            }
        }
    }

    /// Map a Win32 thread affinity mask to a Darwin `THREAD_AFFINITY_POLICY` cache-affinity
    /// tag (`THREAD_AFFINITY_TAG_NULL` when unconstrained to all process CPUs, or a
    /// deterministic positive tag for a strict CPU subset so threads sharing a mask share an
    /// L2/cluster affinity hint without lowering QoS). Best-effort: Apple Silicon XNU may
    /// return `KERN_NOT_SUPPORTED` when cluster scheduling overrides affinity tags.
    pub fn apply_affinity_mask(t: &ThreadObj, mask: usize, proc_mask: usize) {
        #[cfg(target_os = "macos")]
        {
            let Some(port) = port_of(t) else { return };
            // A Win32 ideal processor is a preference within the allowed
            // set. Darwin affinity tags can suggest locality, never pin a CPU.
            let mask = crate::kernel32::sysinfo::scheduling_mask(t, mask, proc_mask);
            let tag: i32 = if mask == 0 || mask == proc_mask {
                THREAD_AFFINITY_TAG_NULL
            } else if mask.count_ones() == 1 {
                (mask.trailing_zeros() as i32) + 1
            } else {
                let folded = ((mask as u32) ^ ((mask >> 32) as u32)) & 0x7FFF_FFFF;
                (folded.max(1)) as i32
            };
            let _ = unsafe { thread_policy_set(port, THREAD_AFFINITY_POLICY, &tag, THREAD_AFFINITY_POLICY_COUNT) };
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (t, mask, proc_mask);
        }
    }

    /// `SetThreadPriority`: apply the Win32 priority to the host thread.
    ///
    /// - On Apple Silicon (Darwin), XNU permanently disables pthread QoS classes (`EPERM` on
    ///   all future `pthread_set_qos_class_self_np` calls, resetting QoS to `UNSPECIFIED`) if
    ///   legacy Mach `THREAD_PRECEDENCE_POLICY` is set on a thread. Therefore Apple targets use
    ///   pure Darwin QoS + relative priority:
    ///   - Current thread: applies `pthread_set_qos_class_self_np` immediately and drops any
    ///     prior cross-thread override.
    ///   - Other thread: sets `pending_qos = true` so the target applies exact self-QoS at its
    ///     next wait/entry boundary, and for raises immediately boosts the live target via
    ///     `pthread_override_qos_class_start_np` (releasing stale overrides on lowerings).
    /// - `PORT_THREAD_PRIORITY=0` (legacy `AW2_THREAD_PRIORITY=0`) keeps record-only behavior.
    pub fn apply_win_priority(t: &ThreadObj, prio: i32) -> Result<(), i32> {
        if thread_priority_disabled() {
            return Ok(());
        }
        t.priority.store(prio, Ordering::Release);
        if t.is_current_thread(0) {
            t.pending_qos.store(false, Ordering::Release);
            #[cfg(target_vendor = "apple")]
            apply_self_qos_with_initial(prio, t.is_initial);
            #[cfg(not(target_vendor = "apple"))]
            apply_self_qos(prio);
            clear_qos_override(t);
            #[cfg(target_vendor = "apple")]
            return Ok(());
        } else {
            #[cfg(target_vendor = "apple")]
            {
                let s = super::defer_lock(&t.suspend);
                if s.phase == super::ThreadPhase::Exiting {
                    return Err(-1);
                }
                // Re-read the latest published priority under `t.suspend` so concurrent
                // cross-thread SetThreadPriority calls never install an older override.
                let effective_prio = t.priority.load(Ordering::Acquire);
                let pth = t.pthread.load(Ordering::Acquire);
                if pth != 0 {
                    let (want_qos, want_rel) =
                        qos_for_thread_priority(effective_prio, t.is_initial);
                    let mut cur_qos = libc::qos_class_t::QOS_CLASS_UNSPECIFIED;
                    let mut cur_rel: libc::c_int = 0;
                    let got = unsafe {
                        pthread_get_qos_class_np(
                            pth as libc::pthread_t,
                            &mut cur_qos,
                            &mut cur_rel,
                        )
                    };
                    let is_raise = got != 0
                        || qos_rank(want_qos) > qos_rank(cur_qos)
                        || (qos_rank(want_qos) == qos_rank(cur_qos) && want_rel > cur_rel);
                    if is_raise {
                        let ov = unsafe {
                            pthread_override_qos_class_start_np(
                                pth as libc::pthread_t,
                                want_qos,
                                want_rel,
                            )
                        };
                        let prev = t.qos_override.swap(ov as usize, Ordering::AcqRel);
                        if prev != 0 {
                            unsafe {
                                let _ = pthread_override_qos_class_end_np(
                                    prev as *mut std::ffi::c_void,
                                );
                            }
                        }
                    } else {
                        clear_qos_override(t);
                    }
                }
                // Publish pending_qos AFTER updating `qos_override` so even if the target
                // thread raced a flush right before `qos_override.swap`, its next wait/entry
                // boundary will still apply self-QoS and release the override cleanly.
                t.pending_qos.store(true, Ordering::Release);
                return Ok(());
            }
            #[cfg(not(target_vendor = "apple"))]
            {
                t.pending_qos.store(true, Ordering::Release);
            }
        }
        #[cfg(not(target_vendor = "apple"))]
        {
            let Some(port) = port_of(t) else { return Err(-1) };
            set_importance(port, importance_for(prio))
        }
    }

    /// Time-constraint policy for a periodic realtime thread: `period_ns`
    /// between wakeups, `computation_ns` of CPU per period, finished within
    /// `constraint_ns` of the wakeup.
    pub fn time_constraint_for(period_ns: u64, computation_ns: u64, constraint_ns: u64) -> TimeConstraint {
        TimeConstraint {
            period: ns_to_abs(period_ns),
            computation: ns_to_abs(computation_ns),
            constraint: ns_to_abs(constraint_ns.max(computation_ns)),
            preemptible: 1,
        }
    }

    pub fn set_time_constraint(port: u32, tc: &TimeConstraint) -> Result<(), i32> {
        let kr = unsafe { thread_policy_set(port, THREAD_TIME_CONSTRAINT_POLICY, tc as *const TimeConstraint as *const i32, THREAD_TIME_CONSTRAINT_POLICY_COUNT) };
        if kr == 0 { Ok(()) } else { Err(kr) }
    }

    /// Back to `THREAD_STANDARD_POLICY` (timesharing; drops a time constraint).
    pub fn set_standard_policy(port: u32) -> Result<(), i32> {
        const THREAD_STANDARD_POLICY: i32 = 1;
        let dummy = 0i32;
        let kr = unsafe { thread_policy_set(port, THREAD_STANDARD_POLICY, &dummy, 0) };
        if kr == 0 { Ok(()) } else { Err(kr) }
    }

    /// Current time-constraint policy, `None` if the thread is not realtime
    /// (the kernel reports the defaults with `get_default` set then).
    pub fn time_constraint(port: u32) -> Option<TimeConstraint> {
        let mut tc = TimeConstraint::default();
        let mut n = THREAD_TIME_CONSTRAINT_POLICY_COUNT;
        let mut def = 0u32;
        let kr = unsafe { thread_policy_get(port, THREAD_TIME_CONSTRAINT_POLICY, &mut tc as *mut TimeConstraint as *mut i32, &mut n, &mut def) };
        (kr == 0 && def == 0).then_some(tc)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn precedence_and_time_constraint_apply_to_the_host_thread() {
            std::thread::spawn(|| {
                let port = current_port();
                assert!(time_constraint(port).is_none(), "fresh thread already realtime");
                set_importance(port, importance_for(1)).unwrap();
                assert_eq!(importance(port), Some(3));
                // 512 frames at 48 kHz, half of it as computation.
                let period = 512_000_000_000u64 / 48_000;
                let tc = time_constraint_for(period, period / 2, period);
                set_time_constraint(port, &tc).unwrap();
                let got = time_constraint(port).expect("thread is realtime after promotion");
                // The kernel keeps the values in native ticks (24 MHz on Apple
                // silicon, also under Rosetta), so allow tick rounding.
                let close = |a: u32, b: u32| (a as i64 - b as i64).abs() <= (b as i64 / 1000).max(1);
                assert!(close(got.period, tc.period) && close(got.computation, tc.computation) && close(got.constraint, tc.constraint), "{got:?} vs {tc:?}");
                assert_eq!(got.preemptible, 1);
            })
            .join()
            .unwrap();
        }

        #[test]
        fn stack_reset_uses_only_the_owned_mapping_and_rejects_a_switched_teb() {
            use crate::kernel32::memory::{query, PAGE_NOACCESS, PAGE_READWRITE};
            use crate::thread::{restore_current_stack_guard, spawn, STACK_GUARD_SIZE};
            use crate::teb;
            assert!(!std::thread::spawn(restore_current_stack_guard).join().unwrap());

            let (send, recv) = std::sync::mpsc::channel();
            let thread = spawn(Box::new(move || unsafe {
                let t = teb::current_raw();
                let low = teb::field::<usize>(t, teb::off::STACK_LIMIT);
                let guard = low - STACK_GUARD_SIZE;
                // Change only the emulated field, never unprotect a live stack.
                teb::set_field(t, teb::off::STACK_LIMIT, low + STACK_GUARD_SIZE);
                let switched = restore_current_stack_guard();
                teb::set_field(t, teb::off::STACK_LIMIT, low);
                let reset = crate::ucrt::runtime::_resetstkoflw();
                let bottom = query(guard).map(|r| r.protect);
                let first = query(low).map(|r| r.protect);
                let _ = send.send((switched, reset, bottom, first));
                0
            }), 64 * 1024, false, false).unwrap();
            let result = recv.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            assert_eq!(result, (false, 1, Some(PAGE_NOACCESS), Some(PAGE_READWRITE)));
            drop(thread);
        }

        #[test]
        fn stack_reap_ownership_is_consumed_once_across_teardown_paths() {
            // Burst of short-lived threads exercises the race between creator publishing
            // `obj.pthread` and child running `finish_current_thread` + `ExitGuard::drop`.
            let mut objs = Vec::new();
            for i in 0u32..32 {
                let obj = super::super::spawn(Box::new(move || i), 64 * 1024, false, false)
                    .expect("spawn short-lived thread");
                objs.push((i, obj));
            }
            for (i, obj) in objs {
                let dl = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while obj.exit_code().is_none() || super::super::defer_lock(&obj.stack_alloc).is_some() {
                    assert!(std::time::Instant::now() < dl, "short-lived thread {i} did not finish teardown");
                    std::thread::sleep(std::time::Duration::from_micros(200));
                }
                assert_eq!(obj.exit_code(), Some(i));
                // Once teardown ran, `stack_alloc` must be consumed and `pthread` must
                // never be overwritten with a stale handle by the creator.
                assert!(
                    super::super::defer_lock(&obj.stack_alloc).is_none(),
                    "stack_alloc must be consumed exactly once by teardown"
                );
                assert_eq!(obj.pthread.load(Ordering::Acquire), 0);
                // Calling `enqueue_stack_reap_for` again (simulating a second teardown path)
                // must be a no-op and never enqueue duplicate reclamation.
                assert!(!super::super::enqueue_stack_reap_for(&obj, 0x1234));
            }
        }

        #[cfg(target_vendor = "apple")]
        #[test]
        fn cross_thread_set_thread_priority_updates_target_qos_and_clears_overrides() {
            use crate::kernel32::threads::{
                CloseHandle, CreateEventW, GetThreadPriority, ResumeThread, SetEvent,
                SetThreadPriority, WaitForSingleObject,
            };
            use crate::types::{FALSE, HANDLE, TRUE, WAIT_OBJECT_0};
            use std::sync::{Arc, Mutex};

            let observed: Arc<Mutex<Vec<(u32, libc::c_int)>>> =
                Arc::new(Mutex::new(Vec::new()));
            let obs_w = Arc::clone(&observed);
            let qos_key = |(q, r): (libc::qos_class_t, libc::c_int)| (qos_rank(q), r);

            unsafe {
                let step_ready = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
                let step_go = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
                let sr = step_ready as usize;
                let sg = step_go as usize;

                let obj = super::super::spawn(
                    Box::new(move || {
                        // Step 0: initial QoS set cleanly at thread creation (NORMAL worker -> USER_INITIATED, 0).
                        obs_w.lock().unwrap().push(qos_key(current_qos().expect("initial qos")));
                        SetEvent(sr as HANDLE);

                        // Step 1: wait for lower priority (-2 -> UTILITY) and flush on wakeup.
                        assert_eq!(WaitForSingleObject(sg as HANDLE, 5_000), WAIT_OBJECT_0);
                        obs_w.lock().unwrap().push(qos_key(current_qos().expect("lowered qos")));
                        SetEvent(sr as HANDLE);

                        // Step 2: wait for raised priority (+2 -> USER_INTERACTIVE, 0) and flush on wakeup.
                        assert_eq!(WaitForSingleObject(sg as HANDLE, 5_000), WAIT_OBJECT_0);
                        obs_w.lock().unwrap().push(qos_key(current_qos().expect("raised qos")));
                        SetEvent(sr as HANDLE);
                        0
                    }),
                    64 * 1024,
                    false,
                    false,
                )
                .expect("spawn qos worker");
                let h = crate::handles::insert(obj.clone());

                assert_eq!(WaitForSingleObject(step_ready, 5_000), WAIT_OBJECT_0);

                // Cross-thread lower: NORMAL (0) -> LOWEST (-2).
                assert_eq!(SetThreadPriority(h, -2), TRUE);
                assert_eq!(GetThreadPriority(h), -2);
                assert!(obj.pending_qos.load(Ordering::Acquire));
                assert_eq!(obj.qos_override.load(Ordering::Acquire), 0);
                assert_eq!(SetEvent(step_go), TRUE);
                assert_eq!(WaitForSingleObject(step_ready, 5_000), WAIT_OBJECT_0);
                assert!(!obj.pending_qos.load(Ordering::Acquire));

                // Cross-thread raise: LOWEST (-2) -> HIGHEST (+2).
                assert_eq!(SetThreadPriority(h, 2), TRUE);
                assert_eq!(GetThreadPriority(h), 2);
                assert!(obj.pending_qos.load(Ordering::Acquire));
                assert_ne!(
                    obj.qos_override.load(Ordering::Acquire),
                    0,
                    "cross-thread raise should acquire a Darwin QoS override"
                );
                assert_eq!(SetEvent(step_go), TRUE);
                assert_eq!(WaitForSingleObject(step_ready, 5_000), WAIT_OBJECT_0);
                assert!(!obj.pending_qos.load(Ordering::Acquire));
                assert_eq!(
                    obj.qos_override.load(Ordering::Acquire),
                    0,
                    "target thread must release override after applying self QoS"
                );

                assert_eq!(WaitForSingleObject(h, 5_000), WAIT_OBJECT_0);
                assert_eq!(CloseHandle(h), TRUE);
                assert_eq!(CloseHandle(step_ready), TRUE);
                assert_eq!(CloseHandle(step_go), TRUE);

                let snaps = observed.lock().unwrap();
                assert_eq!(snaps.len(), 3);
                assert_eq!(snaps[0], qos_key(qos_for_win_priority(0)));
                assert_eq!(snaps[1], qos_key(qos_for_win_priority(-2)));
                assert_eq!(snaps[2], qos_key(qos_for_win_priority(2)));

                // CREATE_SUSPENDED thread: cross-thread SetThreadPriority before ResumeThread
                // takes effect immediately upon start without leaking an override.
                let sus_qos: Arc<Mutex<Option<(u32, libc::c_int)>>> =
                    Arc::new(Mutex::new(None));
                let sq = Arc::clone(&sus_qos);
                let sobj = super::super::spawn(
                    Box::new(move || {
                        *sq.lock().unwrap() = current_qos().map(qos_key);
                        0
                    }),
                    64 * 1024,
                    true,
                    false,
                )
                .expect("spawn suspended qos worker");
                let sh = crate::handles::insert(sobj.clone());
                assert_eq!(SetThreadPriority(sh, 2), TRUE);
                assert_eq!(ResumeThread(sh), 1);
                assert_eq!(WaitForSingleObject(sh, 5_000), WAIT_OBJECT_0);
                assert_eq!(*sus_qos.lock().unwrap(), Some(qos_key(qos_for_win_priority(2))));
                assert_eq!(sobj.qos_override.load(Ordering::Acquire), 0);
                assert_eq!(CloseHandle(sh), TRUE);
            }
        }

        #[cfg(target_vendor = "apple")]
        #[test]
        fn qos_tiering_separates_worker_and_low_priority_bands() {
            use crate::kernel32::threads::{
                CloseHandle, CreateEventW, SetEvent, SetThreadPriority, WaitForSingleObject,
            };
            use crate::types::{FALSE, HANDLE, TRUE, WAIT_OBJECT_0};
            use std::sync::{Arc, Mutex};

            let qos_key = |(q, r): (libc::qos_class_t, libc::c_int)| (qos_rank(q), r);

            // Verify static priority-to-QoS table keeps critical threads in USER_INTERACTIVE,
            // keeps NORMAL and BELOW_NORMAL workers in USER_INITIATED (strictly ordered and
            // above QOS_CLASS_DEFAULT to avoid E-core starvation on CV/event waits), moves
            // LOWEST to UTILITY, and IDLE to BACKGROUND.
            let tc = qos_for_thread_priority(15, false);
            let high = qos_for_thread_priority(2, false);
            let above = qos_for_thread_priority(1, false);
            let main_norm = qos_for_thread_priority(0, true);
            let worker_norm = qos_for_thread_priority(0, false);
            let below = qos_for_thread_priority(-1, false);
            let lowest = qos_for_thread_priority(-2, false);
            let idle = qos_for_thread_priority(-15, false);

            assert_eq!(qos_key(tc), (5, 0));
            assert_eq!(qos_key(high), (5, 0));
            assert_eq!(qos_key(above), (5, -1));
            if !ios_normal_qos_initiated() {
                assert_eq!(qos_key(main_norm), (5, -1));
            }
            assert_eq!(qos_key(worker_norm), (4, 0));
            assert_eq!(qos_key(below), (4, -4));
            assert_eq!(qos_key(lowest), (2, 0));
            assert_eq!(qos_key(idle), (1, 0));
            assert!(qos_key(high) > qos_key(worker_norm));
            assert!(qos_key(worker_norm) > qos_key(below));
            assert!(qos_rank(below.0) > qos_rank(libc::qos_class_t::QOS_CLASS_DEFAULT));
            assert!(qos_rank(below.0) > qos_rank(lowest.0));
            assert!(qos_rank(lowest.0) > qos_rank(idle.0));

            // Verify live spawned initial thread keeps USER_INTERACTIVE at NORMAL while a
            // spawned worker thread starts at USER_INITIATED (0), steps down to
            // USER_INITIATED (-4) at BELOW_NORMAL, and drops to UTILITY at LOWEST.
            let prev_initial = super::super::INITIAL_TID.load(Ordering::Acquire);
            let init_qos: Arc<Mutex<Option<(u32, libc::c_int)>>> = Arc::new(Mutex::new(None));
            let iq = Arc::clone(&init_qos);
            let iobj = super::super::spawn(
                Box::new(move || {
                    *iq.lock().unwrap() = current_qos().map(qos_key);
                    0
                }),
                64 * 1024,
                false,
                true,
            )
            .expect("spawn initial qos thread");
            let ih = crate::handles::insert(iobj);
            unsafe {
                assert_eq!(WaitForSingleObject(ih, 5_000), WAIT_OBJECT_0);
                assert_eq!(CloseHandle(ih), TRUE);
            }
            super::super::INITIAL_TID.store(prev_initial, Ordering::Release);
            assert_eq!(*init_qos.lock().unwrap(), Some(qos_key(main_norm)));

            let worker_snaps: Arc<Mutex<Vec<(u32, libc::c_int)>>> =
                Arc::new(Mutex::new(Vec::new()));
            let ws = Arc::clone(&worker_snaps);
            unsafe {
                let ready = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
                let go = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
                let r = ready as usize;
                let g = go as usize;
                let wobj = super::super::spawn(
                    Box::new(move || {
                        ws.lock().unwrap().push(qos_key(current_qos().expect("worker normal qos")));
                        SetEvent(r as HANDLE);
                        assert_eq!(WaitForSingleObject(g as HANDLE, 5_000), WAIT_OBJECT_0);
                        ws.lock().unwrap().push(qos_key(current_qos().expect("worker below qos")));
                        SetEvent(r as HANDLE);
                        assert_eq!(WaitForSingleObject(g as HANDLE, 5_000), WAIT_OBJECT_0);
                        ws.lock().unwrap().push(qos_key(current_qos().expect("worker lowest qos")));
                        0
                    }),
                    64 * 1024,
                    false,
                    false,
                )
                .expect("spawn worker qos thread");
                let wh = crate::handles::insert(wobj);
                assert_eq!(WaitForSingleObject(ready, 5_000), WAIT_OBJECT_0);
                assert_eq!(SetThreadPriority(wh, -1), TRUE);
                assert_eq!(SetEvent(go), TRUE);
                assert_eq!(WaitForSingleObject(ready, 5_000), WAIT_OBJECT_0);
                assert_eq!(SetThreadPriority(wh, -2), TRUE);
                assert_eq!(SetEvent(go), TRUE);
                assert_eq!(WaitForSingleObject(wh, 5_000), WAIT_OBJECT_0);
                assert_eq!(CloseHandle(wh), TRUE);
                assert_eq!(CloseHandle(ready), TRUE);
                assert_eq!(CloseHandle(go), TRUE);
            }
            let snaps = worker_snaps.lock().unwrap();
            assert_eq!(snaps.as_slice(), &[qos_key(worker_norm), qos_key(below), qos_key(lowest)]);
        }

        #[cfg(target_vendor = "apple")]
        #[test]
        fn below_normal_cv_worker_avoids_starvation_under_default_qos_load() {
            use crate::kernel32::threads::{
                CloseHandle, CreateEventW, SetEvent, SetThreadPriority, WaitForSingleObject,
            };
            use crate::sync::{
                AcquireSRWLockExclusive, InitializeConditionVariable, InitializeSRWLock,
                ReleaseSRWLockExclusive, SleepConditionVariableSRW, WakeConditionVariable,
            };
            use crate::types::{FALSE, HANDLE, INFINITE, TRUE, WAIT_OBJECT_0};
            use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
            use std::sync::Arc;

            // Saturate logical cores with QOS_CLASS_DEFAULT CPU burners (simulating
            // ordinary host/background load) and verify that a THREAD_PRIORITY_BELOW_NORMAL
            // (-1) Win32 worker sleeping on a CONDITION_VARIABLE wakes promptly when signaled
            // without 50+ ms E-core priority-inversion stalls.
            let ncpu = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
            let stop_burn = Arc::new(AtomicBool::new(false));
            let mut burners = Vec::with_capacity(ncpu);
            for _ in 0..ncpu {
                let sb = Arc::clone(&stop_burn);
                burners.push(std::thread::spawn(move || {
                    unsafe {
                        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_DEFAULT, 0);
                    }
                    let mut x = 1u64;
                    while !sb.load(Ordering::Relaxed) {
                        for _ in 0..8192 {
                            x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
                        }
                        std::hint::black_box(x);
                    }
                }));
            }

            #[repr(C)]
            struct SharedCv {
                srw: usize,
                cv: usize,
                req: AtomicU32,
                stop: AtomicBool,
            }
            let shared = Arc::new(SharedCv {
                srw: 0,
                cv: 0,
                req: AtomicU32::new(0),
                stop: AtomicBool::new(false),
            });
            let sh_ptr = Arc::as_ptr(&shared) as usize;
            unsafe {
                InitializeSRWLock(std::ptr::addr_of!((*shared).srw) as *mut std::ffi::c_void);
                InitializeConditionVariable(
                    std::ptr::addr_of!((*shared).cv) as *mut std::ffi::c_void,
                );
                let ready = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
                let done = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
                let r_h = ready as usize;
                let d_h = done as usize;

                let wobj = super::super::spawn(
                    Box::new(move || {
                        // Lower self to THREAD_PRIORITY_BELOW_NORMAL (-1) via normal Win32 API.
                        assert_eq!(SetThreadPriority(crate::handles::CURRENT_THREAD, -1), TRUE);
                        let s = &*(sh_ptr as *const SharedCv);
                        let srw_p = std::ptr::addr_of!(s.srw) as *mut std::ffi::c_void;
                        let cv_p = std::ptr::addr_of!(s.cv) as *mut std::ffi::c_void;
                        let mut seen = 0u32;
                        SetEvent(r_h as HANDLE);
                        AcquireSRWLockExclusive(srw_p);
                        loop {
                            while s.req.load(Ordering::Acquire) == seen && !s.stop.load(Ordering::Acquire) {
                                assert_eq!(SleepConditionVariableSRW(cv_p, srw_p, INFINITE, 0), TRUE);
                            }
                            if s.stop.load(Ordering::Acquire) {
                                break;
                            }
                            seen = s.req.load(Ordering::Acquire);
                            ReleaseSRWLockExclusive(srw_p);
                            SetEvent(d_h as HANDLE);
                            AcquireSRWLockExclusive(srw_p);
                        }
                        ReleaseSRWLockExclusive(srw_p);
                        0
                    }),
                    64 * 1024,
                    false,
                    false,
                )
                .expect("spawn below-normal cv worker");
                let wh = crate::handles::insert(wobj.clone());
                assert_eq!(WaitForSingleObject(ready, 5_000), WAIT_OBJECT_0);
                assert_eq!(qos_label_for_thread(&wobj), "IN");

                // Warm up burners briefly, then measure round-trip wake latency.
                std::thread::sleep(std::time::Duration::from_millis(20));
                let srw_p = std::ptr::addr_of!((*shared).srw) as *mut std::ffi::c_void;
                let cv_p = std::ptr::addr_of!((*shared).cv) as *mut std::ffi::c_void;
                let mut max_ns = 0u64;
                for i in 1..=20u32 {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                    let t0 = crate::hitch::now_ns();
                    AcquireSRWLockExclusive(srw_p);
                    shared.req.store(i, Ordering::Release);
                    WakeConditionVariable(cv_p);
                    ReleaseSRWLockExclusive(srw_p);
                    assert_eq!(WaitForSingleObject(done, 5_000), WAIT_OBJECT_0);
                    let dt = crate::hitch::now_ns().saturating_sub(t0);
                    if dt > max_ns {
                        max_ns = dt;
                    }
                }
                AcquireSRWLockExclusive(srw_p);
                shared.stop.store(true, Ordering::Release);
                WakeConditionVariable(cv_p);
                ReleaseSRWLockExclusive(srw_p);
                assert_eq!(WaitForSingleObject(wh, 5_000), WAIT_OBJECT_0);
                assert_eq!(CloseHandle(wh), TRUE);
                assert_eq!(CloseHandle(ready), TRUE);
                assert_eq!(CloseHandle(done), TRUE);

                stop_burn.store(true, Ordering::Relaxed);
                for b in burners {
                    b.join().unwrap();
                }

                // Under QOS_CLASS_UTILITY this routinely exceeded 80–120 ms; with
                // QOS_CLASS_USER_INITIATED (-4) wakeups stay in the low-millisecond range.
                assert!(
                    max_ns < 50_000_000,
                    "BELOW_NORMAL CV worker suffered {:.2} ms wake starvation under DEFAULT QoS load",
                    max_ns as f64 / 1e6
                );
            }
        }

        #[test]
        fn retired_thread_samples_capture_exiting_worker_cpu() {
            use crate::kernel32::threads::{CloseHandle, WaitForSingleObject};
            use crate::types::{TRUE, WAIT_OBJECT_0};

            super::super::enable_retired_thread_samples();
            let _ = super::super::take_retired_thread_samples();

            let obj = super::super::spawn(
                Box::new(|| {
                    let mut acc = 0u64;
                    for i in 0..200_000u64 {
                        acc = acc.wrapping_add(std::hint::black_box(i));
                    }
                    std::hint::black_box(acc);
                    0
                }),
                64 * 1024,
                false,
                false,
            )
            .expect("spawn short-lived worker");
            *obj.name.lock().unwrap() = "ShortLivedWorker".to_string();
            obj.start_address.store(0x1400_9999, Ordering::Relaxed);
            let h = crate::handles::insert(obj.clone());
            assert_eq!(unsafe { WaitForSingleObject(h, 5_000) }, WAIT_OBJECT_0);
            let tid = obj.tid.load(Ordering::Acquire) as u32;
            assert_ne!(tid, 0);
            assert_eq!(unsafe { CloseHandle(h) }, TRUE);

            // Thread may still be finishing `THREADS.retain` right after signaling its handle;
            // spin briefly until its retired sample arrives.
            let mut found = None;
            for _ in 0..100 {
                for s in super::super::take_retired_thread_samples() {
                    if s.tid == tid {
                        found = Some(s);
                        break;
                    }
                }
                if found.is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let sample = found.expect("exiting thread must emit a retired CPU sample");
            assert_eq!(sample.name, "ShortLivedWorker");
            assert_eq!(sample.start_address, 0x1400_9999);
            assert!(
                sample.user_100ns + sample.kernel_100ns > 0,
                "expected non-zero terminal CPU sample, got {sample:?}"
            );
        }
    }
}
