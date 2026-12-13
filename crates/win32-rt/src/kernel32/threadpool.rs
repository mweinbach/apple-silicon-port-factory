//! Vista thread pool (`CreateThreadpoolWork` & co.) and `QueueUserWorkItem`.
//!
//! A dynamic pool of Windows threads (with TEBs, static TLS and
//! DLL_THREAD_ATTACH, like real pool threads) executes callbacks and scales up
//! with overflow workers (up to 32) when all workers block on nested waits.
//! Timers use one shared timer thread that enqueues expirations outside any
//! lock; waits use a single multiplexed wait-dispatcher thread backed by an
//! auto-reset wake event so arming/cancelling/re-arming waits never leaks OS
//! threads, stacks, or waiter slots.

// Callback completion, timer state and legacy wait/queue adapters follow
// Wine 12.0-rc2, dlls/ntdll/threadpool.c (Copyright 2006 Robert Shearman,
// 2014-2016 Sebastian Lackner) and dlls/{kernel32,kernelbase}/sync.c
// (Copyright 1998 Alexandre Julliard). Adapted portions LGPL-2.1-or-later.
mod cleanup;
use cleanup::{Kind, Membership};
use crate::handles;
use crate::thread;
use crate::types::*;
use std::cell::Cell;
use std::collections::{BTreeMap, BinaryHeap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

type WorkCb = unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void);
type WaitCb = unsafe extern "win64" fn(*mut c_void, *mut c_void, *mut c_void, u32);
type SimpleCb = unsafe extern "win64" fn(*mut c_void, *mut c_void);
type StartRoutine = unsafe extern "win64" fn(*mut c_void) -> u32;

type Job = Box<dyn FnOnce() + Send>;

const MAX_POOL_WORKERS: usize = 32;
const OVERFLOW_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

struct PoolInner {
    q: VecDeque<(usize, Job)>,
    total_workers: usize,
    idle_workers: usize,
    min_workers: usize,
}

struct Pool {
    state: Mutex<PoolInner>,
    cv: Condvar,
}

fn spawn_pool_worker(p: &'static Pool) -> std::io::Result<()> {
    let body: Box<dyn FnOnce() -> u32 + Send> = Box::new(move || loop {
        let job = {
            let mut st = p.state.lock().unwrap();
            loop {
                if let Some((_, j)) = st.q.pop_front() {
                    break Some(j);
                }
                st.idle_workers += 1;
                if st.total_workers > st.min_workers {
                    let (guard, timeout) = p.cv.wait_timeout(st, OVERFLOW_IDLE_TIMEOUT).unwrap();
                    st = guard;
                    st.idle_workers -= 1;
                    if timeout.timed_out() && st.q.is_empty() && st.total_workers > st.min_workers {
                        st.total_workers -= 1;
                        break None;
                    }
                } else {
                    st = p.cv.wait(st).unwrap();
                    st.idle_workers -= 1;
                }
            }
        };
        match job {
            Some(j) => j(),
            None => return 0,
        }
    });
    thread::spawn(body, 256 * 1024, false, false).map(|_| ())
}

fn pool() -> &'static Pool {
    static P: OnceLock<&'static Pool> = OnceLock::new();
    P.get_or_init(|| {
        let min_workers = crate::process::num_cpus().clamp(2, 8) as usize;
        let p: &'static Pool = Box::leak(Box::new(Pool {
            state: Mutex::new(PoolInner {
                q: VecDeque::new(),
                total_workers: min_workers,
                idle_workers: 0,
                min_workers,
            }),
            cv: Condvar::new(),
        }));
        for _ in 0..min_workers {
            if let Err(e) = spawn_pool_worker(p) {
                log::error!("thread pool: cannot spawn worker: {e}");
                let mut st = p.state.lock().unwrap();
                st.total_workers = st.total_workers.saturating_sub(1);
            }
        }
        p
    })
}

fn maybe_spawn_overflow(p: &'static Pool) {
    let should_spawn = {
        let mut st = p.state.lock().unwrap();
        if st.idle_workers == 0 && st.total_workers < MAX_POOL_WORKERS {
            st.total_workers += 1;
            true
        } else {
            false
        }
    };
    if should_spawn {
        if let Err(e) = spawn_pool_worker(p) {
            log::error!("thread pool: cannot spawn overflow worker: {e}");
            let mut st = p.state.lock().unwrap();
            st.total_workers = st.total_workers.saturating_sub(1);
        }
    }
}

pub(crate) fn submit(job: Job) { submit_for(0, job); }

fn cancel_queued(owner: usize, pending: &Pending) -> usize {
    let mut queue = pool().state.lock().unwrap();
    let before = queue.q.len();
    queue.q.retain(|(key, _)| *key != owner);
    let removed = before - queue.q.len();
    drop(queue);
    if removed != 0 { pending.sub(removed); }
    removed
}

fn submit_for(owner: usize, job: Job) {
    enqueue(owner, job, || {});
}

fn enqueue(owner: usize, job: Job, on_enqueue: impl FnOnce()) {
    let p = pool();
    let should_spawn = {
        let mut st = p.state.lock().unwrap();
        // Publish automatic cleanup membership atomically with admission to the queue.
        on_enqueue();
        st.q.push_back((owner, job));
        let need_overflow = st.q.len() > st.idle_workers && st.total_workers < MAX_POOL_WORKERS;
        if need_overflow {
            st.total_workers += 1;
        }
        p.cv.notify_one();
        need_overflow
    };
    if should_spawn {
        if let Err(e) = spawn_pool_worker(p) {
            log::error!("thread pool: cannot spawn overflow worker: {e}");
            let mut st = p.state.lock().unwrap();
            st.total_workers = st.total_workers.saturating_sub(1);
        }
    }
}

// ---------------------------------------------------------------------------
// Callback instance (SetEventWhenCallbackReturns)
// ---------------------------------------------------------------------------

// A callback instance is an opaque, transient token. Only compare a guest
// token to this thread's live instance, never dereference an untrusted token.
#[derive(Default)]
struct CallbackInstance {
    critical_section: *mut crate::sync::CriticalSection,
    mutex: HANDLE,
    semaphore: HANDLE,
    semaphore_count: u32,
    event: HANDLE,
    library: HMODULE,
}

thread_local! {
    static CURRENT_CB_INST: Cell<*mut CallbackInstance> = const { Cell::new(std::ptr::null_mut()) };
}

struct CallbackInstanceGuard {
    inst: *mut CallbackInstance,
    prev: *mut CallbackInstance,
}

impl Drop for CallbackInstanceGuard {
    fn drop(&mut self) {
        CURRENT_CB_INST.with(|c| c.set(self.prev));
        // Match the cleanup order in tp_object_execute. An unsuccessful
        // release stops the remaining actions, including module unloading.
        unsafe {
            let ci = &*self.inst;
            if !ci.critical_section.is_null() {
                crate::sync::LeaveCriticalSection(ci.critical_section);
            }
            if !ci.mutex.is_null() && super::threads::ReleaseMutex(ci.mutex) == FALSE {
                return;
            }
            if !ci.semaphore.is_null()
                && super::threads::ReleaseSemaphore(
                    ci.semaphore,
                    ci.semaphore_count as i32,
                    std::ptr::null_mut(),
                ) == FALSE
            {
                return;
            }
            if !ci.event.is_null() && super::threads::SetEvent(ci.event) == FALSE {
                return;
            }
            if !ci.library.is_null() {
                super::module::FreeLibrary(ci.library);
            }
        }
    }
}

unsafe fn with_callback_instance<F: FnOnce(*mut c_void)>(f: F) {
    let mut instance = CallbackInstance::default();
    let inst = std::ptr::addr_of_mut!(instance);
    let prev = CURRENT_CB_INST.with(|c| c.replace(inst));
    let _guard = CallbackInstanceGuard { inst, prev };
    f(inst.cast());
}

fn on_callback_return(inst: *mut c_void, register: impl FnOnce(&mut CallbackInstance)) {
    let current = CURRENT_CB_INST.with(Cell::get);
    if !current.is_null() && current.cast::<c_void>() == inst {
        // The guard keeps the stack object alive on this thread. Registration
        // closures only set fields and do not call guest or loader code.
        unsafe { register(&mut *current) };
    } else {
        log::warn!("threadpool completion requested outside the active callback");
    }
}

/// Count submitted and running callbacks. Legacy asynchronous teardown can
/// associate a single event with the last callback, without blocking a worker.
struct Pending {
    state: Mutex<(usize, Option<Arc<handles::Event>>)>,
    cv: Condvar,
}
impl Pending {
    fn new() -> Self {
        Pending {
            state: Mutex::new((0, None)),
            cv: Condvar::new(),
        }
    }
    fn inc(&self) {
        self.state.lock().unwrap().0 += 1;
    }
    fn dec(&self) {
        self.sub(1);
    }
    fn sub(&self, count: usize) {
        let mut state = self.state.lock().unwrap();
        state.0 -= count;
        if state.0 == 0 {
            let event = state.1.take();
            self.cv.notify_all();
            drop(state);
            if let Some(event) = event {
                event.set();
            }
        }
    }
    fn wait_zero(&self) {
        let mut state = self.state.lock().unwrap();
        while state.0 > 0 {
            state = self.cv.wait(state).unwrap();
        }
    }

    // Call after disarming the registration, so no producer can increment
    // this count after observing the empty state.
    fn complete(&self, completion: Completion, pending_if_no_event: bool) -> BOOL {
        let event = match completion {
            Completion::Synchronous => {
                self.wait_zero();
                return TRUE;
            }
            Completion::Asynchronous(event) => event,
        };
        let mut state = self.state.lock().unwrap();
        if state.0 != 0 {
            state.1 = event;
            drop(state);
            return legacy_error(err::ERROR_IO_PENDING);
        }
        drop(state);
        if let Some(event) = event {
            event.set();
        } else if pending_if_no_event {
            // RtlDeleteTimer returns STATUS_PENDING for a NULL event even
            // when its last callback has completed.
            return legacy_error(err::ERROR_IO_PENDING);
        }
        TRUE
    }
}

enum Completion {
    Synchronous,
    Asynchronous(Option<Arc<handles::Event>>),
}

fn completion_event(handle: HANDLE) -> Option<Completion> {
    if handle == INVALID_HANDLE_VALUE {
        Some(Completion::Synchronous)
    } else if handle.is_null() {
        Some(Completion::Asynchronous(None))
    } else {
        handles::get_as::<handles::Event>(handle).map(|e| Completion::Asynchronous(Some(e)))
    }
}

#[derive(Clone, Copy)]
struct SendPtr(*mut c_void);
unsafe impl Send for SendPtr {}
unsafe impl Sync for SendPtr {}

unsafe fn clone_arc_from_raw<T>(ptr: *const T) -> Arc<T> {
    Arc::increment_strong_count(ptr);
    Arc::from_raw(ptr)
}

// ---------------------------------------------------------------------------
// Work
// ---------------------------------------------------------------------------

pub struct TpWork {
    cb: usize,
    ctx: SendPtr,
    pending: Pending,
    membership: Membership,
}

pub unsafe extern "win64" fn CreateThreadpoolWork(cb: WorkCb, ctx: *mut c_void, env: *mut c_void) -> *mut TpWork {
    let work = Arc::new(TpWork {
        cb: cb as usize,
        ctx: SendPtr(ctx),
        pending: Pending::new(),
        membership: Membership::from_env(env),
    });
    // Publish the guest's reference before the group can drain it.
    let ptr = Arc::into_raw(work.clone()) as *mut TpWork;
    work.membership.register(ptr as usize, Kind::Work, work.ctx);
    ptr
}

unsafe fn enqueue_work(arc: Arc<TpWork>, automatic: bool) {
    let addr = Arc::as_ptr(&arc) as usize;
    let work = Arc::clone(&arc);
    let job = Box::new(move || {
        with_callback_instance(|inst| {
            let handle = if automatic { 0 } else { addr as u64 };
            crate::call_guest8(work.cb, inst as u64, work.ctx.0 as u64, handle, 0, 0, 0, 0, 0);
        });
        if automatic && work.membership.take(addr) {
            drop(Arc::from_raw(addr as *const TpWork));
        }
        work.pending.dec();
    });
    enqueue(addr, job, || {
        if automatic {
            let ptr = Arc::into_raw(arc.clone());
            arc.membership.register(ptr as usize, Kind::Simple, arc.ctx);
        }
    });
}

pub unsafe extern "win64" fn SubmitThreadpoolWork(w: *mut TpWork) {
    if !w.is_null() {
        let work = clone_arc_from_raw(w);
        work.pending.inc();
        if work.membership.is_closing() {
            work.pending.dec();
        } else {
            enqueue_work(work, false);
        }
    }
}

pub unsafe extern "win64" fn WaitForThreadpoolWorkCallbacks(w: *mut TpWork, cancel: BOOL) {
    if !w.is_null() {
        if cancel != 0 {
            cancel_queued(w as usize, &(*w).pending);
        }
        (*w).pending.wait_zero();
    }
}

pub unsafe extern "win64" fn CloseThreadpoolWork(w: *mut TpWork) {
    if !w.is_null() && (*w).membership.take(w as usize) {
        drop(Arc::from_raw(w));
    }
}

pub unsafe extern "win64" fn TrySubmitThreadpoolCallback(cb: SimpleCb, ctx: *mut c_void, env: *mut c_void) -> BOOL {
    let work = Arc::new(TpWork { cb: cb as usize, ctx: SendPtr(ctx), pending: Pending::new(), membership: Membership::from_env(env) });
    work.pending.inc();
    enqueue_work(work, true);
    TRUE
}

pub unsafe extern "win64" fn QueueUserWorkItem(f: StartRoutine, ctx: *mut c_void, _flags: u32) -> BOOL {
    let f_addr = f as usize;
    let c = SendPtr(ctx);
    submit(Box::new(move || {
        let c = c;
        unsafe {
            crate::call_guest8(f_addr, c.0 as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }));
    TRUE
}

// ---------------------------------------------------------------------------
// Timers
// ---------------------------------------------------------------------------

pub struct TpTimer {
    membership: Membership,
    cb: WorkCb,
    ctx: SendPtr,
    pending: Pending,
    generation: AtomicU64,
    /// (period_ms, armed)
    state: Mutex<(u32, bool)>,
    legacy: Option<Arc<LegacyTimerCtx>>,
}

struct TimerEntry {
    due: Instant,
    timer: Arc<TpTimer>,
    generation: u64,
}
impl PartialEq for TimerEntry {
    fn eq(&self, o: &Self) -> bool {
        self.due == o.due && Arc::ptr_eq(&self.timer, &o.timer) && self.generation == o.generation
    }
}
impl Eq for TimerEntry {}
impl PartialOrd for TimerEntry {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for TimerEntry {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        o.due.cmp(&self.due) // min-heap
    }
}

struct TimerQueue {
    heap: Mutex<BinaryHeap<TimerEntry>>,
    cv: Condvar,
}

fn timers() -> &'static TimerQueue {
    static T: OnceLock<&'static TimerQueue> = OnceLock::new();
    T.get_or_init(|| {
        let tq: &'static TimerQueue = Box::leak(Box::new(TimerQueue {
            heap: Mutex::new(BinaryHeap::new()),
            cv: Condvar::new(),
        }));
        std::thread::Builder::new()
            .name("aw2-tp-timer".into())
            .spawn(move || loop {
                // Pop due entry and release `tq.heap` BEFORE touching timer state or calling `submit()`.
                let e = {
                    let mut h = tq.heap.lock().unwrap();
                    loop {
                        let now = Instant::now();
                        match h.peek() {
                            None => h = tq.cv.wait(h).unwrap(),
                            Some(e) if e.due > now => {
                                let d = e.due - now;
                                h = tq.cv.wait_timeout(h, d).unwrap().0;
                            }
                            Some(_) => break h.pop().unwrap(),
                        }
                    }
                };
                fire_timer(tq, e);
            })
            .expect("timer thread");
        tq
    })
}

fn fire_timer(tq: &TimerQueue, e: TimerEntry) {
    let next_due = {
        let mut st = e.timer.state.lock().unwrap();
        if !st.1 || e.timer.generation.load(Ordering::Acquire) != e.generation {
            return;
        }
        // Register the in-flight firing under `e.timer.state` BEFORE releasing the lock so
        // `CloseThreadpoolCleanupGroupMembers` / `WaitForThreadpoolTimerCallbacks` cannot
        // disarm the timer and observe `pending == 0` while this firing is being submitted.
        e.timer.pending.inc();
        if let Some(ctx) = &e.timer.legacy {
            if let Some(pending) = &ctx.queue_pending {
                pending.inc();
            }
        }
        let period = st.0;
        if period > 0 {
            Some((e.due + Duration::from_millis(period as u64)).max(Instant::now()))
        } else {
            st.1 = false;
            None
        }
    };
    let t_arc = Arc::clone(&e.timer);
    let raw = Arc::as_ptr(&t_arc) as u64;
    let gen = e.generation;
    submit_for(raw as usize, Box::new(move || {
        if t_arc.generation.load(Ordering::Acquire) == gen {
            unsafe {
                with_callback_instance(|inst| {
                    if t_arc.legacy.is_some() {
                        (t_arc.cb)(inst, t_arc.ctx.0, raw as *mut c_void);
                    } else {
                        crate::call_guest8(t_arc.cb as usize, inst as u64, t_arc.ctx.0 as u64, raw, 0, 0, 0, 0, 0);
                    }
                });
            }
        }
        t_arc.pending.dec();
        if let Some(ctx) = &t_arc.legacy {
            if let Some(pending) = &ctx.queue_pending {
                pending.dec();
            }
        }
    }));
    if let Some(due) = next_due {
        let state = e.timer.state.lock().unwrap();
        if state.1 && e.timer.generation.load(Ordering::Acquire) == e.generation {
            tq.heap.lock().unwrap().push(TimerEntry { due, timer: e.timer.clone(), generation: e.generation });
        }
    }
}

fn create_timer_inner(cb: WorkCb, ctx: *mut c_void, membership: Membership, legacy: Option<Arc<LegacyTimerCtx>>) -> *mut TpTimer {
    let obj = Arc::new(TpTimer {
        membership,
        cb,
        ctx: SendPtr(ctx),
        pending: Pending::new(),
        generation: AtomicU64::new(0),
        state: Mutex::new((0, false)),
        legacy,
    });
    let ptr = Arc::into_raw(obj.clone()) as *mut TpTimer;
    obj.membership.register(ptr as usize, Kind::Timer, obj.ctx);
    ptr
}

pub unsafe extern "win64" fn CreateThreadpoolTimer(cb: WorkCb, ctx: *mut c_void, env: *mut c_void) -> *mut TpTimer {
    create_timer_inner(cb, ctx, Membership::from_env(env), None)
}

/// `due`: FILETIME; negative = relative 100ns, positive = absolute UTC; NULL = cancel.
pub unsafe extern "win64" fn SetThreadpoolTimer(t: *mut TpTimer, due: *const FILETIME, period: u32, window: u32) {
    SetThreadpoolTimerEx(t, due, period, window);
}

/// Return the previous armed state, captured under the same lock that
/// replaces the deadline. A concurrent rearm must never lose the newer entry.
pub unsafe extern "win64" fn SetThreadpoolTimerEx(
    t: *mut TpTimer,
    due: *const FILETIME,
    period: u32,
    _window: u32,
) -> BOOL {
    if t.is_null() {
        return FALSE;
    }
    let timer = clone_arc_from_raw(t);
    let next = (!due.is_null()).then(|| filetime_deadline(due.read_unaligned()));
    schedule_timer(&timer, next, period, false) as BOOL
}

// FILETIME can express deadlines outside the range of a host Instant.
// Clamp only those extreme inputs to the last representable host deadline.
fn filetime_deadline(time: FILETIME) -> Instant {
    let ticks = time.to_u64() as i64;
    let relative = if ticks < 0 {
        ticks.unsigned_abs()
    } else {
        (ticks as u64).saturating_sub(now_filetime())
    };
    let now = Instant::now();
    let deadline = |n: u64| now.checked_add(Duration::new(n / 10_000_000, (n % 10_000_000) as u32 * 100));
    if let Some(due) = deadline(relative) {
        return due;
    }
    let (mut lo, mut hi) = (0, relative);
    while hi - lo > 1 {
        let middle = lo + (hi - lo) / 2;
        if deadline(middle).is_some() { lo = middle; } else { hi = middle; }
    }
    deadline(lo).unwrap_or(now)
}

fn schedule_timer(timer: &Arc<TpTimer>, next: Option<Instant>, period: u32, only_if_armed: bool) -> bool {
    let tq = timers();
    let mut state = timer.state.lock().unwrap();
    let previous = state.1;
    if next.is_some() && timer.membership.is_closing() {
        return false;
    }
    if only_if_armed && !previous {
        // RtlUpdateTimer leaves an expired one-shot alone.
        return false;
    }
    let generation = timer.generation.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    *state = (period, next.is_some());
    let mut heap = tq.heap.lock().unwrap();
    heap.retain(|e| !Arc::ptr_eq(&e.timer, timer));
    if let Some(due) = next {
        heap.push(TimerEntry { due, timer: Arc::clone(timer), generation });
    }
    tq.cv.notify_one();
    previous
}

pub unsafe extern "win64" fn IsThreadpoolTimerSet(t: *mut TpTimer) -> BOOL {
    if t.is_null() {
        return FALSE;
    }
    (*t).state.lock().unwrap().1 as BOOL
}

pub unsafe extern "win64" fn WaitForThreadpoolTimerCallbacks(t: *mut TpTimer, cancel: BOOL) {
    if t.is_null() {
        return;
    }
    if cancel != 0 {
        // TpWaitForTimer cancels queued callbacks, not the timer itself.
        cancel_queued(t as usize, &(*t).pending);
    }
    (*t).pending.wait_zero();
}

pub unsafe extern "win64" fn CloseThreadpoolTimer(t: *mut TpTimer) {
    if t.is_null() || !(*t).membership.take(t as usize) {
        return;
    }
    let arc = Arc::from_raw(t);
    schedule_timer(&arc, None, 0, false);
}

// ---------------------------------------------------------------------------
// Waits (multiplexed single-dispatcher design — zero thread/stack/slot leaks)
// ---------------------------------------------------------------------------

pub struct TpWait {
    membership: Membership,
    cb: WaitCb,
    ctx: SendPtr,
    pending: Pending,
    generation: AtomicU64,
    legacy: Option<Arc<LegacyWaitCtx>>,
}

struct ArmedWait {
    wait: Arc<TpWait>,
    generation: u64,
    obj: Arc<dyn handles::KObject>,
    deadline: Option<Instant>,
}

struct WaitDispatcher {
    wake: Arc<handles::Event>,
    armed: Mutex<Vec<ArmedWait>>,
}

fn submit_wait_callback(wait: Arc<TpWait>, generation: u64, res: u32) {
    if wait.generation.load(Ordering::Acquire) != generation {
        wait.pending.dec();
        return;
    }
    let raw = Arc::as_ptr(&wait) as u64;
    submit_for(raw as usize, Box::new(move || {
        if wait.generation.load(Ordering::Acquire) == generation {
            unsafe {
                with_callback_instance(|inst| {
                    if wait.legacy.is_some() {
                        // The legacy trampoline is a host function and forwards
                        // only the two-argument callback to the guest.
                        (wait.cb)(inst, wait.ctx.0, raw as *mut c_void, res);
                    } else {
                        crate::call_guest8(wait.cb as usize, inst as u64, wait.ctx.0 as u64, raw, res as u64, 0, 0, 0, 0);
                    }
                });
            }
        }
        wait.pending.dec();
        if matches!(&wait.legacy, Some(ctx) if !ctx.once) {
            wait_dispatcher().wake.set();
        }
    }));
}

fn wait_dispatcher() -> &'static WaitDispatcher {
    static D: OnceLock<&'static WaitDispatcher> = OnceLock::new();
    D.get_or_init(|| {
        let disp: &'static WaitDispatcher = Box::leak(Box::new(WaitDispatcher {
            wake: Arc::new(handles::Event::new(false, false, None)),
            armed: Mutex::new(Vec::new()),
        }));
        std::thread::Builder::new()
            .name("win32-tp-wait".into())
            .spawn(move || {
                let wake_obj: Arc<dyn handles::KObject> = disp.wake.clone();
                let mut wait_objs: Vec<Arc<dyn handles::KObject>> = Vec::new();
                let mut ready = Vec::new();
                loop {
                    wait_objs.clear();
                    wait_objs.push(Arc::clone(&wake_obj));
                    let mut earliest: Option<Instant> = None;
                    {
                        let mut armed = disp.armed.lock().unwrap();
                        let now = Instant::now();
                        let mut i = 0;
                        while i < armed.len() {
                            let entry = &armed[i];
                            if entry.wait.generation.load(Ordering::Acquire) != entry.generation {
                                armed.swap_remove(i);
                                continue;
                            }
                            // Limit outstanding callbacks from a permanently signaled
                            // manual-reset event. Returning workers wake us to retry.
                            let repeat = match &entry.wait.legacy {
                                Some(ctx) if !ctx.once => Some(ctx.milliseconds),
                                _ => None,
                            };
                            if repeat.is_some() && entry.wait.pending.state.lock().unwrap().0 >= MAX_POOL_WORKERS {
                                i += 1;
                                continue;
                            }
                            // Only consume the target while its live registration
                            // is protected by the dispatcher lock. An old snapshot
                            // may wake this loop but cannot consume a semaphore.
                            let result = handles::wait_for_duration(
                                std::slice::from_ref(&entry.obj), false, Some(Duration::ZERO), false,
                            );
                            let status = match result {
                                handles::WaitResult::Object(_) => WAIT_OBJECT_0,
                                handles::WaitResult::Abandoned(_) => WAIT_ABANDONED_0,
                                handles::WaitResult::Timeout => {
                                    if entry.deadline.is_none_or(|d| d > now) {
                                        wait_objs.push(Arc::clone(&entry.obj));
                                        if let Some(d) = entry.deadline {
                                            earliest = Some(earliest.map_or(d, |old| old.min(d)));
                                        }
                                        i += 1;
                                        continue;
                                    }
                                    WAIT_TIMEOUT
                                }
                                _ => WAIT_FAILED,
                            };
                            entry.wait.pending.inc();
                            ready.push((Arc::clone(&entry.wait), entry.generation, status));
                            if let Some(delay) = repeat {
                                armed[i].deadline = (delay != INFINITE)
                                    .then(|| now + Duration::from_millis(delay.into()));
                                i += 1;
                            } else {
                                armed.swap_remove(i);
                            }
                        }
                    }
                    if !ready.is_empty() {
                        for (wait, generation, status) in ready.drain(..) {
                            submit_wait_callback(wait, generation, status);
                        }
                        continue;
                    }
                    let timeout = earliest.map(|d| d.saturating_duration_since(Instant::now()));
                    handles::wait_for_dispatch_change_timeout(&wait_objs, timeout);
                }
            })
            .expect("spawn win32-tp-wait thread");
        disp
    })
}

fn disarm_wait(disp: &WaitDispatcher, ptr: *const TpWait) {
    let mut armed = disp.armed.lock().unwrap();
    let before = armed.len();
    armed.retain(|entry| Arc::as_ptr(&entry.wait) != ptr);
    if armed.len() != before {
        drop(armed);
        disp.wake.set();
    }
}

fn create_wait_inner(cb: WaitCb, ctx: *mut c_void, membership: Membership, legacy: Option<Arc<LegacyWaitCtx>>) -> *mut TpWait {
    let obj = Arc::new(TpWait {
        membership,
        cb,
        ctx: SendPtr(ctx),
        pending: Pending::new(),
        generation: AtomicU64::new(0),
        legacy,
    });
    let ptr = Arc::into_raw(obj.clone()) as *mut TpWait;
    obj.membership.register(ptr as usize, Kind::Wait, obj.ctx);
    ptr
}

pub unsafe extern "win64" fn CreateThreadpoolWait(cb: WaitCb, ctx: *mut c_void, env: *mut c_void) -> *mut TpWait {
    create_wait_inner(cb, ctx, Membership::from_env(env), None)
}

pub unsafe extern "win64" fn SetThreadpoolWait(w: *mut TpWait, h: HANDLE, timeout: *const FILETIME) {
    if w.is_null() {
        return;
    }
    let wait = clone_arc_from_raw(w);
    let obj = if h.is_null() {
        None
    } else {
        let found = handles::get(h).filter(|obj| obj.waitable().is_some());
        if found.is_none() {
            log::warn!("SetThreadpoolWait: invalid or non-waitable handle {h:p}");
        }
        found
    };
    let deadline = (obj.is_some() && !timeout.is_null()).then(|| filetime_deadline(timeout.read_unaligned()));
    let disp = wait_dispatcher();
    let mut armed = disp.armed.lock().unwrap();
    if wait.membership.is_closing() {
        return;
    }
    let generation = wait.generation.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    armed.retain(|entry| !Arc::ptr_eq(&entry.wait, &wait));
    if let Some(obj) = obj {
        armed.push(ArmedWait { wait, generation, obj, deadline });
    }
    drop(armed);
    disp.wake.set();
}

pub unsafe extern "win64" fn WaitForThreadpoolWaitCallbacks(w: *mut TpWait, cancel: BOOL) {
    if w.is_null() {
        return;
    }
    if cancel != 0 {
        // An armed wait may still signal later (Wine ntdll/tests/threadpool.c).
        cancel_queued(w as usize, &(*w).pending);
    }
    (*w).pending.wait_zero();
}

pub unsafe extern "win64" fn CloseThreadpoolWait(w: *mut TpWait) {
    if w.is_null() || !(*w).membership.take(w as usize) {
        return;
    }
    let arc = Arc::from_raw(w);
    arc.generation.fetch_add(1, Ordering::AcqRel);
    disarm_wait(wait_dispatcher(), Arc::as_ptr(&arc));
    drop(arc);
}

// ---------------------------------------------------------------------------
// Callback-instance helpers
// ---------------------------------------------------------------------------

// Wine keeps the first registration for each type of cleanup action.
pub unsafe extern "win64" fn SetEventWhenCallbackReturns(inst: *mut c_void, ev: HANDLE) {
    on_callback_return(inst, |ci| {
        if ci.event.is_null() {
            ci.event = ev;
        }
    });
}

pub unsafe extern "win64" fn LeaveCriticalSectionWhenCallbackReturns(
    inst: *mut c_void,
    cs: *mut crate::sync::CriticalSection,
) {
    on_callback_return(inst, |ci| {
        if ci.critical_section.is_null() {
            ci.critical_section = cs;
        }
    });
}

pub unsafe extern "win64" fn ReleaseMutexWhenCallbackReturns(inst: *mut c_void, mutex: HANDLE) {
    on_callback_return(inst, |ci| {
        if ci.mutex.is_null() {
            ci.mutex = mutex;
        }
    });
}

pub unsafe extern "win64" fn ReleaseSemaphoreWhenCallbackReturns(
    inst: *mut c_void,
    semaphore: HANDLE,
    count: u32,
) {
    on_callback_return(inst, |ci| {
        if ci.semaphore.is_null() {
            ci.semaphore = semaphore;
            ci.semaphore_count = count;
        }
    });
}

pub(super) fn free_library_on_return(inst: *mut c_void, module: HMODULE) {
    on_callback_return(inst, |ci| {
        if ci.library.is_null() {
            ci.library = module;
        }
    });
}

pub unsafe extern "win64" fn CallbackMayRunLong(_inst: *mut c_void) -> BOOL {
    maybe_spawn_overflow(pool());
    TRUE
}
pub unsafe extern "win64" fn DisassociateCurrentThreadFromCallback(_inst: *mut c_void) {}

pub unsafe extern "win64" fn CreateThreadpool(_r: *mut c_void) -> *mut c_void {
    // A distinct non-null token; all work goes to the shared pool.
    Box::into_raw(Box::new(0u64)) as *mut c_void
}
pub unsafe extern "win64" fn CloseThreadpool(p: *mut c_void) {
    if !p.is_null() {
        drop(Box::from_raw(p as *mut u64));
    }
}
pub unsafe extern "win64" fn SetThreadpoolThreadMaximum(_p: *mut c_void, _n: u32) {}
pub unsafe extern "win64" fn SetThreadpoolThreadMinimum(_p: *mut c_void, _n: u32) -> BOOL {
    TRUE
}
pub unsafe extern "win64" fn CreateThreadpoolCleanupGroup() -> *mut c_void {
    Arc::into_raw(Arc::new(cleanup::Group::default())) as *mut c_void
}
pub unsafe extern "win64" fn CloseThreadpoolCleanupGroupMembers(g: *mut c_void, cancel: BOOL, ctx: *mut c_void) {
    if !g.is_null() {
        (*g.cast::<cleanup::Group>()).drain(cancel, ctx);
    }
}

pub unsafe extern "win64" fn CloseThreadpoolCleanupGroup(g: *mut c_void) {
    if !g.is_null() {
        drop(Arc::from_raw(g.cast::<cleanup::Group>()));
    }
}

// ---------------------------------------------------------------------------
// Legacy timer queues & RegisterWaitForSingleObject
// ---------------------------------------------------------------------------

type WaitOrTimerCb = unsafe extern "win64" fn(*mut c_void, u8);

struct LegacyTimerCtx {
    cb: WaitOrTimerCb,
    param: SendPtr,
    queue: usize,
    queue_pending: Option<Arc<Pending>>,
}

struct LegacyWaitCtx {
    cb: WaitOrTimerCb,
    param: SendPtr,
    object: Arc<dyn handles::KObject>,
    milliseconds: u32,
    once: bool,
}

// Legacy handles are opaque to guests. Look them up before taking any Arc
// ownership so repeated cancellation and arbitrary guest values cannot turn
// into raw-pointer dereferences. Queue operations and admission serialize
// here. No waits or guest calls take place under this mutex.
struct LegacyHandles {
    next: usize,
    queues: BTreeMap<usize, Arc<Pending>>,
    timers: BTreeMap<usize, Arc<TpTimer>>,
    waits: BTreeMap<usize, Arc<TpWait>>,
}

impl LegacyHandles {
    fn new_handle(&mut self) -> usize {
        let id = self.next;
        self.next += 4;
        id
    }
}

static LEGACY: Mutex<LegacyHandles> = Mutex::new(LegacyHandles {
    next: 0x10001,
    queues: BTreeMap::new(),
    timers: BTreeMap::new(),
    waits: BTreeMap::new(),
});

fn legacy_error(error: u32) -> BOOL {
    crate::teb::set_last_error(error);
    FALSE
}

unsafe extern "win64" fn legacy_timer_trampoline(_inst: *mut c_void, ctx: *mut c_void, _timer: *mut c_void) {
    let c = &*(ctx as *const LegacyTimerCtx);
    crate::call_guest8(c.cb as usize, c.param.0 as u64, 1, 0, 0, 0, 0, 0, 0);
}

pub unsafe extern "win64" fn CreateTimerQueue() -> HANDLE {
    let mut registry = thread::defer_lock(&LEGACY);
    let id = registry.new_handle();
    registry.queues.insert(id, Arc::new(Pending::new()));
    id as HANDLE
}

pub unsafe extern "win64" fn CreateTimerQueueTimer(
    out_timer: *mut HANDLE,
    timer_queue: HANDLE,
    callback: Option<WaitOrTimerCb>,
    parameter: *mut c_void,
    due_time: u32,
    period: u32,
    flags: u32,
) -> BOOL {
    let ok = create_legacy_timer_inner(out_timer, timer_queue, callback, parameter, due_time, period, flags);
    if ok == FALSE && !out_timer.is_null() {
        out_timer.write_unaligned(std::ptr::null_mut());
    }
    ok
}

// Nt callers preserve the output on failure. Publish the successful handle
// before arming, so even a zero-delay guest callback can safely retrieve it.
pub(crate) unsafe fn create_legacy_timer_inner(
    out_timer: *mut HANDLE,
    timer_queue: HANDLE,
    callback: Option<WaitOrTimerCb>,
    parameter: *mut c_void,
    due_time: u32,
    period: u32,
    _flags: u32,
) -> BOOL {
    if out_timer.is_null() {
        return legacy_error(err::ERROR_INVALID_PARAMETER);
    }
    let Some(cb) = callback else {
        return legacy_error(err::ERROR_INVALID_PARAMETER);
    };
    let mut registry = thread::defer_lock(&LEGACY);
    let queue = timer_queue as usize;
    let queue_pending = registry.queues.get(&queue).cloned();
    if queue != 0 && queue_pending.is_none() {
        return legacy_error(err::ERROR_INVALID_HANDLE);
    }
    let ctx = Arc::new(LegacyTimerCtx {
        cb,
        param: SendPtr(parameter),
        queue,
        queue_pending,
    });
    let ctx_ptr = Arc::as_ptr(&ctx) as *mut c_void;
    let timer = Arc::from_raw(create_timer_inner(
        legacy_timer_trampoline,
        ctx_ptr,
        Membership::default(),
        Some(ctx),
    ));
    let id = registry.new_handle();
    out_timer.write_unaligned(id as HANDLE);
    let due = Instant::now() + Duration::from_millis(due_time.into());
    schedule_timer(&timer, Some(due), period, false);
    registry.timers.insert(id, timer);
    TRUE
}

pub unsafe extern "win64" fn ChangeTimerQueueTimer(
    _timer_queue: HANDLE,
    timer: HANDLE,
    due_time: u32,
    period: u32,
) -> BOOL {
    if timer.is_null() {
        return legacy_error(err::ERROR_INVALID_PARAMETER);
    }
    // Wine kernel32/tests/sync.c mixes default and non-default queue
    // arguments. Like RtlUpdateTimer, use the timer's actual queue.
    let registry = thread::defer_lock(&LEGACY);
    let Some(timer) = registry.timers.get(&(timer as usize)) else {
        return legacy_error(err::ERROR_INVALID_HANDLE);
    };
    let due = Instant::now() + Duration::from_millis(due_time.into());
    schedule_timer(timer, Some(due), period, true);
    TRUE
}

pub unsafe extern "win64" fn DeleteTimerQueueTimer(
    _timer_queue: HANDLE,
    timer: HANDLE,
    completion: HANDLE,
) -> BOOL {
    if timer.is_null() {
        return legacy_error(err::ERROR_INVALID_PARAMETER);
    }
    let Some(event) = completion_event(completion) else {
        return legacy_error(err::ERROR_INVALID_HANDLE);
    };
    let mut registry = thread::defer_lock(&LEGACY);
    let Some(timer) = registry.timers.remove(&(timer as usize)) else {
        return legacy_error(err::ERROR_INVALID_HANDLE);
    };
    schedule_timer(&timer, None, 0, false);
    drop(registry);
    timer.pending.complete(event, true)
}

pub unsafe extern "win64" fn CancelTimerQueueTimer(queue: HANDLE, timer: HANDLE) -> BOOL {
    DeleteTimerQueueTimer(queue, timer, std::ptr::null_mut())
}

pub unsafe extern "win64" fn DeleteTimerQueueEx(timer_queue: HANDLE, completion: HANDLE) -> BOOL {
    let Some(event) = completion_event(completion) else {
        return legacy_error(err::ERROR_INVALID_HANDLE);
    };
    let mut registry = thread::defer_lock(&LEGACY);
    let Some(pending) = registry.queues.remove(&(timer_queue as usize)) else {
        return legacy_error(err::ERROR_INVALID_HANDLE);
    };
    registry.timers.retain(|_, timer| {
        if matches!(&timer.legacy, Some(ctx) if ctx.queue == timer_queue as usize) {
            schedule_timer(timer, None, 0, false);
            false
        } else {
            true
        }
    });
    drop(registry);
    // Also includes callbacks whose individual timer was previously
    // deleted asynchronously, preserving the queue's lifetime guarantee.
    pending.complete(event, true)
}

pub unsafe extern "win64" fn DeleteTimerQueue(timer_queue: HANDLE) -> BOOL {
    DeleteTimerQueueEx(timer_queue, std::ptr::null_mut())
}

pub unsafe extern "win64" fn RegisterWaitForSingleObjectEx(
    object: HANDLE,
    callback: Option<WaitOrTimerCb>,
    context: *mut c_void,
    milliseconds: u32,
    flags: u32,
) -> HANDLE {
    let mut registered = std::ptr::null_mut();
    RegisterWaitForSingleObject(
        &mut registered,
        object,
        callback,
        context,
        milliseconds,
        flags,
    );
    registered
}

fn arm_legacy_wait(wait: &Arc<TpWait>) {
    let Some(ctx) = &wait.legacy else { return; };
    let generation = wait.generation.load(Ordering::Acquire);
    let disp = wait_dispatcher();
    let mut armed = disp.armed.lock().unwrap();
    if wait.generation.load(Ordering::Acquire) != generation {
        return;
    }
    let deadline = (ctx.milliseconds != INFINITE)
        .then(|| Instant::now() + Duration::from_millis(ctx.milliseconds.into()));
    armed.push(ArmedWait {
        wait: Arc::clone(wait),
        generation,
        obj: Arc::clone(&ctx.object),
        deadline,
    });
    drop(armed);
    disp.wake.set();
}

unsafe extern "win64" fn legacy_wait_trampoline(_inst: *mut c_void, ctx: *mut c_void, _wait: *mut c_void, wait_result: u32) {
    let c = &*(ctx as *const LegacyWaitCtx);
    let timed_out = (wait_result != WAIT_OBJECT_0) as u8;
    crate::call_guest8(c.cb as usize, c.param.0 as u64, timed_out as u64, 0, 0, 0, 0, 0, 0);
}

pub unsafe extern "win64" fn RegisterWaitForSingleObject(
    out_new_wait_object: *mut HANDLE,
    object: HANDLE,
    callback: Option<WaitOrTimerCb>,
    context: *mut c_void,
    milliseconds: u32,
    flags: u32,
) -> BOOL {
    let ok = register_wait_inner(out_new_wait_object, object, callback, context, milliseconds, flags);
    if ok == FALSE && !out_new_wait_object.is_null() {
        out_new_wait_object.write_unaligned(std::ptr::null_mut());
    }
    ok
}

// Nt callers preserve the output on failure. Publish the successful handle
// before arming, so even a zero-delay guest callback can safely retrieve it.
pub(crate) unsafe fn register_wait_inner(
    out_new_wait_object: *mut HANDLE,
    object: HANDLE,
    callback: Option<WaitOrTimerCb>,
    context: *mut c_void,
    milliseconds: u32,
    flags: u32,
) -> BOOL {
    const WT_EXECUTEONLYONCE: u32 = 8;
    if out_new_wait_object.is_null() {
        return legacy_error(err::ERROR_INVALID_PARAMETER);
    }
    let Some(cb) = callback else {
        return legacy_error(err::ERROR_INVALID_PARAMETER);
    };
    let Some(object) = handles::get(object).filter(|obj| obj.waitable().is_some()) else {
        return legacy_error(err::ERROR_INVALID_HANDLE);
    };
    let ctx = Arc::new(LegacyWaitCtx {
        cb,
        param: SendPtr(context),
        object,
        milliseconds,
        once: flags & WT_EXECUTEONLYONCE != 0,
    });
    let ctx_ptr = Arc::as_ptr(&ctx) as *mut c_void;
    let wait = Arc::from_raw(create_wait_inner(
        legacy_wait_trampoline,
        ctx_ptr,
        Membership::default(),
        Some(ctx),
    ));
    let mut registry = thread::defer_lock(&LEGACY);
    let id = registry.new_handle();
    out_new_wait_object.write_unaligned(id as HANDLE);
    arm_legacy_wait(&wait);
    registry.waits.insert(id, wait);
    TRUE
}

pub unsafe extern "win64" fn UnregisterWaitEx(wait_handle: HANDLE, completion: HANDLE) -> BOOL {
    let Some(event) = completion_event(completion) else {
        return legacy_error(err::ERROR_INVALID_HANDLE);
    };
    let Some(wait) = thread::defer_lock(&LEGACY)
        .waits
        .remove(&(wait_handle as usize))
    else {
        return legacy_error(err::ERROR_INVALID_HANDLE);
    };
    wait.generation.fetch_add(1, Ordering::AcqRel);
    disarm_wait(wait_dispatcher(), Arc::as_ptr(&wait));
    if matches!(&event, Completion::Synchronous) {
        cancel_queued(Arc::as_ptr(&wait) as usize, &wait.pending);
    }
    wait.pending.complete(event, false)
}

pub unsafe extern "win64" fn UnregisterWait(wait_handle: HANDLE) -> BOOL {
    UnregisterWaitEx(wait_handle, std::ptr::null_mut())
}

// ---------------------------------------------------------------------------
// Threadpool I/O (CreateThreadpoolIo / StartThreadpoolIo / CancelThreadpoolIo)
// ---------------------------------------------------------------------------

struct TpIoState {
    /// Started I/O operations (`StartThreadpoolIo`) that have not yet transitioned
    /// into a queued callback or been cancelled via `CancelThreadpoolIo`.
    pending_io: usize,
    /// Completion callbacks queued on the threadpool worker queue (not yet started).
    queued_callbacks: usize,
    /// Completion callbacks currently executing on a threadpool worker thread.
    running_callbacks: usize,
    /// Monotonic generation bumped by `WaitForThreadpoolIoCallbacks(pio, TRUE)` to
    /// cancel queued (not-yet-started) callbacks.
    generation: u64,
    /// Number of threads currently inside `WaitForThreadpoolIoCallbacks(pio, TRUE)`.
    cancel_waiters: usize,
}

impl TpIoState {
    fn is_idle(&self) -> bool {
        self.pending_io == 0 && self.queued_callbacks == 0 && self.running_callbacks == 0
    }
}

pub struct TpIo {
    membership: Membership,
    file: SendPtr,
    cb: usize,
    ctx: SendPtr,
    state: Mutex<TpIoState>,
    cv: Condvar,
}

impl TpIo {
    /// Dispatch a completed overlapped I/O operation onto the threadpool if
    /// `StartThreadpoolIo` was called (`pending_io > 0`).
    ///
    /// Exact Windows `PTP_WIN32_IO_CALLBACK` signature:
    /// `void CALLBACK IoCompletionCallback(PTP_CALLBACK_INSTANCE Instance, PVOID Context,
    ///  PVOID Overlapped, ULONG IoResult, ULONG_PTR NumberOfBytesTransferred, PTP_IO Io)`
    pub(crate) fn dispatch_completion(
        self: &Arc<Self>,
        overlapped: usize,
        io_result_win32: u32,
        bytes: usize,
    ) -> bool {
        let gen = {
            let mut st = self.state.lock().unwrap();
            if st.pending_io == 0 {
                return false;
            }
            st.pending_io -= 1;
            if st.cancel_waiters > 0 {
                // Active `WaitForThreadpoolIoCallbacks(pio, TRUE)` cancels callbacks that
                // have not yet started to execute without cancelling the underlying I/O.
                if st.is_idle() {
                    self.cv.notify_all();
                }
                return true;
            }
            // Atomically hand off `pending_io` -> `queued_callbacks` under the same lock
            // so `WaitForThreadpoolIoCallbacks(pio, FALSE)` can never observe an idle gap.
            st.queued_callbacks += 1;
            st.generation
        };
        let arc = Arc::clone(self);
        let raw = Arc::as_ptr(&arc) as u64;
        submit(Box::new(move || {
            let should_run = {
                let mut st = arc.state.lock().unwrap();
                if st.generation != gen {
                    // Already cancelled & removed from `queued_callbacks` by `WaitForThreadpoolIoCallbacks(pio, TRUE)`.
                    false
                } else {
                    st.queued_callbacks -= 1;
                    st.running_callbacks += 1;
                    true
                }
            };
            if !should_run {
                return;
            }
            unsafe {
                with_callback_instance(|inst| {
                    crate::call_guest8(
                        arc.cb,
                        inst as u64,
                        arc.ctx.0 as u64,
                        overlapped as u64,
                        io_result_win32 as u64,
                        bytes as u64,
                        raw,
                        0,
                        0,
                    );
                });
            }
            let mut st = arc.state.lock().unwrap();
            st.running_callbacks -= 1;
            if st.is_idle() {
                arc.cv.notify_all();
            }
        }));
        true
    }
}

pub unsafe extern "win64" fn CreateThreadpoolIo(
    fl: HANDLE,
    pfnio: *const c_void,
    pv: *mut c_void,
    pcbe: *mut c_void,
) -> *mut TpIo {
    if fl.is_null() || fl == INVALID_HANDLE_VALUE || pfnio.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let arc = Arc::new(TpIo {
        membership: Membership::from_env(pcbe),
        file: SendPtr(fl),
        cb: pfnio as usize,
        ctx: SendPtr(pv),
        state: Mutex::new(TpIoState {
            pending_io: 0,
            queued_callbacks: 0,
            running_callbacks: 0,
            generation: 0,
            cancel_waiters: 0,
        }),
        cv: Condvar::new(),
    });
    if let Err(e) = crate::kernel32::file::bind_threadpool_io(fl, Arc::clone(&arc)) {
        crate::teb::set_last_error(e);
        return std::ptr::null_mut();
    }
    let ptr = Arc::into_raw(arc.clone()) as *mut TpIo;
    arc.membership.register(ptr as usize, Kind::Io, arc.ctx);
    ptr
}

pub unsafe extern "win64" fn StartThreadpoolIo(pio: *mut TpIo) {
    if !pio.is_null() {
        let mut state = (*pio).state.lock().unwrap();
        if !(*pio).membership.is_closing() {
            state.pending_io += 1;
        }
    }
}

pub unsafe extern "win64" fn CancelThreadpoolIo(pio: *mut TpIo) {
    if !pio.is_null() {
        let mut st = (*pio).state.lock().unwrap();
        st.pending_io = st.pending_io.saturating_sub(1);
        if st.is_idle() {
            (*pio).cv.notify_all();
        }
    }
}

pub unsafe extern "win64" fn WaitForThreadpoolIoCallbacks(pio: *mut TpIo, cancel_pending: BOOL) {
    if pio.is_null() {
        return;
    }
    let cancel = cancel_pending != 0;
    let mut st = (*pio).state.lock().unwrap();
    if cancel {
        // Per Win32 docs: `fCancelPendingCallbacks == TRUE` cancels queued callbacks that
        // have not yet started to execute, and does NOT cancel underlying pending I/O.
        st.cancel_waiters += 1;
        if st.queued_callbacks > 0 {
            st.generation = st.generation.wrapping_add(1);
            st.queued_callbacks = 0;
            if st.is_idle() {
                (*pio).cv.notify_all();
            }
        }
    }
    while !st.is_idle() {
        st = (*pio).cv.wait(st).unwrap();
    }
    if cancel {
        st.cancel_waiters -= 1;
    }
}

pub unsafe extern "win64" fn CloseThreadpoolIo(pio: *mut TpIo) {
    if !pio.is_null() && (*pio).membership.take(pio as usize) {
        let arc = Arc::from_raw(pio);
        crate::kernel32::file::unbind_threadpool_io(arc.file.0, &arc);
        drop(arc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_shutdown_detaches_pending_io_and_prevents_callback_rearming() {
        use crate::kernel32::file::{handle_has_completion_sink, CreatePipe};
        use crate::kernel32::threads::{CloseHandle, CreateEventW};
        use std::ptr::{null, null_mut};
        unsafe extern "win64" fn timer_cb(_: HANDLE, _: HANDLE, _: HANDLE) {}
        unsafe extern "win64" fn wait_cb(_: HANDLE, _: HANDLE, _: HANDLE, _: u32) {}
        unsafe extern "win64" fn io_cb(_: HANDLE, _: HANDLE, _: HANDLE, _: u32, _: usize, _: HANDLE) {}
        unsafe {
            let group = CreateThreadpoolCleanupGroup();
            let mut raw = [0u8; 73];
            let env = raw.as_mut_ptr().add(1);
            env.cast::<u32>().write_unaligned(3);
            env.add(16).cast::<HANDLE>().write_unaligned(group);
            let mut rd = null_mut();
            let mut wr = null_mut();
            assert_eq!(CreatePipe(&mut rd, &mut wr, null_mut(), 0), TRUE);
            let source = CreateEventW(null_mut(), TRUE, FALSE, null());
            let timer = CreateThreadpoolTimer(timer_cb, null_mut(), env.cast());
            let wait = CreateThreadpoolWait(wait_cb, null_mut(), env.cast());
            let io = CreateThreadpoolIo(rd, io_cb as *const c_void, null_mut(), env.cast());
            assert!(!io.is_null());
            // Keep test-only references, just as an executing callback does.
            let timer_ref = clone_arc_from_raw(timer);
            let wait_ref = clone_arc_from_raw(wait);
            let io_ref = clone_arc_from_raw(io);
            SetThreadpoolWait(wait, source, null());
            StartThreadpoolIo(io);
            assert_eq!(io_ref.state.lock().unwrap().pending_io, 1);
            CloseThreadpoolCleanupGroupMembers(group, TRUE, null_mut());
            assert!(!handle_has_completion_sink(rd));
            assert!(!io_ref.dispatch_completion(0, 0, 0));
            StartThreadpoolIo(io);
            assert!(io_ref.state.lock().unwrap().is_idle());
            assert!(timer_ref.membership.is_closing() && wait_ref.membership.is_closing());
            let far = FILETIME::from_u64((-600_000_000i64) as u64);
            SetThreadpoolTimer(timer, &far, 0, 0);
            SetThreadpoolWait(wait, source, null());
            assert_eq!(IsThreadpoolTimerSet(timer), FALSE);
            assert!(!wait_dispatcher()
                .armed
                .lock()
                .unwrap()
                .iter()
                .any(|entry| Arc::ptr_eq(&entry.wait, &wait_ref)));
            CloseThreadpoolCleanupGroup(group);
            for handle in [rd, wr, source] {
                assert_eq!(CloseHandle(handle), TRUE);
            }
        }
    }

    #[test]
    fn unregistered_wait_cannot_consume_a_later_auto_reset_signal() {
        use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent, WaitForSingleObject};
        use std::ptr::{null, null_mut};
        unsafe extern "win64" fn unused(_: HANDLE, _: u8) {}
        unsafe {
            let source = CreateEventW(null_mut(), FALSE, FALSE, null());
            for _ in 0..64 {
                let registration =
                    RegisterWaitForSingleObjectEx(source, Some(unused), null_mut(), INFINITE, 8);
                assert!(!registration.is_null());
                assert_eq!(UnregisterWaitEx(registration, INVALID_HANDLE_VALUE), TRUE);
                assert_eq!(SetEvent(source), TRUE);
                assert_eq!(WaitForSingleObject(source, 0), WAIT_OBJECT_0);
            }
            assert_eq!(CloseHandle(source), TRUE);
        }
    }

    #[test]
    fn callback_cleanup_is_deferred_first_registration_wins_and_failures_stop_cleanup() {
        use super::super::threads::{CloseHandle, CreateEventW, CreateSemaphoreW, WaitForSingleObject};
        use std::ptr::{null, null_mut};
        unsafe {
            let semaphore = CreateSemaphoreW(null_mut(), 0, 3, null());
            let first = CreateEventW(null_mut(), TRUE, FALSE, null());
            let second = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!semaphore.is_null() && !first.is_null() && !second.is_null());
            let mut bytes = [0u8; 48];
            let cs = bytes.as_mut_ptr().add(1).cast::<crate::sync::CriticalSection>();
            crate::sync::InitializeCriticalSection(cs);
            crate::sync::EnterCriticalSection(cs);
            with_callback_instance(|inst| {
                SetEventWhenCallbackReturns(1usize as HANDLE, second);
                SetEventWhenCallbackReturns(inst, first);
                SetEventWhenCallbackReturns(inst, second);
                ReleaseSemaphoreWhenCallbackReturns(inst, semaphore, 2);
                ReleaseSemaphoreWhenCallbackReturns(inst, semaphore, 1);
                LeaveCriticalSectionWhenCallbackReturns(inst, cs);
                assert_eq!(WaitForSingleObject(first, 0), WAIT_TIMEOUT);
                assert_eq!(WaitForSingleObject(semaphore, 0), WAIT_TIMEOUT);
                assert_eq!(bytes.as_ptr().add(13).cast::<i32>().read_unaligned(), 1);
            });
            assert_eq!(bytes.as_ptr().add(13).cast::<i32>().read_unaligned(), 0);
            crate::sync::DeleteCriticalSection(cs);
            assert_eq!(WaitForSingleObject(first, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(second, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(semaphore, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(semaphore, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(semaphore, 0), WAIT_TIMEOUT);
            with_callback_instance(|inst| {
                ReleaseMutexWhenCallbackReturns(inst, INVALID_HANDLE_VALUE);
                SetEventWhenCallbackReturns(inst, second);
            });
            assert_eq!(WaitForSingleObject(second, 0), WAIT_TIMEOUT);
            for handle in [first, second, semaphore] {
                assert_eq!(CloseHandle(handle), TRUE);
            }
        }
    }

    #[test]
    fn set_timer_ex_returns_previous_state_for_unaligned_deadline_and_cancel() {
        unsafe extern "win64" fn unused(_: *mut c_void, _: *mut c_void, _: *mut c_void) {}
        unsafe {
            let timer = CreateThreadpoolTimer(unused, std::ptr::null_mut(), std::ptr::null_mut());
            let mut raw = [0u8; 9];
            let due = raw.as_mut_ptr().add(1).cast::<FILETIME>();
            due.write_unaligned(FILETIME::from_u64((-600_000_000i64) as u64));
            assert_eq!(SetThreadpoolTimerEx(timer, due, 0, 0), FALSE);
            assert_eq!(IsThreadpoolTimerSet(timer), TRUE);
            WaitForThreadpoolTimerCallbacks(timer, TRUE);
            assert_eq!(IsThreadpoolTimerSet(timer), TRUE);
            assert_eq!(SetThreadpoolTimerEx(timer, due, 250, 0), TRUE);
            assert_eq!(SetThreadpoolTimerEx(timer, std::ptr::null(), 0, 0), TRUE);
            assert_eq!(SetThreadpoolTimerEx(timer, std::ptr::null(), 0, 0), FALSE);
            assert_eq!(IsThreadpoolTimerSet(timer), FALSE);
            CloseThreadpoolTimer(timer);
        }
    }

    #[test]
    fn legacy_timer_delete_defers_both_timer_and_queue_completion() {
        use super::super::threads::{CloseHandle, CreateEventW, SetEvent, WaitForSingleObject};
        use std::ptr::{null, null_mut};
        unsafe extern "win64" fn blocking(ctx: *mut c_void, timed_out: u8) {
            let [entered, release] = ctx.cast::<[HANDLE; 2]>().read_unaligned();
            if timed_out != 0 {
                SetEvent(entered);
                WaitForSingleObject(release, 5_000);
            }
        }
        unsafe {
            let entered = CreateEventW(null_mut(), TRUE, FALSE, null());
            let release = CreateEventW(null_mut(), TRUE, FALSE, null());
            let timer_done = CreateEventW(null_mut(), TRUE, FALSE, null());
            let queue_done = CreateEventW(null_mut(), TRUE, FALSE, null());
            let mut context = [entered, release];
            let q = CreateTimerQueue();
            let mut buf = [0x55u8; 10];
            let out = buf.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(
                CreateTimerQueueTimer(
                    out,
                    q,
                    Some(blocking),
                    context.as_mut_ptr().cast(),
                    60_000,
                    0,
                    0
                ),
                TRUE
            );
            let timer = out.read_unaligned();
            assert_eq!((buf[0], buf[9]), (0x55, 0x55));
            assert_eq!(ChangeTimerQueueTimer(null_mut(), timer, 0, 0), TRUE);
            assert_eq!(WaitForSingleObject(entered, 5_000), WAIT_OBJECT_0);
            assert_eq!(DeleteTimerQueueTimer(q, timer, timer_done), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(DeleteTimerQueueEx(q, queue_done), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(WaitForSingleObject(timer_done, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(queue_done, 0), WAIT_TIMEOUT);
            assert_eq!(SetEvent(release), TRUE);
            assert_eq!(WaitForSingleObject(timer_done, 5_000), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(queue_done, 5_000), WAIT_OBJECT_0);
            assert_eq!(CancelTimerQueueTimer(q, timer), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(DeleteTimerQueue(q), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            for h in [entered, release, timer_done, queue_done] {
                CloseHandle(h);
            }
        }
    }

    #[test]
    fn timer_queue_deletion_cancels_members_and_preserves_default_queue() {
        use std::ptr::null_mut;
        unsafe extern "win64" fn unused(_: *mut c_void, _: u8) {}
        unsafe {
            let q = CreateTimerQueue();
            let mut member = null_mut();
            let mut default = null_mut();
            assert_eq!(
                CreateTimerQueueTimer(&mut member, q, Some(unused), null_mut(), 60_000, 0, 0),
                TRUE
            );
            assert_eq!(
                CreateTimerQueueTimer(
                    &mut default,
                    null_mut(),
                    Some(unused),
                    null_mut(),
                    60_000,
                    0,
                    0
                ),
                TRUE
            );
            assert_eq!(DeleteTimerQueueEx(q, INVALID_HANDLE_VALUE), TRUE);
            assert_eq!(ChangeTimerQueueTimer(null_mut(), member, 0, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                CreateTimerQueueTimer(&mut member, q, Some(unused), null_mut(), 60_000, 0, 0),
                FALSE
            );
            assert!(member.is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(ChangeTimerQueueTimer(null_mut(), default, 60_000, 0), TRUE);
            assert_eq!(CancelTimerQueueTimer(null_mut(), default), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(
                DeleteTimerQueueTimer(null_mut(), default, INVALID_HANDLE_VALUE),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(DeleteTimerQueue(null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn legacy_wait_rearms_and_defers_completion_while_running() {
        use super::super::threads::{CloseHandle, CreateEventW, SetEvent, WaitForSingleObject};
        use std::ptr::{null, null_mut};
        unsafe extern "win64" fn blocking(ctx: *mut c_void, timed_out: u8) {
            let [entered, release] = ctx.cast::<[HANDLE; 2]>().read_unaligned();
            if timed_out == 0 {
                SetEvent(entered);
                WaitForSingleObject(release, 5_000);
            }
        }
        unsafe {
            let source = CreateEventW(null_mut(), FALSE, FALSE, null());
            let entered = CreateEventW(null_mut(), FALSE, FALSE, null());
            let release = CreateEventW(null_mut(), TRUE, FALSE, null());
            let complete = CreateEventW(null_mut(), TRUE, FALSE, null());
            let mut context = [entered, release];
            let mut buf = [0xa5u8; 10];
            let out = buf.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(
                RegisterWaitForSingleObject(
                    out,
                    source,
                    Some(blocking),
                    context.as_mut_ptr().cast(),
                    INFINITE,
                    0
                ),
                TRUE
            );
            let wait = out.read_unaligned();
            assert_eq!((buf[0], buf[9]), (0xa5, 0xa5));
            assert_eq!(SetEvent(source), TRUE);
            assert_eq!(WaitForSingleObject(entered, 5_000), WAIT_OBJECT_0);
            // A second signal can enter another callback before the first returns.
            assert_eq!(SetEvent(source), TRUE);
            assert_eq!(WaitForSingleObject(entered, 5_000), WAIT_OBJECT_0);
            assert_eq!(UnregisterWaitEx(wait, complete), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_IO_PENDING);
            assert_eq!(WaitForSingleObject(complete, 0), WAIT_TIMEOUT);
            assert_eq!(SetEvent(release), TRUE);
            assert_eq!(WaitForSingleObject(complete, 5_000), WAIT_OBJECT_0);
            assert_eq!(UnregisterWait(wait), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(UnregisterWait(null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            for h in [source, entered, release, complete] {
                CloseHandle(h);
            }
        }
    }

    #[test]
    fn register_wait_ex_reports_errors_and_dispatches_signaled_object() {
        use super::super::threads::{CloseHandle, CreateEventW, SetEvent, WaitForSingleObject};
        use std::ptr::{null, null_mut};
        unsafe extern "win64" fn callback(ctx: *mut c_void, timed_out: u8) {
            if timed_out == 0 {
                SetEvent(ctx);
            }
        }
        unsafe {
            let source = CreateEventW(null_mut(), FALSE, TRUE, null());
            let done = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(RegisterWaitForSingleObjectEx(source, None, done, 0, 8).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(RegisterWaitForSingleObjectEx(null_mut(), Some(callback), done, 0, 8).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            let wait = RegisterWaitForSingleObjectEx(source, Some(callback), done, INFINITE, 8);
            assert!(!wait.is_null());
            assert_eq!(WaitForSingleObject(done, 5_000), WAIT_OBJECT_0);
            assert_eq!(UnregisterWaitEx(wait, INVALID_HANDLE_VALUE), TRUE);
            assert_eq!(CloseHandle(source), TRUE);
            assert_eq!(CloseHandle(done), TRUE);
        }
    }

    #[test]
    fn threadpool_io_lifecycle() {
        use crate::kernel32::file::{CreateIoCompletionPort, CreatePipe, INVALID_HANDLE_VALUE};
        use crate::kernel32::threads::CloseHandle;
        unsafe {
            assert!(CreateThreadpoolIo(std::ptr::null_mut(), 0x1000 as *const c_void, std::ptr::null_mut(), std::ptr::null_mut()).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Bogus handle must fail with ERROR_INVALID_HANDLE.
            assert!(CreateThreadpoolIo(0x123456 as HANDLE, 0x1000 as *const c_void, std::ptr::null_mut(), std::ptr::null_mut()).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            let mut rd: HANDLE = std::ptr::null_mut();
            let mut wr: HANDLE = std::ptr::null_mut();
            assert_eq!(CreatePipe(&mut rd, &mut wr, std::ptr::null_mut(), 0), TRUE);

            let pio = CreateThreadpoolIo(rd, 0x1000 as *const c_void, std::ptr::null_mut(), std::ptr::null_mut());
            assert!(!pio.is_null());
            // Cannot bind a second TpIo or an IOCP to the same handle while bound.
            assert!(CreateThreadpoolIo(rd, 0x1000 as *const c_void, std::ptr::null_mut(), std::ptr::null_mut()).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(CreateIoCompletionPort(rd, std::ptr::null_mut(), 0x42, 0).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            StartThreadpoolIo(pio);
            assert_eq!((*pio).state.lock().unwrap().pending_io, 1);
            CancelThreadpoolIo(pio);
            assert_eq!((*pio).state.lock().unwrap().pending_io, 0);
            StartThreadpoolIo(pio);
            CancelThreadpoolIo(pio);
            WaitForThreadpoolIoCallbacks(pio, TRUE);
            assert_eq!((*pio).state.lock().unwrap().pending_io, 0);
            CloseThreadpoolIo(pio);

            // After CloseThreadpoolIo, handle is detached and can bind an IOCP cleanly.
            let iocp = CreateIoCompletionPort(rd, std::ptr::null_mut(), 0x99, 0);
            assert!(!iocp.is_null() && iocp != INVALID_HANDLE_VALUE);
            assert_eq!(CloseHandle(iocp), TRUE);
            assert_eq!(CloseHandle(rd), TRUE);
            assert_eq!(CloseHandle(wr), TRUE);
        }
    }

    #[test]
    fn threadpool_io_real_callback_six_args_cancel_and_wait() {
        use crate::kernel32::file::{
            complete_overlapped_io, handle_has_completion_sink, register_external_io_handle,
            unregister_external_io_handle, CreatePipe, ReadFile, WriteFile, OVERLAPPED,
            STATUS_CANCELLED, STATUS_SUCCESS,
        };
        use crate::kernel32::threads::CloseHandle;
        use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize};

        struct IoCbState {
            calls: AtomicU32,
            saw_inst_nonnull: AtomicBool,
            last_ov: AtomicUsize,
            last_err: AtomicU32,
            last_bytes: AtomicUsize,
            last_pio: AtomicUsize,
            slow_delay_ms: AtomicU32,
            slow_done: AtomicBool,
        }

        unsafe extern "win64" fn io_cb(
            inst: *mut c_void,
            ctx: *mut c_void,
            ov: *mut c_void,
            io_result: u32,
            bytes: usize,
            pio: *mut c_void,
        ) {
            let st = &*(ctx as *const IoCbState);
            let delay = st.slow_delay_ms.load(Ordering::Acquire);
            if delay > 0 {
                std::thread::sleep(Duration::from_millis(delay as u64));
                st.slow_done.store(true, Ordering::Release);
            }
            st.saw_inst_nonnull.store(!inst.is_null(), Ordering::Release);
            st.last_ov.store(ov as usize, Ordering::Release);
            st.last_err.store(io_result, Ordering::Release);
            st.last_bytes.store(bytes, Ordering::Release);
            st.last_pio.store(pio as usize, Ordering::Release);
            st.calls.fetch_add(1, Ordering::AcqRel);
        }

        unsafe {
            let st = Box::new(IoCbState {
                calls: AtomicU32::new(0),
                saw_inst_nonnull: AtomicBool::new(false),
                last_ov: AtomicUsize::new(0),
                last_err: AtomicU32::new(u32::MAX),
                last_bytes: AtomicUsize::new(0),
                last_pio: AtomicUsize::new(0),
                slow_delay_ms: AtomicU32::new(0),
                slow_done: AtomicBool::new(false),
            });

            // 1. FileObj (pipe) with real async overlapped ReadFile -> TpIo callback.
            let mut rd: HANDLE = std::ptr::null_mut();
            let mut wr: HANDLE = std::ptr::null_mut();
            assert_eq!(CreatePipe(&mut rd, &mut wr, std::ptr::null_mut(), 0), TRUE);
            let pio = CreateThreadpoolIo(
                rd,
                io_cb as *const c_void,
                &*st as *const IoCbState as *mut c_void,
                std::ptr::null_mut(),
            );
            assert!(!pio.is_null());
            assert!(handle_has_completion_sink(rd));

            let mut ov: OVERLAPPED = std::mem::zeroed();
            let mut rbuf = [0u8; 16];
            let mut got = 0u32;
            StartThreadpoolIo(pio);
            assert_eq!(ReadFile(rd, rbuf.as_mut_ptr() as *mut c_void, 16, &mut got, &mut ov), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_IO_PENDING);

            let msg = b"tpio-hello";
            let mut w = 0u32;
            assert_eq!(WriteFile(wr, msg.as_ptr() as *const c_void, msg.len() as u32, &mut w, std::ptr::null_mut()), TRUE);

            // Wait for callback to run and verify all 6 arguments.
            let deadline = Instant::now() + Duration::from_secs(3);
            while st.calls.load(Ordering::Acquire) == 0 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            WaitForThreadpoolIoCallbacks(pio, FALSE);
            assert_eq!(st.calls.load(Ordering::Acquire), 1);
            assert!(st.saw_inst_nonnull.load(Ordering::Acquire));
            assert_eq!(st.last_ov.load(Ordering::Acquire), &mut ov as *mut OVERLAPPED as usize);
            assert_eq!(st.last_err.load(Ordering::Acquire), 0);
            assert_eq!(st.last_bytes.load(Ordering::Acquire), msg.len());
            assert_eq!(st.last_pio.load(Ordering::Acquire), pio as usize);
            assert_eq!(&rbuf[..msg.len()], msg);

            // 2. CancelThreadpoolIo prevents callback dispatch when pending drops to 0.
            StartThreadpoolIo(pio);
            CancelThreadpoolIo(pio);
            let mut ov2: OVERLAPPED = std::mem::zeroed();
            assert_eq!(WriteFile(wr, b"abc".as_ptr() as *const c_void, 3, &mut w, std::ptr::null_mut()), TRUE);
            assert_eq!(ReadFile(rd, rbuf.as_mut_ptr() as *mut c_void, 3, &mut got, &mut ov2), TRUE);
            WaitForThreadpoolIoCallbacks(pio, FALSE);
            assert_eq!(st.calls.load(Ordering::Acquire), 1, "cancelled StartThreadpoolIo must not invoke callback");

            // 3. WaitForThreadpoolIoCallbacks blocks until an active slow callback completes.
            st.slow_delay_ms.store(40, Ordering::Release);
            st.slow_done.store(false, Ordering::Release);
            let mut ov3: OVERLAPPED = std::mem::zeroed();
            StartThreadpoolIo(pio);
            assert_eq!(WriteFile(wr, b"slow".as_ptr() as *const c_void, 4, &mut w, std::ptr::null_mut()), TRUE);
            assert_eq!(ReadFile(rd, rbuf.as_mut_ptr() as *mut c_void, 4, &mut got, &mut ov3), TRUE);
            WaitForThreadpoolIoCallbacks(pio, FALSE);
            assert!(st.slow_done.load(Ordering::Acquire), "WaitForThreadpoolIoCallbacks returned before active callback finished");
            assert_eq!(st.calls.load(Ordering::Acquire), 2);
            st.slow_delay_ms.store(0, Ordering::Release);

            CloseThreadpoolIo(pio);
            assert_eq!(CloseHandle(rd), TRUE);
            assert_eq!(CloseHandle(wr), TRUE);

            // 4. Registered external handle (like a Winsock SOCKET) also binds to TpIo and delivers IoResult.
            let fake_sock = 0x7777_0004usize as HANDLE;
            register_external_io_handle(fake_sock);
            let pio_ext = CreateThreadpoolIo(
                fake_sock,
                io_cb as *const c_void,
                &*st as *const IoCbState as *mut c_void,
                std::ptr::null_mut(),
            );
            assert!(!pio_ext.is_null());
            assert!(handle_has_completion_sink(fake_sock));
            let mut ov_ext: OVERLAPPED = std::mem::zeroed();
            StartThreadpoolIo(pio_ext);
            assert!(complete_overlapped_io(fake_sock, &mut ov_ext, STATUS_CANCELLED, 0, false));
            WaitForThreadpoolIoCallbacks(pio_ext, FALSE);
            assert_eq!(st.calls.load(Ordering::Acquire), 3);
            assert_eq!(st.last_ov.load(Ordering::Acquire), &mut ov_ext as *mut OVERLAPPED as usize);
            assert_eq!(st.last_err.load(Ordering::Acquire), 995); // ERROR_OPERATION_ABORTED
            assert_eq!(st.last_bytes.load(Ordering::Acquire), 0);
            assert_eq!(st.last_pio.load(Ordering::Acquire), pio_ext as usize);

            // Also verify STATUS_SUCCESS on external handle.
            StartThreadpoolIo(pio_ext);
            assert!(complete_overlapped_io(fake_sock, &mut ov_ext, STATUS_SUCCESS, 128, false));
            WaitForThreadpoolIoCallbacks(pio_ext, FALSE);
            assert_eq!(st.calls.load(Ordering::Acquire), 4);
            assert_eq!(st.last_err.load(Ordering::Acquire), 0);
            assert_eq!(st.last_bytes.load(Ordering::Acquire), 128);

            CloseThreadpoolIo(pio_ext);
            unregister_external_io_handle(fake_sock);
        }
    }

    #[test]
    fn set_threadpool_wait_cancel_rearm_no_leak() {
        use crate::kernel32::threads::{CloseHandle, CreateEventW, ResetEvent, SetEvent, WaitForSingleObject};
        use std::sync::atomic::AtomicU32;

        struct WaitCtx {
            complete: usize,
            count: AtomicU32,
            last_res: AtomicU32,
        }
        unsafe extern "win64" fn on_wait(
            _inst: *mut c_void,
            ctx: *mut c_void,
            _wait: *mut c_void,
            wait_res: u32,
        ) {
            let c = &*(ctx as *const WaitCtx);
            c.last_res.store(wait_res, Ordering::Release);
            c.count.fetch_add(1, Ordering::AcqRel);
            SetEvent(c.complete as HANDLE);
        }

        unsafe {
            let complete = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
            let ctx = Box::new(WaitCtx {
                complete: complete as usize,
                count: AtomicU32::new(0),
                last_res: AtomicU32::new(u32::MAX),
            });
            let ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            assert!(!ev.is_null());
            let w = CreateThreadpoolWait(on_wait, &*ctx as *const WaitCtx as *mut c_void, std::ptr::null_mut());
            assert!(!w.is_null());

            // 150 arm -> re-arm/cancel cycles must reuse the single dispatcher with zero slot/thread leaks.
            for _ in 0..150 {
                SetThreadpoolWait(w, ev, std::ptr::null());
                SetThreadpoolWait(w, std::ptr::null_mut(), std::ptr::null());
            }
            WaitForThreadpoolWaitCallbacks(w, TRUE);
            assert_eq!(ctx.count.load(Ordering::Acquire), 0);

            // Real signaled trigger.
            SetThreadpoolWait(w, ev, std::ptr::null());
            // Neither drain waits for a future signal or cancels the armed
            // registration. Synchronize on the callback before draining it.
            WaitForThreadpoolWaitCallbacks(w, FALSE);
            WaitForThreadpoolWaitCallbacks(w, TRUE);
            assert_eq!(SetEvent(ev), TRUE);
            assert_eq!(WaitForSingleObject(complete, 5_000), WAIT_OBJECT_0);
            WaitForThreadpoolWaitCallbacks(w, FALSE);
            assert_eq!(ctx.count.load(Ordering::Acquire), 1);
            assert_eq!(ctx.last_res.load(Ordering::Acquire), WAIT_OBJECT_0);

            // Real timeout trigger (10 ms relative).
            assert_eq!(ResetEvent(ev), TRUE);
            let rel = FILETIME::from_u64((-100_000i64) as u64);
            SetThreadpoolWait(w, ev, &rel);
            assert_eq!(WaitForSingleObject(complete, 5_000), WAIT_OBJECT_0);
            WaitForThreadpoolWaitCallbacks(w, FALSE);
            assert_eq!(ctx.count.load(Ordering::Acquire), 2);
            assert_eq!(ctx.last_res.load(Ordering::Acquire), WAIT_TIMEOUT);

            CloseThreadpoolWait(w);
            assert_eq!(CloseHandle(ev), TRUE);
            assert_eq!(CloseHandle(complete), TRUE);
        }
    }

    #[test]
    fn set_event_when_callback_returns_signals_after_return() {
        use crate::kernel32::threads::{CloseHandle, CreateEventW, WaitForSingleObject};
        use std::sync::atomic::AtomicBool;

        struct ReturnEventCtx {
            ev: usize,
            unsignaled_during_cb: AtomicBool,
            body_completed: AtomicBool,
        }
        unsafe extern "win64" fn work_cb(inst: *mut c_void, ctx: *mut c_void, _work: *mut c_void) {
            let c = &*(ctx as *const ReturnEventCtx);
            let ev = c.ev as HANDLE;
            SetEventWhenCallbackReturns(inst, ev);
            // Event must NOT be signaled yet while the callback is still running.
            let mid = WaitForSingleObject(ev, 0);
            c.unsignaled_during_cb.store(mid == WAIT_TIMEOUT, Ordering::Release);
            std::thread::sleep(Duration::from_millis(15));
            c.body_completed.store(true, Ordering::Release);
        }

        unsafe {
            let ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            assert!(!ev.is_null());
            let ctx = Box::new(ReturnEventCtx {
                ev: ev as usize,
                unsignaled_during_cb: AtomicBool::new(false),
                body_completed: AtomicBool::new(false),
            });
            let w = CreateThreadpoolWork(work_cb, &*ctx as *const ReturnEventCtx as *mut c_void, std::ptr::null_mut());
            assert!(!w.is_null());
            SubmitThreadpoolWork(w);
            assert_eq!(WaitForSingleObject(ev, 5_000), WAIT_OBJECT_0);
            assert!(ctx.unsignaled_during_cb.load(Ordering::Acquire), "event was signaled before callback returned");
            assert!(ctx.body_completed.load(Ordering::Acquire), "event was signaled before callback body completed");
            WaitForThreadpoolWorkCallbacks(w, FALSE);
            CloseThreadpoolWork(w);
            assert_eq!(CloseHandle(ev), TRUE);
        }
    }

    #[test]
    fn threadpool_overflow_workers_prevent_nested_deadlock() {
        use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent, WaitForSingleObject};
        use std::sync::Barrier;

        struct NestedCtx {
            barrier: Arc<Barrier>,
            child_ev: usize,
        }
        unsafe extern "win64" fn child_cb(_inst: *mut c_void, ctx: *mut c_void, _work: *mut c_void) {
            let ev = ctx as HANDLE;
            SetEvent(ev);
        }
        unsafe extern "win64" fn parent_cb(_inst: *mut c_void, ctx: *mut c_void, _work: *mut c_void) {
            let c = Box::from_raw(ctx as *mut NestedCtx);
            // Occupy every core worker simultaneously before submitting a nested child item.
            c.barrier.wait();
            let cw = CreateThreadpoolWork(child_cb, c.child_ev as *mut c_void, std::ptr::null_mut());
            SubmitThreadpoolWork(cw);
            assert_eq!(WaitForSingleObject(c.child_ev as HANDLE, 5_000), WAIT_OBJECT_0);
            WaitForThreadpoolWorkCallbacks(cw, FALSE);
            CloseThreadpoolWork(cw);
        }

        let n = crate::process::num_cpus().clamp(2, 8) as usize;
        let barrier = Arc::new(Barrier::new(n));
        let mut works = Vec::with_capacity(n);
        let mut events = Vec::with_capacity(n);
        unsafe {
            for _ in 0..n {
                let ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
                events.push(ev);
                let ctx = Box::into_raw(Box::new(NestedCtx {
                    barrier: Arc::clone(&barrier),
                    child_ev: ev as usize,
                }));
                let w = CreateThreadpoolWork(parent_cb, ctx as *mut c_void, std::ptr::null_mut());
                works.push(w);
                SubmitThreadpoolWork(w);
            }
            for w in works {
                WaitForThreadpoolWorkCallbacks(w, FALSE);
                CloseThreadpoolWork(w);
            }
            for ev in events {
                assert_eq!(CloseHandle(ev), TRUE);
            }
        }
    }

    #[test]
    fn threadpool_io_wait_covers_pending_io_to_callback_and_cancel_distinction() {
        use crate::kernel32::file::{
            CancelIoEx, CreatePipe, GetOverlappedResult, ReadFile, WriteFile, OVERLAPPED,
            STATUS_PENDING,
        };
        use crate::kernel32::threads::{CloseHandle, CreateEventW, ResetEvent, SetEvent, WaitForSingleObject};
        use std::sync::atomic::{AtomicBool, AtomicU32};

        struct GateCbState {
            entered_ev: usize,
            release_ev: usize,
            use_gate: AtomicBool,
            calls: AtomicU32,
            last_err: AtomicU32,
            finished_flag: AtomicBool,
        }

        unsafe extern "win64" fn gated_io_cb(
            _inst: *mut c_void,
            ctx: *mut c_void,
            _ov: *mut c_void,
            io_result: u32,
            _bytes: usize,
            _pio: *mut c_void,
        ) {
            let st = &*(ctx as *const GateCbState);
            if st.use_gate.load(Ordering::Acquire) {
                SetEvent(st.entered_ev as HANDLE);
                assert_eq!(WaitForSingleObject(st.release_ev as HANDLE, 5_000), WAIT_OBJECT_0);
            }
            st.last_err.store(io_result, Ordering::Release);
            st.calls.fetch_add(1, Ordering::AcqRel);
            st.finished_flag.store(true, Ordering::Release);
        }

        unsafe {
            let mut rd: HANDLE = std::ptr::null_mut();
            let mut wr: HANDLE = std::ptr::null_mut();
            assert_eq!(CreatePipe(&mut rd, &mut wr, std::ptr::null_mut(), 0), TRUE);

            let entered_ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let release_ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let waiter_done_ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let waiter_started_ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let st = Box::new(GateCbState {
                entered_ev: entered_ev as usize,
                release_ev: release_ev as usize,
                use_gate: AtomicBool::new(true),
                calls: AtomicU32::new(0),
                last_err: AtomicU32::new(u32::MAX),
                finished_flag: AtomicBool::new(false),
            });

            let pio = CreateThreadpoolIo(
                rd,
                gated_io_cb as *const c_void,
                &*st as *const GateCbState as *mut c_void,
                std::ptr::null_mut(),
            );
            assert!(!pio.is_null());

            // (a) WaitForThreadpoolIoCallbacks(pio, FALSE) must block across the entire
            // pending I/O -> queued callback -> running callback lifecycle with zero gap.
            let mut ov1: OVERLAPPED = std::mem::zeroed();
            let mut rbuf1 = [0u8; 16];
            let mut got1 = 0u32;
            StartThreadpoolIo(pio);
            assert_eq!(ReadFile(rd, rbuf1.as_mut_ptr() as *mut c_void, 16, &mut got1, &mut ov1), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_IO_PENDING);

            let pio_addr = pio as usize;
            let ws_addr = waiter_started_ev as usize;
            let wd_addr = waiter_done_ev as usize;
            let waiter1 = std::thread::spawn(move || {
                SetEvent(ws_addr as HANDLE);
                WaitForThreadpoolIoCallbacks(pio_addr as *mut TpIo, FALSE);
                SetEvent(wd_addr as HANDLE);
            });
            assert_eq!(WaitForSingleObject(waiter_started_ev, 2_000), WAIT_OBJECT_0);
            // Waiter must still be blocked while ReadFile is pending.
            assert_eq!(WaitForSingleObject(waiter_done_ev, 50), WAIT_TIMEOUT);

            // Trigger I/O completion: callback enters and blocks on release_ev.
            let mut w = 0u32;
            assert_eq!(WriteFile(wr, b"gate1".as_ptr() as *const c_void, 5, &mut w, std::ptr::null_mut()), TRUE);
            assert_eq!(WaitForSingleObject(entered_ev, 3_000), WAIT_OBJECT_0);
            // Waiter must STILL be blocked while callback is running (no gap between pending_io and callback).
            assert_eq!(WaitForSingleObject(waiter_done_ev, 50), WAIT_TIMEOUT);
            assert!(!st.finished_flag.load(Ordering::Acquire));

            // Release callback gate; waiter unblocks only after callback finishes.
            assert_eq!(SetEvent(release_ev), TRUE);
            assert_eq!(WaitForSingleObject(waiter_done_ev, 3_000), WAIT_OBJECT_0);
            waiter1.join().unwrap();
            assert!(st.finished_flag.load(Ordering::Acquire));
            assert_eq!(st.calls.load(Ordering::Acquire), 1);
            assert_eq!(st.last_err.load(Ordering::Acquire), 0);

            // (b) WaitForThreadpoolIoCallbacks(pio, TRUE) cancels queued callbacks but does NOT
            // cancel underlying pending I/O; explicit CancelIoEx aborts the pipe read and suppresses the callback.
            assert_eq!(ResetEvent(waiter_started_ev), TRUE);
            assert_eq!(ResetEvent(waiter_done_ev), TRUE);
            st.use_gate.store(false, Ordering::Release);

            let mut ov2: OVERLAPPED = std::mem::zeroed();
            let mut rbuf2 = [0u8; 16];
            let mut got2 = 0u32;
            StartThreadpoolIo(pio);
            assert_eq!(ReadFile(rd, rbuf2.as_mut_ptr() as *mut c_void, 16, &mut got2, &mut ov2), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_IO_PENDING);

            let waiter2 = std::thread::spawn(move || {
                SetEvent(ws_addr as HANDLE);
                WaitForThreadpoolIoCallbacks(pio_addr as *mut TpIo, TRUE);
                SetEvent(wd_addr as HANDLE);
            });
            assert_eq!(WaitForSingleObject(waiter_started_ev, 2_000), WAIT_OBJECT_0);
            // TRUE waiter stays blocked because underlying ReadFile is still pending (NOT cancelled by WaitForThreadpoolIoCallbacks).
            assert_eq!(WaitForSingleObject(waiter_done_ev, 50), WAIT_TIMEOUT);
            assert_eq!(crate::kernel32::file::load_ov_internal(&mut ov2), STATUS_PENDING);

            // Now explicitly cancel the underlying I/O with CancelIoEx.
            assert_eq!(CancelIoEx(rd, &mut ov2), TRUE);
            assert_eq!(WaitForSingleObject(waiter_done_ev, 3_000), WAIT_OBJECT_0);
            waiter2.join().unwrap();
            let mut n2 = 0u32;
            assert_eq!(GetOverlappedResult(rd, &mut ov2, &mut n2, FALSE), FALSE);
            assert_eq!(crate::teb::last_error(), 995); // ERROR_OPERATION_ABORTED
            // Callback was suppressed by active fCancelPendingCallbacks == TRUE waiter.
            assert_eq!(st.calls.load(Ordering::Acquire), 1);

            // (c) Unmatched StartThreadpoolIo (e.g. submission failure / skip-completion) is balanced by CancelThreadpoolIo.
            assert_eq!(ResetEvent(waiter_started_ev), TRUE);
            assert_eq!(ResetEvent(waiter_done_ev), TRUE);
            StartThreadpoolIo(pio);
            let waiter3 = std::thread::spawn(move || {
                SetEvent(ws_addr as HANDLE);
                WaitForThreadpoolIoCallbacks(pio_addr as *mut TpIo, FALSE);
                SetEvent(wd_addr as HANDLE);
            });
            assert_eq!(WaitForSingleObject(waiter_started_ev, 2_000), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(waiter_done_ev, 50), WAIT_TIMEOUT);
            CancelThreadpoolIo(pio);
            assert_eq!(WaitForSingleObject(waiter_done_ev, 3_000), WAIT_OBJECT_0);
            waiter3.join().unwrap();

            // (d) Direct queued-callback cancellation when a callback is queued while cancel_waiters == 0,
            // then cancelled via WaitForThreadpoolIoCallbacks(pio, TRUE) before it runs.
            // Hold a running callback on the gate, force a queued item via state check, and verify cancellation.
            assert_eq!(ResetEvent(entered_ev), TRUE);
            assert_eq!(ResetEvent(release_ev), TRUE);
            assert_eq!(ResetEvent(waiter_started_ev), TRUE);
            assert_eq!(ResetEvent(waiter_done_ev), TRUE);
            st.use_gate.store(true, Ordering::Release);
            let mut ov3: OVERLAPPED = std::mem::zeroed();
            let mut rbuf3 = [0u8; 16];
            let mut got3 = 0u32;
            StartThreadpoolIo(pio);
            assert_eq!(WriteFile(wr, b"run!".as_ptr() as *const c_void, 4, &mut w, std::ptr::null_mut()), TRUE);
            assert_eq!(ReadFile(rd, rbuf3.as_mut_ptr() as *mut c_void, 4, &mut got3, &mut ov3), TRUE);
            assert_eq!(WaitForSingleObject(entered_ev, 3_000), WAIT_OBJECT_0);
            // WaitForThreadpoolIoCallbacks(pio, TRUE) must still wait for the already-running callback to finish.
            let waiter4 = std::thread::spawn(move || {
                SetEvent(ws_addr as HANDLE);
                WaitForThreadpoolIoCallbacks(pio_addr as *mut TpIo, TRUE);
                SetEvent(wd_addr as HANDLE);
            });
            assert_eq!(WaitForSingleObject(waiter_started_ev, 2_000), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(waiter_done_ev, 50), WAIT_TIMEOUT);
            assert_eq!(SetEvent(release_ev), TRUE);
            assert_eq!(WaitForSingleObject(waiter_done_ev, 3_000), WAIT_OBJECT_0);
            waiter4.join().unwrap();
            assert_eq!(st.calls.load(Ordering::Acquire), 2);

            CloseThreadpoolIo(pio);
            assert_eq!(CloseHandle(entered_ev), TRUE);
            assert_eq!(CloseHandle(release_ev), TRUE);
            assert_eq!(CloseHandle(waiter_started_ev), TRUE);
            assert_eq!(CloseHandle(waiter_done_ev), TRUE);
            assert_eq!(CloseHandle(rd), TRUE);
            assert_eq!(CloseHandle(wr), TRUE);
        }
    }

    #[test]
    fn wait_for_threadpool_io_true_cancel_wakes_waiting_false_waiter() {
        use crate::kernel32::file::CreatePipe;
        use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent, WaitForSingleObject};

        unsafe extern "win64" fn unexpected_io_cb(
            _inst: *mut c_void,
            _ctx: *mut c_void,
            _ov: *mut c_void,
            _io_result: u32,
            _bytes: usize,
            _io: *mut c_void,
        ) {
            panic!("cancelled queued callback must not run");
        }

        unsafe {
            let mut rd: HANDLE = std::ptr::null_mut();
            let mut wr: HANDLE = std::ptr::null_mut();
            assert_eq!(CreatePipe(&mut rd, &mut wr, std::ptr::null_mut(), 0), TRUE);

            let pio = CreateThreadpoolIo(
                rd,
                unexpected_io_cb as *const c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!pio.is_null());

            // Enter the exact queued-callback-only state (no pending I/O, no running callback,
            // no worker submitted) so no subsequent I/O or worker completion can wake waiters.
            let gen_before = {
                let mut st = (*pio).state.lock().unwrap();
                st.queued_callbacks = 1;
                st.generation
            };

            let false_started_ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let false_done_ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let obs_locked_ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            assert!(
                !false_started_ev.is_null()
                    && !false_done_ev.is_null()
                    && !obs_locked_ev.is_null()
            );

            let pio_addr = pio as usize;
            let fs_addr = false_started_ev as usize;
            let fd_addr = false_done_ev as usize;
            let ol_addr = obs_locked_ev as usize;

            // (1) Earlier WaitForThreadpoolIoCallbacks(pio, FALSE) waiter blocked on queued_callbacks.
            let false_waiter = std::thread::spawn(move || {
                SetEvent(fs_addr as HANDLE);
                WaitForThreadpoolIoCallbacks(pio_addr as *mut TpIo, FALSE);
                SetEvent(fd_addr as HANDLE);
            });
            assert_eq!(WaitForSingleObject(false_started_ev, 2_000), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(false_done_ev, 50), WAIT_TIMEOUT);

            // (2) Lock-synchronized observer on `(*pio).cv`: signals `obs_locked_ev` while holding
            // `(*pio).state`, so `WaitForThreadpoolIoCallbacks(pio, TRUE)` cannot acquire the lock
            // until the observer is blocked inside `cv.wait_timeout`.
            let observer = std::thread::spawn(move || -> bool {
                let p = pio_addr as *mut TpIo;
                let mut st = (*p).state.lock().unwrap();
                SetEvent(ol_addr as HANDLE);
                let deadline = Instant::now() + Duration::from_secs(2);
                while !st.is_idle() {
                    let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                        return false;
                    };
                    let (guard, timeout) = (*p).cv.wait_timeout(st, rem).unwrap();
                    st = guard;
                    if timeout.timed_out() {
                        return false;
                    }
                }
                true
            });
            assert_eq!(WaitForSingleObject(obs_locked_ev, 2_000), WAIT_OBJECT_0);

            // Final queued-callback cancellation must transition `pio` to idle and notify waiters.
            WaitForThreadpoolIoCallbacks(pio, TRUE);

            assert!(
                observer.join().unwrap(),
                "observer timed out on TpIo::cv after TRUE queued-callback cancellation"
            );
            assert_eq!(
                WaitForSingleObject(false_done_ev, 2_000),
                WAIT_OBJECT_0,
                "earlier WaitForThreadpoolIoCallbacks(pio, FALSE) remained stuck after TRUE cancellation"
            );
            false_waiter.join().unwrap();

            {
                let st = (*pio).state.lock().unwrap();
                assert!(st.is_idle());
                assert_eq!(st.generation, gen_before.wrapping_add(1));
                assert_eq!(st.cancel_waiters, 0);
            }

            CloseThreadpoolIo(pio);
            assert_eq!(CloseHandle(false_started_ev), TRUE);
            assert_eq!(CloseHandle(false_done_ev), TRUE);
            assert_eq!(CloseHandle(obs_locked_ev), TRUE);
            assert_eq!(CloseHandle(rd), TRUE);
            assert_eq!(CloseHandle(wr), TRUE);
        }
    }

    #[test]
    fn threadpool_cleanup_group_tracks_waits_cancels_and_invokes_cancel_cb() {
        use std::sync::atomic::AtomicU32;

        struct CgCtx {
            work_runs: AtomicU32,
            cancel_calls: AtomicU32,
            last_cleanup_ctx: AtomicU64,
        }
        unsafe extern "win64" fn slow_work(_inst: *mut c_void, ctx: *mut c_void, _w: *mut c_void) {
            let c = &*(ctx as *const CgCtx);
            std::thread::sleep(Duration::from_millis(20));
            c.work_runs.fetch_add(1, Ordering::AcqRel);
        }
        unsafe extern "win64" fn cancel_cb(obj_ctx: *mut c_void, cleanup_ctx: *mut c_void) {
            let c = &*(obj_ctx as *const CgCtx);
            c.last_cleanup_ctx.store(cleanup_ctx as u64, Ordering::Release);
            c.cancel_calls.fetch_add(1, Ordering::AcqRel);
        }
        unsafe extern "win64" fn never_timer(_inst: *mut c_void, _ctx: *mut c_void, _t: *mut c_void) {
            panic!("far-future timer must be cancelled by CloseThreadpoolCleanupGroupMembers");
        }

        unsafe {
            let cg = CreateThreadpoolCleanupGroup();
            assert!(!cg.is_null());

            // Build a Windows TP_CALLBACK_ENVIRON_V3 (72 bytes):
            // +0x00 Version = 3, +0x10 CleanupGroup = cg, +0x18 CleanupGroupCancelCallback = cancel_cb
            let mut env = [0u8; 72];
            std::ptr::write_unaligned(env.as_mut_ptr() as *mut u32, 3u32);
            std::ptr::write_unaligned(env.as_mut_ptr().add(0x10) as *mut *mut c_void, cg);
            std::ptr::write_unaligned(env.as_mut_ptr().add(0x18) as *mut usize, cancel_cb as *const () as usize);

            let ctx = Box::new(CgCtx {
                work_runs: AtomicU32::new(0),
                cancel_calls: AtomicU32::new(0),
                last_cleanup_ctx: AtomicU64::new(0),
            });
            let ctx_ptr = &*ctx as *const CgCtx as *mut c_void;

            // Attach a Work item and a far-future Timer to the cleanup group.
            let w = CreateThreadpoolWork(slow_work, ctx_ptr, env.as_mut_ptr() as *mut c_void);
            let t = CreateThreadpoolTimer(never_timer, ctx_ptr, env.as_mut_ptr() as *mut c_void);
            assert!(!w.is_null() && !t.is_null());

            SubmitThreadpoolWork(w);
            let far = FILETIME::from_u64((-60_000_000_000i64) as u64); // 6000 s
            SetThreadpoolTimer(t, &far, 0, 0);

            // Wait for work to complete, cancel far-future timer, and invoke cancel_cb for both members.
            let tag = 0x55AA_1234usize as *mut c_void;
            CloseThreadpoolCleanupGroupMembers(cg, TRUE, tag);
            assert_eq!(ctx.cancel_calls.load(Ordering::Acquire), 2);
            assert_eq!(ctx.last_cleanup_ctx.load(Ordering::Acquire), tag as u64);

            // Second call is an empty no-op; closing group frees it cleanly.
            CloseThreadpoolCleanupGroupMembers(cg, FALSE, std::ptr::null_mut());
            CloseThreadpoolCleanupGroup(cg);
        }
    }

    #[test]
    fn threadpool_cleanup_group_disarms_unsignaled_wait_and_drains_queued_wait_when_cancel_false() {
        use std::sync::atomic::AtomicU32;
        use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent, WaitForSingleObject};

        struct WaitCgCtx {
            unsignaled_runs: AtomicU32,
            signaled_runs: AtomicU32,
            started_ev: usize,
            release_ev: usize,
        }
        unsafe extern "win64" fn never_wait(_inst: *mut c_void, ctx: *mut c_void, _w: *mut c_void, _res: u32) {
            let c = &*(ctx as *const WaitCgCtx);
            c.unsignaled_runs.fetch_add(1, Ordering::AcqRel);
        }
        unsafe extern "win64" fn slow_signaled_wait(_inst: *mut c_void, ctx: *mut c_void, _w: *mut c_void, _res: u32) {
            let c = &*(ctx as *const WaitCgCtx);
            SetEvent(c.started_ev as HANDLE);
            WaitForSingleObject(c.release_ev as HANDLE, 5_000);
            c.signaled_runs.fetch_add(1, Ordering::AcqRel);
        }

        unsafe {
            let cg = CreateThreadpoolCleanupGroup();
            assert!(!cg.is_null());
            let mut env = [0u8; 72];
            std::ptr::write_unaligned(env.as_mut_ptr() as *mut u32, 3u32);
            std::ptr::write_unaligned(env.as_mut_ptr().add(0x10) as *mut *mut c_void, cg);

            let unsignaled_ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let signaled_ev = CreateEventW(std::ptr::null_mut(), TRUE, TRUE, std::ptr::null());
            let started_ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let release_ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());

            let ctx = Box::new(WaitCgCtx {
                unsignaled_runs: AtomicU32::new(0),
                signaled_runs: AtomicU32::new(0),
                started_ev: started_ev as usize,
                release_ev: release_ev as usize,
            });
            let ctx_ptr = &*ctx as *const WaitCgCtx as *mut c_void;

            // Member 1: armed on an unsignaled event with NO timeout (must be disarmed, not hang!).
            let w_unsig = CreateThreadpoolWait(never_wait, ctx_ptr, env.as_mut_ptr() as *mut c_void);
            SetThreadpoolWait(w_unsig, unsignaled_ev, std::ptr::null());

            // Member 2: armed on an already-signaled event (already running callback must finish
            // before CloseThreadpoolCleanupGroupMembers(cg, FALSE, NULL) returns).
            let w_sig = CreateThreadpoolWait(slow_signaled_wait, ctx_ptr, env.as_mut_ptr() as *mut c_void);
            SetThreadpoolWait(w_sig, signaled_ev, std::ptr::null());
            assert_eq!(WaitForSingleObject(started_ev, 5_000), WAIT_OBJECT_0);

            let rel_u = release_ev as usize;
            let releaser = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(30));
                SetEvent(rel_u as HANDLE);
            });

            // Must NOT hang on `w_unsig` and MUST wait for `w_sig`'s in-flight callback to finish!
            CloseThreadpoolCleanupGroupMembers(cg, FALSE, std::ptr::null_mut());
            releaser.join().unwrap();

            assert_eq!(ctx.unsignaled_runs.load(Ordering::Acquire), 0);
            assert_eq!(ctx.signaled_runs.load(Ordering::Acquire), 1);

            CloseThreadpoolCleanupGroup(cg);
            assert_eq!(CloseHandle(unsignaled_ev), TRUE);
            assert_eq!(CloseHandle(signaled_ev), TRUE);
            assert_eq!(CloseHandle(started_ev), TRUE);
            assert_eq!(CloseHandle(release_ev), TRUE);
        }
    }

    #[test]
    fn threadpool_cleanup_group_drains_concurrently_firing_timers_before_return() {
        use std::sync::atomic::AtomicBool;
        struct TimerRaceCtx {
            cleaned: AtomicBool,
            ran_after_cleanup: AtomicBool,
        }
        unsafe extern "win64" fn timer_cb(_inst: *mut c_void, ctx: *mut c_void, _t: *mut c_void) {
            let c = &*(ctx as *const TimerRaceCtx);
            std::thread::sleep(Duration::from_micros(300));
            if c.cleaned.load(Ordering::Acquire) {
                c.ran_after_cleanup.store(true, Ordering::Release);
            }
        }
        unsafe {
            let ctx = Box::new(TimerRaceCtx {
                cleaned: AtomicBool::new(false),
                ran_after_cleanup: AtomicBool::new(false),
            });
            let ctx_ptr = &*ctx as *const TimerRaceCtx as *mut c_void;
            for _ in 0..32 {
                ctx.cleaned.store(false, Ordering::Release);
                let cg = CreateThreadpoolCleanupGroup();
                assert!(!cg.is_null());
                let mut env = [0u8; 72];
                std::ptr::write_unaligned(env.as_mut_ptr() as *mut u32, 3u32);
                std::ptr::write_unaligned(env.as_mut_ptr().add(0x10) as *mut *mut c_void, cg);
                let t = CreateThreadpoolTimer(timer_cb, ctx_ptr, env.as_mut_ptr() as *mut c_void);
                assert!(!t.is_null());
                let due = FILETIME::from_u64((-1_000i64) as u64); // 100 us
                SetThreadpoolTimer(t, &due, 1, 0);
                std::thread::sleep(Duration::from_micros(150));
                CloseThreadpoolCleanupGroupMembers(cg, FALSE, std::ptr::null_mut());
                ctx.cleaned.store(true, Ordering::Release);
                std::thread::sleep(Duration::from_millis(2));
                assert!(
                    !ctx.ran_after_cleanup.load(Ordering::Acquire),
                    "timer callback must never execute after CloseThreadpoolCleanupGroupMembers returns"
                );
                CloseThreadpoolCleanupGroup(cg);
            }
        }
    }
}
