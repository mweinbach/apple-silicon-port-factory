// Adapted from Wine 11.23 and 12.0-rc2 dlls/rtworkq/queue.c
// Copyright 2019-2020 Nikolay Sivov for CodeWeavers, LGPL-2.1-or-later.

//! `rtworkq.dll`: Windows Real-Time Work Queue (RTWorkQ) API.
//!
//! Wired directly onto `crate::misc::mfplat`'s real multi-threaded / serial work-queue and
//! timer scheduler (`MFCreateAsyncResult`, `MFInvokeCallback`,
//! `MFAllocateWorkQueue`, `MFAllocateSerialWorkQueue`, `MFLockWorkQueue`, `MFUnlockWorkQueue`,
//! `MFPutWorkItemEx2`, `MFScheduleWorkItemEx`, `MFCancelWorkItem`), extended with:
//! - Platform lock/startup lifecycle (`RtwqStartup`, `RtwqShutdown`, `RtwqLockPlatform`,
//!   `RtwqUnlockPlatform`, `RtwqRegisterPlatformEvents`/`RtwqUnregisterPlatformEvents`).
//! - Shared work-queue pooling (`RtwqLockSharedWorkQueue`).
//! - Real event-waiting work items (`RtwqPutWaitingWorkItem`, `RtwqPutMultipleWaitingWorkItem`)
//!   and cancellation (`RtwqCancelWorkItem` delivering `RTWQ_E_OPERATION_CANCELLED`).
//! - Real 10 ms periodic callbacks (`RtwqAddPeriodicCallback`, `RtwqRemovePeriodicCallback`).
//! - Real MMCSS class / task ID / priority state tracking (`RtwqGetWorkQueueMMCSS*`,
//!   `RtwqBegin/EndRegisterWorkQueueWithMMCSS`, `RtwqBegin/EndUnregisterWorkQueueWithMMCSS`,
//!   `RtwqRegisterPlatformWithMMCSS`, `RtwqUnregisterPlatformFromMMCSS`).

use crate::com::{com_call_add_ref, com_call_release, com_call_slot, write_null_out, ComPtr};
use crate::handles::{self, Event, KObject, WaitResult};
use crate::kernel32::file;
use crate::misc::mfplat::{
    self, async_work, MFCreateAsyncResult, MFInvokeCallback, MFScheduleWorkItemEx,
    MFASYNC_CALLBACK_QUEUE_IO, MFASYNC_CALLBACK_QUEUE_LONG_FUNCTION,
    MFASYNC_CALLBACK_QUEUE_MULTITHREADED, MFASYNC_CALLBACK_QUEUE_RT,
    MFASYNC_CALLBACK_QUEUE_STANDARD, MFASYNC_CALLBACK_QUEUE_TIMER,
};
use crate::strings::{from_wide, rd, to_wide, wr};
use crate::types::{
    BOOL, DWORD, E_FAIL, E_INVALIDARG, E_POINTER, HANDLE, HRESULT, INFINITE, LONG, LPCWSTR,
    LPWSTR, S_OK,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::ThreadId;
use std::time::Duration;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "RtwqAddPeriodicCallback"),
    (2, "RtwqAllocateSerialWorkQueue"),
    (3, "RtwqAllocateWorkQueue"),
    (4, "RtwqBeginRegisterWorkQueueWithMMCSS"),
    (5, "RtwqBeginUnregisterWorkQueueWithMMCSS"),
    (6, "RtwqCancelDeadline"),
    (7, "RtwqCancelMultipleWaitingWorkItem"),
    (8, "RtwqCancelWorkItem"),
    (9, "RtwqCreateAsyncResult"),
    (10, "RtwqEndRegisterWorkQueueWithMMCSS"),
    (11, "RtwqEndUnregisterWorkQueueWithMMCSS"),
    (12, "RtwqGetPlatform"),
    (13, "RtwqGetWorkQueueMMCSSClass"),
    (14, "RtwqGetWorkQueueMMCSSPriority"),
    (15, "RtwqGetWorkQueueMMCSSTaskId"),
    (16, "RtwqInvokeCallback"),
    (17, "RtwqJoinWorkQueue"),
    (18, "RtwqLockPlatform"),
    (19, "RtwqLockSharedWorkQueue"),
    (20, "RtwqLockWorkQueue"),
    (21, "RtwqPutMultipleWaitingWorkItem"),
    (22, "RtwqPutWaitingWorkItem"),
    (23, "RtwqPutWorkItem"),
    (24, "RtwqRegisterPlatformEvents"),
    (25, "RtwqRegisterPlatformWithMMCSS"),
    (26, "RtwqRemovePeriodicCallback"),
    (27, "RtwqScheduleWorkItem"),
    (28, "RtwqSetDeadline"),
    (29, "RtwqSetDeadline2"),
    (30, "RtwqSetLongRunning"),
    (31, "RtwqShutdown"),
    (32, "RtwqStartup"),
    (33, "RtwqUnjoinWorkQueue"),
    (34, "RtwqUnlockPlatform"),
    (35, "RtwqUnlockWorkQueue"),
    (36, "RtwqUnregisterPlatformEvents"),
    (37, "RtwqUnregisterPlatformFromMMCSS"),
];

// ============================================================================
// Constants & Error Codes (rtworkq.h / mferror.h)
// ============================================================================

pub const RTWQ_STANDARD_WORKQUEUE: u32 = 0;
pub const RTWQ_WINDOW_WORKQUEUE: u32 = 1;
pub const RTWQ_MULTITHREADED_WORKQUEUE: u32 = 2;

pub const RTWQ_CALLBACK_QUEUE_UNDEFINED: u32 = 0x0000_0000;
pub const RTWQ_CALLBACK_QUEUE_STANDARD: u32 = MFASYNC_CALLBACK_QUEUE_STANDARD;
pub const RTWQ_CALLBACK_QUEUE_RT: u32 = MFASYNC_CALLBACK_QUEUE_RT;
pub const RTWQ_CALLBACK_QUEUE_IO: u32 = MFASYNC_CALLBACK_QUEUE_IO;
pub const RTWQ_CALLBACK_QUEUE_TIMER: u32 = MFASYNC_CALLBACK_QUEUE_TIMER;
pub const RTWQ_CALLBACK_QUEUE_MULTITHREADED: u32 = MFASYNC_CALLBACK_QUEUE_MULTITHREADED;
pub const RTWQ_CALLBACK_QUEUE_LONG_FUNCTION: u32 = MFASYNC_CALLBACK_QUEUE_LONG_FUNCTION;
pub const RTWQ_CALLBACK_QUEUE_PRIVATE_MASK: u32 = 0xFFFF_0000;

pub const RTWQ_E_BUFFERTOOSMALL: HRESULT = mfplat::MF_E_BUFFERTOOSMALL; // 0xC00D36B1
pub const RTWQ_E_NOT_INITIALIZED: HRESULT = mfplat::MF_E_NOT_INITIALIZED; // 0xC00D36B6
pub const RTWQ_E_NOT_FOUND: HRESULT = mfplat::MF_E_NOT_FOUND; // 0xC00D36D5
pub const RTWQ_E_OPERATION_CANCELLED: HRESULT = 0xC00D_36EDu32 as HRESULT;
pub const RTWQ_E_INVALID_WORKQUEUE: HRESULT = mfplat::MF_E_INVALID_WORKQUEUE; // 0xC00D36FF
pub const RTWQ_E_SHUTDOWN: HRESULT = mfplat::MF_E_SHUTDOWN; // 0xC00D3E85

/// Key tag for waiting work items (distinct from mfplat's `0x2000_0000_0000_0000` timer tag).
const WAIT_ITEM_KEY_TAG: u64 = 0x8200_0000_0000_0000;
const PERIODIC_PERIOD_MS: u64 = 10;

// ============================================================================
// Global RTWorkQ Platform State
// ============================================================================

#[derive(Clone, Default)]
struct QueueMeta {
    refs: u32,
    serial_target: Option<u32>,
    mmcss: Option<MmcssSettings>,
    shared_key: Option<(String, i32)>,
}

impl QueueMeta {
    fn new_private(serial_target: Option<u32>) -> Self {
        Self {
            refs: 1,
            serial_target,
            ..Default::default()
        }
    }
}

/// Refcounted wrapper around an `AddRef`'d `IRtwqPlatformEvents*`.
/// Cloning only touches the Rust `Arc` count so `RtwqStartup`/`RtwqShutdown` never invoke
/// guest COM `AddRef`/`Release` while holding `state()`.
struct PlatformEventListener {
    ptr: usize,
}

impl Drop for PlatformEventListener {
    fn drop(&mut self) {
        if self.ptr != 0 {
            unsafe {
                com_call_release(self.ptr as *mut c_void);
            }
        }
    }
}

// A waiter or cancellation can already be inside a guest GetParameters
// when shutdown begins. Record the owner so shutdown waits for that dispatch
// outside state(), except when the callback itself triggered shutdown.
#[derive(Default)]
struct WorkerCompletion {
    state: Mutex<(Option<ThreadId>, bool)>,
    cv: Condvar,
}

impl WorkerCompletion {
    fn start(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).0 = Some(std::thread::current().id());
    }

    fn finish(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).1 = true;
        self.cv.notify_all();
    }

    fn wait(&self) {
        let caller = std::thread::current().id();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while !state.1 && state.0 != Some(caller) {
            state = self.cv.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
}

// Taking a pending entry transfers the sole result reference to either
// cancellation or event notification. Retain a marker until all guest
// callbacks, including Release, have returned.
enum WaitEntry {
    Pending {
        result: ComPtr,
        priority: LONG,
        cancel: Arc<Event>,
        generation: u64,
    },
    Dispatching(Arc<WorkerCompletion>),
}

unsafe fn complete_wait(key: u64, cancelled: bool) -> HRESULT {
    let completion = Arc::new(WorkerCompletion::default());
    completion.start();
    let pending = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(slot @ WaitEntry::Pending { .. }) = st.waiting_items.get_mut(&key) else {
            return RTWQ_E_NOT_FOUND;
        };
        std::mem::replace(slot, WaitEntry::Dispatching(Arc::clone(&completion)))
    };
    let WaitEntry::Pending { result, priority, cancel, generation } = pending else {
        unreachable!()
    };
    if cancelled {
        cancel.set();
        // IRtwqAsyncResult::SetStatus followed by one asynchronous notification.
        let _ = com_call_slot(result.as_ptr(), 5, RTWQ_E_OPERATION_CANCELLED as u32 as u64, 0, 0);
    }
    let _ = async_work::invoke_at_priority(result.as_ptr(), priority, Some(generation));
    drop(result);
    completion.finish();
    state().lock().unwrap_or_else(|e| e.into_inner()).waiting_items.remove(&key);
    S_OK
}

struct PeriodicEntry {
    cancelled: AtomicBool,
    wake_mu: Mutex<bool>,
    wake_cv: Condvar,
    completion: WorkerCompletion,
}

impl PeriodicEntry {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            cancelled: AtomicBool::new(false),
            wake_mu: Mutex::new(false),
            wake_cv: Condvar::new(),
            completion: WorkerCompletion::default(),
        })
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        *self.wake_mu.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.wake_cv.notify_all();
    }
}

struct RtwqState {
    generation: u64,
    mf_sockets: bool,
    private_workqueues: bool,
    timer: Option<Arc<async_work::TimerScheduler>>,
    cached_result_locks: u32,
    queues: HashMap<u32, QueueMeta>,
    shared_queues: HashMap<(String, i32), u32>,
    waiting_items: HashMap<u64, WaitEntry>,
    periodic_items: HashMap<u32, Arc<PeriodicEntry>>,
    platform_mmcss: Option<MmcssSettings>,
    platform_events: Vec<Arc<PlatformEventListener>>,
    joins: HashMap<usize, IoJoin>,
}

impl RtwqState {
    fn new() -> Self {
        Self {
            generation: 0,
            mf_sockets: false,
            private_workqueues: false,
            timer: None,
            cached_result_locks: 0,
            queues: HashMap::new(),
            shared_queues: HashMap::new(),
            waiting_items: HashMap::new(),
            periodic_items: HashMap::new(),
            platform_mmcss: None,
            platform_events: Vec::new(),
            joins: HashMap::new(),
        }
    }
}

static STARTUP_COUNT: AtomicU32 = AtomicU32::new(0);
static PLATFORM_LOCK: AtomicI32 = AtomicI32::new(0);
static NEXT_WAIT_SEQ: AtomicU64 = AtomicU64::new(1);
static NEXT_PERIODIC_KEY: AtomicU32 = AtomicU32::new(1);
static NEXT_MMCSS_TASK_ID: AtomicU32 = AtomicU32::new(1);
static NEXT_TOKEN: AtomicUsize = AtomicUsize::new(0x5254_0004); // "RT" base

fn state() -> &'static Mutex<RtwqState> {
    static STATE: OnceLock<Mutex<RtwqState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(RtwqState::new()))
}

#[inline]
pub(super) fn is_platform_active() -> bool {
    STARTUP_COUNT.load(Ordering::Acquire) > 0 && PLATFORM_LOCK.load(Ordering::Acquire) > 0
}

pub(super) fn active_timer(create: bool) -> Option<Arc<async_work::TimerScheduler>> {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !is_platform_active() {
        return None;
    }
    if create {
        let generation = st.generation;
        st.timer.get_or_insert_with(|| Arc::new(async_work::TimerScheduler::new(generation)));
    }
    st.timer.clone()
}

pub(super) fn active_generation() -> Option<u64> {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    is_platform_active().then_some(st.generation)
}

// The Win7 data accessor checks startup references, independently of
// MFLockPlatform. The caller holds IO_PORT; shutdown retires that port
// only after dropping the state lock.
pub(super) fn started_generation() -> Option<u64> {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    (startup_ref_count() != 0).then_some(st.generation)
}

pub(super) fn platform_record(generation: u64, port: usize) -> usize {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let count = startup_ref_count();
    if count == 0 || st.generation != generation {
        return 0;
    }
    mfplat::platform533::query(generation, count, st.mf_sockets, port)
}

pub(super) fn private_workqueues() -> bool {
    state().lock().unwrap_or_else(|e| e.into_inner()).private_workqueues
}

#[inline]
fn is_known_standard_queue(q: u32) -> bool {
    matches!(
        q,
        RTWQ_CALLBACK_QUEUE_STANDARD
            | RTWQ_CALLBACK_QUEUE_RT
            | RTWQ_CALLBACK_QUEUE_IO
            | RTWQ_CALLBACK_QUEUE_TIMER
            | RTWQ_CALLBACK_QUEUE_MULTITHREADED
            | RTWQ_CALLBACK_QUEUE_LONG_FUNCTION
    )
}

/// Normalize a non-private queue ID to a standard MF work queue (per Wine `get_system_queue`:
/// any non-private undefined ID routes to `RTWQ_CALLBACK_QUEUE_STANDARD`).
#[inline]
// Wine 12.0-rc2 dlls/rtworkq/queue.c get_system_queue maps undefined
// system IDs to STANDARD. Unknown private IDs must still be rejected.
pub(super) fn normalize_queue_id(queue_id: u32) -> u32 {
    if (queue_id & RTWQ_CALLBACK_QUEUE_PRIVATE_MASK) != 0 {
        queue_id
    } else if is_known_standard_queue(queue_id) {
        queue_id
    } else {
        RTWQ_CALLBACK_QUEUE_STANDARD
    }
}

fn validate_queue_exists(st: &RtwqState, queue_id: u32) -> bool {
    if (queue_id & RTWQ_CALLBACK_QUEUE_PRIVATE_MASK) == 0 {
        true
    } else {
        st.queues.contains_key(&queue_id)
    }
}

fn alloc_mmcss_task_id(requested: u32) -> u32 {
    if requested != 0 {
        requested
    } else {
        NEXT_MMCSS_TASK_ID.fetch_add(1, Ordering::Relaxed).max(1)
    }
}

// ============================================================================
// Platform Lifecycle Exports
// ============================================================================

// MFStartup and RtwqStartup share one count. A startup from either DLL
// can be paired with a shutdown from the other. Serialize only the state
// changes, never listener callbacks or worker termination.
pub(super) fn startup_ref_count() -> u32 {
    STARTUP_COUNT.load(Ordering::Acquire)
}

// Unlike startup references, the platform lock count is signed. An
// explicit unlock can disable a started platform until a matching lock.
// Wine 12.0-rc2 dlls/mfplat/tests/mfplat.c, test_startup_counts.
fn change_platform_locks(delta: i32) -> HRESULT {
    if PLATFORM_LOCK
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(delta))
        .is_ok()
    {
        S_OK
    } else {
        E_FAIL
    }
}

// Wine's async_result_cache holds one platform lock per cached result.
// Retain just the locks, never callback pointers or a guest's private data.
// Live results still carry their locks through a shutdown/startup boundary.
pub(super) struct AsyncResultLock(());

impl AsyncResultLock {
    pub(super) fn acquire() -> Result<Self, HRESULT> {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        if st.cached_result_locks != 0 {
            st.cached_result_locks -= 1;
        } else if change_platform_locks(1) < 0 {
            return Err(E_FAIL);
        }
        Ok(Self(()))
    }
}

impl Drop for AsyncResultLock {
    fn drop(&mut self) {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        if startup_ref_count() > 0 && st.cached_result_locks < i32::MAX as u32 {
            st.cached_result_locks += 1;
        } else {
            change_platform_locks(-1);
        }
    }
}

pub unsafe extern "win64" fn RtwqStartup() -> HRESULT {
    startup(false)
}

pub(super) fn mf_sockets_active() -> bool {
    state().lock().unwrap_or_else(|e| e.into_inner()).mf_sockets
}

pub(super) unsafe fn startup(enable_mf_sockets: bool) -> HRESULT {
    let listeners = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let prev = startup_ref_count();
        let Some(next) = prev.checked_add(1) else {
            return E_FAIL;
        };
        if prev == 0 && change_platform_locks(1) < 0 {
            return E_FAIL;
        }
        // RTWorkQ can be started before MF. A full MF startup enables sockets
        // for this generation only, before initialization listeners run.
        st.mf_sockets |= enable_mf_sockets;
        STARTUP_COUNT.store(next, Ordering::Release);
        if prev != 0 {
            mfplat::platform533::refresh(st.generation, next, st.mf_sockets);
            return S_OK;
        }
        st.generation = st.generation.wrapping_add(1);
        st.private_workqueues = mfplat::read_queue_assignment();
        st.platform_events.clone()
    };
    for listener in &listeners {
        // IRtwqPlatformEvents::InitializationComplete
        let _ = com_call_slot(listener.ptr as *mut c_void, 3, 0, 0, 0);
    }
    S_OK
}

pub unsafe extern "win64" fn RtwqShutdown() -> HRESULT {
    let (generation, listeners, periodics, waiting, timer, joins, pools) = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(next) = startup_ref_count().checked_sub(1) else {
            return S_OK;
        };
        if next != 0 {
            STARTUP_COUNT.store(next, Ordering::Release);
            mfplat::platform533::refresh(st.generation, next, st.mf_sockets);
            return S_OK;
        }
        if change_platform_locks(-1 - st.cached_result_locks as i32) < 0 {
            return E_FAIL;
        }
        STARTUP_COUNT.store(0, Ordering::Release);
        st.mf_sockets = false;
        mfplat::platform533::refresh(st.generation, 0, false);
        st.private_workqueues = false;
        st.cached_result_locks = 0;
        st.platform_mmcss = None;
        st.queues.retain(|queue, _| queue & RTWQ_CALLBACK_QUEUE_PRIVATE_MASK != 0);
        {
            let mut hints = scheduling().lock().unwrap_or_else(|e| e.into_inner());
            *hints = SchedulingHints::default();
            hints.publish();
        }
        if let Some(timer) = &st.timer {
            timer.close();
        }
        (
            st.generation,
            st.platform_events.clone(),
            std::mem::take(&mut st.periodic_items),
            std::mem::take(&mut st.waiting_items),
            st.timer.take(),
            std::mem::take(&mut st.joins),
            async_work::retire_system_queues(),
        )
    };
    mfplat::retire_io_port(generation);
    for listener in &listeners {
        // IRtwqPlatformEvents::ShutdownStart
        let _ = com_call_slot(listener.ptr as *mut c_void, 4, 0, 0, 0);
    }
    // Signal all pending work before waiting for a callback to finish.
    for wait in waiting.values() {
        if let WaitEntry::Pending { cancel, .. } = wait {
            cancel.set();
        }
    }
    for periodic in periodics.values() {
        periodic.cancel();
    }
    // Releasing these results may call arbitrary guest COM methods.
    drop(joins);
    for wait in waiting.into_values() {
        if let WaitEntry::Dispatching(completion) = wait {
            completion.wait();
        }
    }
    for periodic in periodics.into_values() {
        periodic.completion.wait();
    }
    if let Some(timer) = timer {
        timer.finish_shutdown();
    }
    pools.finish_shutdown();
    for listener in &listeners {
        // IRtwqPlatformEvents::ShutdownComplete
        let _ = com_call_slot(listener.ptr as *mut c_void, 5, 0, 0, 0);
    }
    S_OK
}

pub unsafe extern "win64" fn RtwqLockPlatform() -> HRESULT {
    change_platform_locks(1)
}

pub unsafe extern "win64" fn RtwqUnlockPlatform() -> HRESULT {
    change_platform_locks(-1)
}

pub unsafe extern "win64" fn RtwqGetPlatform() -> HRESULT {
    if is_platform_active() {
        S_OK
    } else {
        RTWQ_E_SHUTDOWN
    }
}

pub unsafe extern "win64" fn RtwqRegisterPlatformEvents(events: *mut c_void) -> HRESULT {
    if events.is_null() {
        return E_POINTER;
    }
    // AddRef before acquiring `state()` so a re-entrant guest AddRef cannot deadlock.
    com_call_add_ref(events);
    let ptr = events as usize;
    let candidate = Arc::new(PlatformEventListener { ptr });
    let duplicate = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        if st.platform_events.iter().any(|l| l.ptr == ptr) {
            Some(candidate)
        } else {
            st.platform_events.push(candidate);
            None
        }
    };
    // Drop outside `state()` so any duplicate Release happens unlocked.
    drop(duplicate);
    S_OK
}

pub unsafe extern "win64" fn RtwqUnregisterPlatformEvents(events: *mut c_void) -> HRESULT {
    if events.is_null() {
        return E_POINTER;
    }
    let removed = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let ptr = events as usize;
        st.platform_events
            .iter()
            .position(|l| l.ptr == ptr)
            .map(|pos| st.platform_events.remove(pos))
    };
    if let Some(listener) = removed {
        // Drop outside `state()` so Release runs unlocked.
        drop(listener);
        S_OK
    } else {
        RTWQ_E_NOT_FOUND
    }
}

// ============================================================================
// Async Result & Work Queue Management (wired to mfplat)
// ============================================================================

pub unsafe extern "win64" fn RtwqCreateAsyncResult(
    punk_object: *mut c_void,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
    pp_async_result: *mut *mut c_void,
) -> HRESULT {
    if pp_async_result.is_null() {
        return E_INVALIDARG;
    }
    MFCreateAsyncResult(punk_object, p_callback, punk_state, pp_async_result)
}

pub unsafe extern "win64" fn RtwqInvokeCallback(p_async_result: *mut c_void) -> HRESULT {
    if p_async_result.is_null() {
        return E_POINTER;
    }
    MFInvokeCallback(p_async_result)
}

pub unsafe extern "win64" fn RtwqAllocateWorkQueue(
    work_queue_type: DWORD,
    pdw_work_queue: *mut DWORD,
) -> HRESULT {
    if pdw_work_queue.is_null() {
        return E_POINTER;
    }
    wr(pdw_work_queue, RTWQ_CALLBACK_QUEUE_UNDEFINED);
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    if work_queue_type > RTWQ_MULTITHREADED_WORKQUEUE {
        return E_INVALIDARG;
    }
    let mut qid = 0u32;
    {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        if !is_platform_active() {
            return RTWQ_E_SHUTDOWN;
        }
        let hr = async_work::allocate_work_queue(work_queue_type, &mut qid);
        if hr < 0 {
            return hr;
        }
        st.queues.insert(qid, QueueMeta::new_private(None));
    }
    wr(pdw_work_queue, qid);
    S_OK
}

pub unsafe extern "win64" fn RtwqAllocateSerialWorkQueue(
    dw_target_queue: DWORD,
    pdw_work_queue: *mut DWORD,
) -> HRESULT {
    if pdw_work_queue.is_null() {
        return E_POINTER;
    }
    wr(pdw_work_queue, RTWQ_CALLBACK_QUEUE_UNDEFINED);
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    allocate_serial_queue_inner(normalize_queue_id(dw_target_queue), pdw_work_queue, true)
}

// MF's internal source reader also uses serial queues prior to RTWQ startup.
pub(super) unsafe fn allocate_serial_queue(
    norm_target: DWORD,
    pdw_work_queue: *mut DWORD,
) -> HRESULT {
    allocate_serial_queue_inner(norm_target, pdw_work_queue, false)
}

unsafe fn allocate_serial_queue_inner(
    norm_target: DWORD,
    pdw_work_queue: *mut DWORD,
    require_active: bool,
) -> HRESULT {
    if pdw_work_queue.is_null() {
        return E_POINTER;
    }
    let mut qid = 0u32;
    {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        if require_active && !is_platform_active() {
            return RTWQ_E_SHUTDOWN;
        }
        let hr = async_work::allocate_serial_target(norm_target, &mut qid);
        if hr < 0 {
            return hr;
        }
        if (norm_target & RTWQ_CALLBACK_QUEUE_PRIVATE_MASK) != 0 {
            // Mirror mfplat's target-queue reference held by the serial queue until closed.
            if let Some(target_meta) = st.queues.get_mut(&norm_target) {
                target_meta.refs = target_meta.refs.saturating_add(1);
            }
        }
        st.queues
            .insert(qid, QueueMeta::new_private(Some(norm_target)));
    }
    wr(pdw_work_queue, qid);
    S_OK
}

pub unsafe extern "win64" fn RtwqLockSharedWorkQueue(
    usage_class: LPCWSTR,
    base_priority: LONG,
    task_id: *mut DWORD,
    pdw_work_queue: *mut DWORD,
) -> HRESULT {
    if usage_class.is_null() || pdw_work_queue.is_null() {
        return E_POINTER;
    }
    wr(pdw_work_queue, RTWQ_CALLBACK_QUEUE_UNDEFINED);
    let class_str = from_wide(usage_class);
    if class_str.is_empty() && (!task_id.is_null() || base_priority != 0) {
        return E_INVALIDARG;
    }
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }

    let req_tid = if !task_id.is_null() { rd(task_id) } else { 0 };
    let key = (class_str.to_ascii_lowercase(), base_priority);

    // Keep allocation and lock bookkeeping synchronized under `state()` (mfplat's
    // work-queue registry never invokes guest COM or re-enters rtworkq) so concurrent
    // LockSharedWorkQueue and UnlockWorkQueue cannot race or poison `shared_queues`.
    let (qid, out_tid) = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        if !is_platform_active() {
            return RTWQ_E_SHUTDOWN;
        }
        let mut reused: Option<(u32, u32)> = None;
        if let Some(&existing_qid) = st.shared_queues.get(&key) {
            if st.queues.contains_key(&existing_qid) {
                if async_work::lock_work_queue(existing_qid) >= 0 {
                    let meta = st.queues.get_mut(&existing_qid).unwrap();
                    meta.refs = meta.refs.saturating_add(1);
                    reused = Some((existing_qid, meta.mmcss.as_ref().map_or(0, |m| m.task_id)));
                } else {
                    st.shared_queues.remove(&key);
                    st.queues.remove(&existing_qid);
                }
            } else {
                st.shared_queues.remove(&key);
            }
        }

        if let Some(pair) = reused {
            pair
        } else {
            let mmcss = if class_str.is_empty() {
                None
            } else {
                match MmcssSettings::new(class_str, req_tid, base_priority) {
                    Ok(settings) => Some(settings),
                    Err(hr) => return hr,
                }
            };
            let mut new_qid = 0u32;
            let hr = async_work::allocate_work_queue(RTWQ_MULTITHREADED_WORKQUEUE, &mut new_qid);
            if hr < 0 {
                return hr;
            }
            let assigned_tid = mmcss.as_ref().map_or(0, |m| m.task_id);
            st.shared_queues.insert(key.clone(), new_qid);
            st.queues.insert(
                new_qid,
                QueueMeta {
                    refs: 1,
                    serial_target: None,
                    mmcss,
                    shared_key: Some(key),
                },
            );
            (new_qid, assigned_tid)
        }
    };

    if !task_id.is_null() {
        wr(task_id, out_tid);
    }
    wr(pdw_work_queue, qid);
    S_OK
}

pub unsafe extern "win64" fn RtwqLockWorkQueue(dw_work_queue: DWORD) -> HRESULT {
    if (dw_work_queue & RTWQ_CALLBACK_QUEUE_PRIVATE_MASK) == 0 {
        return S_OK;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let hr = async_work::lock_work_queue(dw_work_queue);
    if hr >= 0 {
        if let Some(meta) = st.queues.get_mut(&dw_work_queue) {
            meta.refs = meta.refs.saturating_add(1);
        }
    }
    hr
}

pub unsafe extern "win64" fn RtwqUnlockWorkQueue(dw_work_queue: DWORD) -> HRESULT {
    if (dw_work_queue & RTWQ_CALLBACK_QUEUE_PRIVATE_MASK) == 0 {
        return S_OK;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let (hr, cleanup) = async_work::unlock_work_queue(dw_work_queue);
    if hr >= 0 {
        let mut cur = dw_work_queue;
        loop {
            let next_target = if let Some(meta) = st.queues.get_mut(&cur) {
                if meta.refs > 1 {
                    meta.refs -= 1;
                    None
                } else {
                    let removed = st.queues.remove(&cur).unwrap();
                    scheduling().lock().unwrap_or_else(|e| e.into_inner()).remove_queue(cur);
                    if let Some(ref k) = removed.shared_key {
                        if st.shared_queues.get(k) == Some(&cur) {
                            st.shared_queues.remove(k);
                        }
                    }
                    removed.serial_target
                }
            } else {
                None
            };
            match next_target {
                Some(target_id) if (target_id & RTWQ_CALLBACK_QUEUE_PRIVATE_MASK) != 0 => {
                    cur = target_id;
                }
                _ => break,
            }
        }
    }
    drop(st);
    drop(cleanup);
    hr
}

pub unsafe extern "win64" fn RtwqPutWorkItem(
    dw_queue: DWORD,
    l_priority: LONG,
    p_result: *mut c_void,
) -> HRESULT {
    if p_result.is_null() {
        return E_INVALIDARG;
    }
    let Some(generation) = active_generation() else {
        return RTWQ_E_SHUTDOWN;
    };
    async_work::put_result_at_generation(dw_queue, l_priority, p_result, Some(generation))
}

// ============================================================================
// Waiting Work Items & Scheduled Work Items
// ============================================================================

unsafe fn put_waiting_work_item_internal(
    events: Vec<usize>,
    priority: LONG,
    result: *mut c_void,
    key_out: *mut u64,
) -> HRESULT {
    if result.is_null() {
        return E_INVALIDARG;
    }
    let Some(generation) = active_generation() else {
        return RTWQ_E_SHUTDOWN;
    };

    // Pin event objects before dispatch. Reusing an event handle must not
    // redirect an outstanding wait to a different object.
    let cancel = Arc::new(Event::new(true, false, None));
    let mut objects: Vec<Arc<dyn KObject>> = Vec::with_capacity(events.len() + 1);
    objects.push(cancel.clone());
    for event in events {
        let Some(object) = handles::get_as::<Event>(event as HANDLE) else {
            return mfplat::E_HANDLE;
        };
        objects.push(object);
    }
    if let Err(hr) = async_work::validate_target(result) {
        return hr;
    }
    let Some(result) = ComPtr::retain(result) else {
        return E_INVALIDARG;
    };
    let key = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        // AddRef can re-enter shutdown.
        if !is_platform_active() || st.generation != generation {
            return RTWQ_E_SHUTDOWN;
        }
        let key = loop {
            let seq = NEXT_WAIT_SEQ.fetch_add(1, Ordering::Relaxed) & 0x0000_FFFF_FFFF_FFFF;
            let candidate = WAIT_ITEM_KEY_TAG | seq;
            if seq != 0 && !st.waiting_items.contains_key(&candidate) {
                break candidate;
            }
        };
        st.waiting_items.insert(key, WaitEntry::Pending { result, priority, cancel, generation });
        // Even an already-signaled event must publish the key first.
        if !key_out.is_null() {
            wr(key_out, key);
        }
        key
    };
    // A null event is only completed by cancellation. The map owns
    // the reference already, so this needs no blocked worker.
    if objects.len() == 1 {
        return S_OK;
    }
    let spawn_res = crate::thread::spawn(
        Box::new(move || {
            let signaled = matches!(
                handles::wait_for(&objects, false, INFINITE, false),
                WaitResult::Object(index) if index != 0
            );
            if signaled {
                let _apartment = async_work::WorkerApartment::enter();
                unsafe { complete_wait(key, false) };
            }
            0
        }),
        128 * 1024,
        false,
        false,
    );
    if spawn_res.is_err() {
        let entry = state().lock().unwrap_or_else(|e| e.into_inner()).waiting_items.remove(&key);
        if !key_out.is_null() {
            wr(key_out, 0);
        }
        drop(entry);
        return E_FAIL;
    }
    S_OK
}

pub unsafe extern "win64" fn RtwqPutWaitingWorkItem(
    h_event: HANDLE,
    l_priority: LONG,
    p_result: *mut c_void,
    p_key: *mut u64,
) -> HRESULT {
    let events = if h_event.is_null() {
        Vec::new()
    } else {
        vec![h_event as usize]
    };
    put_waiting_work_item_internal(events, l_priority, p_result, p_key)
}

pub unsafe extern "win64" fn RtwqPutMultipleWaitingWorkItem(
    num_events: DWORD,
    ph_events: *const HANDLE,
    l_priority: LONG,
    p_result: *mut c_void,
    p_key: *mut u64,
) -> HRESULT {
    if num_events > 63 || (num_events > 0 && ph_events.is_null()) {
        return E_INVALIDARG;
    }
    let mut events = Vec::with_capacity(num_events as usize);
    for i in 0..(num_events as usize) {
        let h = rd(ph_events.add(i));
        if !h.is_null() {
            events.push(h as usize);
        }
    }
    put_waiting_work_item_internal(events, l_priority, p_result, p_key)
}

pub unsafe extern "win64" fn RtwqScheduleWorkItem(
    p_result: *mut c_void,
    timeout: i64,
    p_key: *mut u64,
) -> HRESULT {
    if p_result.is_null() {
        return E_INVALIDARG;
    }
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    MFScheduleWorkItemEx(p_result, timeout, p_key)
}

pub unsafe extern "win64" fn RtwqCancelWorkItem(key: u64) -> HRESULT {
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    if (key & 0xFFFF_0000_0000_0000) == (WAIT_ITEM_KEY_TAG & 0xFFFF_0000_0000_0000) {
        return complete_wait(key, true);
    }
    async_work::cancel_work_item(key)
}

pub unsafe extern "win64" fn RtwqCancelMultipleWaitingWorkItem(key: u64) -> HRESULT {
    RtwqCancelWorkItem(key)
}

// ============================================================================
// Periodic Callbacks (10 ms period matching MFGetTimerPeriodicity)
// ============================================================================

pub unsafe extern "win64" fn RtwqAddPeriodicCallback(
    callback: *const c_void,
    context: *mut c_void,
    p_key: *mut DWORD,
) -> HRESULT {
    if callback.is_null() {
        return E_INVALIDARG;
    }
    let Some(generation) = active_generation() else {
        return RTWQ_E_SHUTDOWN;
    };

    let entry = PeriodicEntry::new();
    let cb_addr = callback as usize;
    // Keep the context alive until thread creation succeeds or fails. A
    // failed spawn drops its closure before we can mark the entry finished.
    let retained_context = ComPtr::retain(context).map(Arc::new);
    let context = retained_context.clone();
    let key = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        if !is_platform_active() || st.generation != generation {
            return RTWQ_E_SHUTDOWN;
        }
        let key = loop {
            let candidate = NEXT_PERIODIC_KEY.fetch_add(1, Ordering::Relaxed);
            if candidate != 0 && !st.periodic_items.contains_key(&candidate) {
                break candidate;
            }
        };
        st.periodic_items.insert(key, Arc::clone(&entry));
        if !p_key.is_null() {
            wr(p_key, key);
        }
        key
    };

    let entry_bg = Arc::clone(&entry);
    let spawn_res = crate::thread::spawn(
        Box::new(move || {
            entry_bg.completion.start();
            let apartment = async_work::WorkerApartment::enter();
            let ctx_addr = context.as_deref().map_or(0, ComPtr::as_usize);
            let period = Duration::from_millis(PERIODIC_PERIOD_MS);
            let mut next = std::time::Instant::now() + period;
            loop {
                {
                    let guard = entry_bg.wake_mu.lock().unwrap_or_else(|e| e.into_inner());
                    if entry_bg.cancelled.load(Ordering::Acquire) {
                        break;
                    }
                    let _ = entry_bg
                        .wake_cv
                        .wait_timeout_while(guard, next.saturating_duration_since(std::time::Instant::now()), |wake| !*wake)
                        .unwrap_or_else(|e| e.into_inner());
                }
                if entry_bg.cancelled.load(Ordering::Acquire) {
                    break;
                }
                unsafe {
                    crate::call_guest8(cb_addr, ctx_addr as u64, 0, 0, 0, 0, 0, 0, 0);
                }
                // Charge Invoke time to the current period and skip
                // missed ticks without a burst of catch-up callbacks.
                next += period;
                let now = std::time::Instant::now();
                if next <= now {
                    next = now + period;
                }
            }
            drop(context);
            drop(apartment);
            entry_bg.completion.finish();
            0
        }),
        128 * 1024,
        false,
        false,
    );

    if spawn_res.is_err() {
        {
            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
            st.periodic_items.remove(&key);
        }
        // A concurrent shutdown may already be waiting for this worker.
        entry.completion.finish();
        if !p_key.is_null() {
            wr(p_key, 0);
        }
        return E_FAIL;
    }
    S_OK
}

pub unsafe extern "win64" fn RtwqRemovePeriodicCallback(key: DWORD) -> HRESULT {
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    let entry = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.periodic_items.remove(&key)
    };
    let Some(entry) = entry else {
        return RTWQ_E_NOT_FOUND;
    };
    entry.cancel();
    entry.completion.wait();
    S_OK
}

// ============================================================================
// MMCSS Registration & Query Exports
// ============================================================================

// The Begin/End association belongs to the result. This also releases
// abandoned requests on final Release, without a global pointer cache.
struct MmcssOperation {
    task_id: Option<u32>,
    ended: AtomicBool,
}

#[derive(Clone)]
struct MmcssSettings {
    class: String,
    task_id: u32,
    priority: i32,
    worker_priority: i32,
}

impl MmcssSettings {
    fn new(class: String, requested_task: u32, priority: i32) -> Result<Self, HRESULT> {
        use crate::misc::avrt::{task_class, Class};
        // Use the same class database as avrt, with ordinary Darwin QoS
        // for audio queues. Work queue registration never requests a Mach
        // time constraint or changes the process's audio scheduling policy.
        let base = match task_class(&class) {
            Some(Class::Boost(base)) => base,
            Some(Class::Realtime) => 2,
            None => return Err(0x8007_060Eu32 as HRESULT), // ERROR_INVALID_TASK_NAME
        };
        Ok(Self {
            class,
            task_id: alloc_mmcss_task_id(requested_task),
            priority,
            worker_priority: base.saturating_add(priority).clamp(-15, 15),
        })
    }
}

impl RtwqState {
    // The platform registration applies to system queues only. A serial
    // queue without an override executes on its underlying worker pool.
    fn queue_mmcss(&self, queue_id: u32) -> Option<&MmcssSettings> {
        let mut queue = normalize_queue_id(queue_id);
        loop {
            let meta = self.queues.get(&queue);
            if let Some(mmcss) = meta.and_then(|m| m.mmcss.as_ref()) {
                return Some(mmcss);
            }
            if queue & RTWQ_CALLBACK_QUEUE_PRIVATE_MASK == 0 {
                return self.platform_mmcss.as_ref();
            }
            queue = meta?.serial_target?;
        }
    }
}

pub(super) struct WorkerPriorityGuard(());

impl Drop for WorkerPriorityGuard {
    fn drop(&mut self) {
        // A callback can call SetThreadPriority. Restore the worker's
        // current Win32 priority, including changes made in the callback.
        let priority = crate::thread::current_thread_object()
            .map_or(0, |thread| thread.priority.load(Ordering::Relaxed));
        crate::thread::sched::apply_self_qos(priority);
    }
}

pub(super) fn scoped_worker_priority(queue: u32) -> Option<WorkerPriorityGuard> {
    let priority = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.queue_mmcss(queue)?.worker_priority
    };
    crate::thread::sched::apply_self_qos(priority);
    Some(WorkerPriorityGuard(()))
}

pub unsafe extern "win64" fn RtwqGetWorkQueueMMCSSClass(
    dw_work_queue: DWORD,
    pwsz_class: LPWSTR,
    pcch_class: *mut DWORD,
) -> HRESULT {
    if pcch_class.is_null() {
        return E_POINTER;
    }
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    let wide = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        if !validate_queue_exists(&st, dw_work_queue) {
            return RTWQ_E_INVALID_WORKQUEUE;
        }
        st.queue_mmcss(dw_work_queue)
            .map(|settings| to_wide(&settings.class))
            .unwrap_or_default()
    };
    let required = (wide.len() + 1) as u32;
    let cap = if pwsz_class.is_null() { 0 } else { rd(pcch_class) };
    wr(pcch_class, required);
    if cap < required {
        return RTWQ_E_BUFFERTOOSMALL;
    }
    for (i, &u) in wide.iter().enumerate() {
        wr(pwsz_class.add(i), u);
    }
    wr(pwsz_class.add(wide.len()), 0u16);
    S_OK
}

pub unsafe extern "win64" fn RtwqGetWorkQueueMMCSSTaskId(
    dw_work_queue: DWORD,
    pdw_task_id: *mut DWORD,
) -> HRESULT {
    if pdw_task_id.is_null() {
        return E_POINTER;
    }
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !validate_queue_exists(&st, dw_work_queue) {
        return RTWQ_E_INVALID_WORKQUEUE;
    }
    wr(pdw_task_id, st.queue_mmcss(dw_work_queue).map_or(0, |m| m.task_id));
    S_OK
}

pub unsafe extern "win64" fn RtwqGetWorkQueueMMCSSPriority(
    dw_work_queue: DWORD,
    pl_priority: *mut LONG,
) -> HRESULT {
    if pl_priority.is_null() {
        return E_POINTER;
    }
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !validate_queue_exists(&st, dw_work_queue) {
        return RTWQ_E_INVALID_WORKQUEUE;
    }
    wr(pl_priority, st.queue_mmcss(dw_work_queue).map_or(0, |m| m.priority));
    S_OK
}

// Keep the queue alive until the control item finishes or fails to enqueue.
struct QueuePin(DWORD);

impl Drop for QueuePin {
    fn drop(&mut self) {
        unsafe { RtwqUnlockWorkQueue(self.0) };
    }
}

unsafe fn begin_mmcss(
    queue: DWORD,
    settings: Option<MmcssSettings>,
    callback: *mut c_void,
    done_state: *mut c_void,
) -> HRESULT {
    if callback.is_null() {
        return E_POINTER;
    }
    let Some(generation) = active_generation() else {
        return RTWQ_E_SHUTDOWN;
    };
    let queue = normalize_queue_id(queue);
    let hr = RtwqLockWorkQueue(queue);
    if hr < 0 {
        return hr;
    }
    let pin = QueuePin(queue);
    let mut ar = std::ptr::null_mut();
    let hr = MFCreateAsyncResult(std::ptr::null_mut(), callback, done_state, &mut ar);
    if hr < 0 {
        return hr;
    }
    let Some(result) = ComPtr::from_raw(ar) else {
        return E_FAIL;
    };
    let Some(extension) = async_work::async_extension(ar) else {
        return E_FAIL;
    };
    let operation = MmcssOperation {
        task_id: settings.as_ref().map(|m| m.task_id),
        ended: AtomicBool::new(false),
    };
    if extension.set(Box::new(operation)).is_err() {
        return E_FAIL;
    }

    // Commit on the target queue in work item order. The completion
    // receives this operation's status, even if the platform shut down
    // between submission and execution.
    async_work::queue_control_item(
        queue,
        result.as_ptr(),
        Box::new(move || {
            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
            if !is_platform_active() || st.generation != generation {
                return RTWQ_E_SHUTDOWN;
            }
            if !validate_queue_exists(&st, queue) {
                return RTWQ_E_INVALID_WORKQUEUE;
            }
            st.queues.entry(queue).or_default().mmcss = settings;
            S_OK
        }),
        Box::new(move || drop(pin)),
    )
}

unsafe fn end_mmcss(result: *mut c_void, registering: bool, out_task_id: *mut DWORD) -> HRESULT {
    if result.is_null() {
        return E_POINTER;
    }
    let Some(operation) = async_work::async_extension(result)
        .and_then(|cell| cell.get())
        .and_then(|value| value.downcast_ref::<MmcssOperation>())
    else {
        return E_INVALIDARG;
    };
    if registering != operation.task_id.is_some() {
        return E_INVALIDARG;
    }
    if operation.ended.swap(true, Ordering::AcqRel) {
        return mfplat::MF_E_INVALIDREQUEST;
    }
    let hr = com_call_slot(result, 4, 0, 0, 0);
    if hr >= 0 && !out_task_id.is_null() {
        if let Some(task_id) = operation.task_id {
            wr(out_task_id, task_id);
        }
    }
    hr
}

pub unsafe extern "win64" fn RtwqBeginRegisterWorkQueueWithMMCSS(
    dw_work_queue: DWORD,
    wsz_class: LPCWSTR,
    dw_task_id: DWORD,
    l_priority: LONG,
    p_done_callback: *mut c_void,
    p_done_state: *mut c_void,
) -> HRESULT {
    if wsz_class.is_null() || p_done_callback.is_null() {
        return E_POINTER;
    }
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    let settings = match MmcssSettings::new(from_wide(wsz_class), dw_task_id, l_priority) {
        Ok(settings) => settings,
        Err(hr) => return hr,
    };
    begin_mmcss(dw_work_queue, Some(settings), p_done_callback, p_done_state)
}

pub unsafe extern "win64" fn RtwqEndRegisterWorkQueueWithMMCSS(
    p_result: *mut c_void,
    pdw_task_id: *mut DWORD,
) -> HRESULT {
    end_mmcss(p_result, true, pdw_task_id)
}

pub unsafe extern "win64" fn RtwqBeginUnregisterWorkQueueWithMMCSS(
    dw_work_queue: DWORD,
    p_done_callback: *mut c_void,
    p_done_state: *mut c_void,
) -> HRESULT {
    begin_mmcss(dw_work_queue, None, p_done_callback, p_done_state)
}

pub unsafe extern "win64" fn RtwqEndUnregisterWorkQueueWithMMCSS(
    p_result: *mut c_void,
) -> HRESULT {
    end_mmcss(p_result, false, std::ptr::null_mut())
}

pub unsafe extern "win64" fn RtwqRegisterPlatformWithMMCSS(
    wsz_class: LPCWSTR,
    pdw_task_id: *mut DWORD,
    l_priority: LONG,
) -> HRESULT {
    if wsz_class.is_null() || pdw_task_id.is_null() {
        return E_POINTER;
    }
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    let settings = match MmcssSettings::new(from_wide(wsz_class), rd(pdw_task_id), l_priority) {
        Ok(settings) => settings,
        Err(hr) => return hr,
    };
    let task_id = settings.task_id;
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    st.platform_mmcss = Some(settings);
    wr(pdw_task_id, task_id);
    S_OK
}

pub unsafe extern "win64" fn RtwqUnregisterPlatformFromMMCSS() -> HRESULT {
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.platform_mmcss = None;
    S_OK
}

/// Alias matching callers looking up `RtwqUnregisterPlatformWithMMCSS`.
pub unsafe extern "win64" fn RtwqUnregisterPlatformWithMMCSS() -> HRESULT {
    RtwqUnregisterPlatformFromMMCSS()
}

// ============================================================================
// Long-Running, Deadlines & I/O Join Helpers
// ============================================================================

// Win32 deadlines and long-running work are scheduling hints. Use a local
// dispatch policy, without requesting a real-time thread or changing QoS.
// https://learn.microsoft.com/windows/win32/api/rtworkq/nf-rtworkq-rtwqsetdeadline2
// https://learn.microsoft.com/windows/win32/api/rtworkq/nf-rtworkq-rtwqsetlongrunning
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Deadline {
    pre_deadline: Duration,
    deadline: Duration,
}

impl Deadline {
    fn from_hns(deadline: i64, pre_deadline: i64) -> Option<Self> {
        fn duration(hns: i64) -> Option<Duration> {
            let hns = u64::try_from(hns).ok()?;
            // Avoid overflowing a u64 when converting long intervals to ns.
            Some(Duration::new(hns / 10_000_000, (hns % 10_000_000) as u32 * 100))
        }
        let deadline = duration(deadline)?;
        let pre_deadline = if pre_deadline == 0 {
            deadline
        } else {
            duration(pre_deadline)?.min(deadline)
        };
        Some(Self { pre_deadline, deadline })
    }
}

// Worker dispatch already holds a pool mutex, while closing a queue locks
// RTWQ state first and then that pool. Keep the hint table independent.
// Its methods never acquire either lock or call into guest code.
#[derive(Default)]
struct SchedulingHints {
    long_running: std::collections::HashSet<u32>,
    requests: HashMap<usize, (u32, Deadline)>,
    earliest: HashMap<u32, Deadline>,
}

static HAS_DEADLINES: AtomicBool = AtomicBool::new(false);
static HAS_LONG_RUNNING: AtomicBool = AtomicBool::new(false);

fn scheduling() -> &'static Mutex<SchedulingHints> {
    static HINTS: OnceLock<Mutex<SchedulingHints>> = OnceLock::new();
    HINTS.get_or_init(Default::default)
}

impl SchedulingHints {
    fn publish(&self) {
        HAS_DEADLINES.store(!self.earliest.is_empty(), Ordering::Release);
        HAS_LONG_RUNNING.store(!self.long_running.is_empty(), Ordering::Release);
    }

    fn refresh(&mut self, queue: u32) {
        // Overlapping registrations allow an application to install a
        // replacement request before cancelling the previous one.
        let first = self.requests.values()
            .filter_map(|(id, deadline)| (*id == queue).then_some(*deadline))
            .min();
        if let Some(first) = first {
            self.earliest.insert(queue, first);
        } else {
            self.earliest.remove(&queue);
        }
        self.publish();
    }

    fn remove_queue(&mut self, queue: u32) {
        self.requests.retain(|_, (id, _)| *id != queue);
        self.earliest.remove(&queue);
        self.long_running.remove(&queue);
        self.publish();
    }
}

pub(super) fn long_running(queue: u32) -> bool {
    HAS_LONG_RUNNING.load(Ordering::Acquire) && scheduling()
        .lock().unwrap_or_else(|e| e.into_inner())
        .long_running.contains(&queue)
}

// Among ready items in the same explicit priority class, use the earliest
// requested dispatch time. A pre-deadline is the first scheduling target,
// then final deadline and finally FIFO. Re-evaluate on dispatch so cancellation
// applies to items still waiting in the pool.
pub(super) fn deadline_index(
    ready: impl Iterator<Item = (u32, std::time::Instant)>,
) -> usize {
    if !HAS_DEADLINES.load(Ordering::Acquire) {
        return 0;
    }
    let hints = scheduling().lock().unwrap_or_else(|e| e.into_inner());
    ready.enumerate().filter_map(|(index, (queue, submitted))| {
        let timing = hints.earliest.get(&queue)?;
        let early = submitted.checked_add(timing.pre_deadline)?;
        let due = submitted.checked_add(timing.deadline)?;
        Some((early, due, index))
    }).min().map_or(0, |(_, _, index)| index)
}

pub unsafe extern "win64" fn RtwqSetLongRunning(dw_work_queue: DWORD, enable: BOOL) -> HRESULT {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    if !validate_queue_exists(&st, dw_work_queue) {
        return RTWQ_E_INVALID_WORKQUEUE;
    }
    let queue = normalize_queue_id(dw_work_queue);
    let mut hints = scheduling().lock().unwrap_or_else(|e| e.into_inner());
    if enable != 0 {
        hints.long_running.insert(queue);
    } else {
        hints.long_running.remove(&queue);
    }
    hints.publish();
    S_OK
}

pub unsafe extern "win64" fn RtwqSetDeadline(
    dw_work_queue: DWORD,
    deadline_100ns: i64,
    p_request: *mut HANDLE,
) -> HRESULT {
    RtwqSetDeadline2(dw_work_queue, deadline_100ns, 0, p_request)
}

pub unsafe extern "win64" fn RtwqSetDeadline2(
    dw_work_queue: DWORD,
    deadline_100ns: i64,
    pre_deadline_100ns: i64,
    p_request: *mut HANDLE,
) -> HRESULT {
    if p_request.is_null() {
        return E_POINTER;
    }
    write_null_out(p_request);
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    if !validate_queue_exists(&st, dw_work_queue) {
        return RTWQ_E_INVALID_WORKQUEUE;
    }
    let Some(deadline) = Deadline::from_hns(deadline_100ns, pre_deadline_100ns) else {
        return E_INVALIDARG;
    };
    let queue = normalize_queue_id(dw_work_queue);
    let mut hints = scheduling().lock().unwrap_or_else(|e| e.into_inner());
    let token = loop {
        let token = NEXT_TOKEN.fetch_add(4, Ordering::Relaxed);
        if token != 0 && !hints.requests.contains_key(&token) {
            break token;
        }
    };
    hints.requests.insert(token, (queue, deadline));
    hints.refresh(queue);
    wr(p_request, token as HANDLE);
    S_OK
}

pub unsafe extern "win64" fn RtwqCancelDeadline(h_request: HANDLE) -> HRESULT {
    if h_request.is_null() {
        return E_INVALIDARG;
    }
    let mut hints = scheduling().lock().unwrap_or_else(|e| e.into_inner());
    let Some((queue, _)) = hints.requests.remove(&(h_request as usize)) else {
        return RTWQ_E_NOT_FOUND;
    };
    hints.refresh(queue);
    S_OK
}

// MFASYNCRESULT and RTWQASYNCRESULT share the Win64 OVERLAPPED prefix.
// https://learn.microsoft.com/windows/win32/api/mfapi/ns-mfapi-mfasyncresult
// https://learn.microsoft.com/windows/win32/api/rtworkq/nf-rtworkq-rtwqjoinworkqueue
// The binding identity, not a handle number, identifies the object we
// unbind. A handle can be recycled between Join and Unjoin.
struct IoJoin {
    queue: DWORD,
    binding: Arc<file::IoCompletionBinding>,
    tap: file::CompletionTap,
}

impl Drop for IoJoin {
    fn drop(&mut self) {
        file::unbind_completion_tap(&self.binding, &self.tap);
    }
}

fn win32_hresult(status: u32) -> HRESULT {
    if status as i32 <= 0 {
        status as HRESULT
    } else {
        (0x8007_0000 | (status & 0xffff)) as HRESULT
    }
}

pub unsafe extern "win64" fn RtwqJoinWorkQueue(
    dw_work_queue: DWORD,
    h_file: HANDLE,
    p_cookie: *mut HANDLE,
) -> HRESULT {
    if p_cookie.is_null() {
        return E_POINTER;
    }
    write_null_out(p_cookie);
    let Some(generation) = active_generation() else {
        return RTWQ_E_SHUTDOWN;
    };
    let queue = normalize_queue_id(dw_work_queue);
    let hr = RtwqLockWorkQueue(queue);
    if hr < 0 {
        return hr;
    }
    let pin = Arc::new(QueuePin(queue));
    let tap: file::CompletionTap = Arc::new(move |overlapped, error, bytes| {
        let (hr, bytes) = match u32::try_from(bytes) {
            Ok(bytes) => (win32_hresult(error), bytes),
            Err(_) => (win32_hresult(534), 0), // ERROR_ARITHMETIC_OVERFLOW
        };
        let result = async_work::capture_io_result(overlapped, hr, bytes)?;
        let keep_queue = Arc::clone(&pin);
        Some(Box::new(move || {
            let hr = async_work::dispatch_io_result(
                queue, generation, result, Box::new(move || drop(keep_queue)),
            );
            if hr < 0 && hr != RTWQ_E_SHUTDOWN {
                log::warn!(target: "rtworkq", "I/O completion could not be queued on {queue:#x}: {hr:#x}");
            }
        }))
    });
    let binding = match file::bind_completion_tap(h_file, Arc::clone(&tap)) {
        Ok(binding) => binding,
        Err(error) => return win32_hresult(error),
    };
    let join = IoJoin { queue, binding, tap };
    let cookie = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        if !is_platform_active() || st.generation != generation {
            return RTWQ_E_SHUTDOWN;
        }
        let cookie = loop {
            let token = NEXT_TOKEN.fetch_add(4, Ordering::Relaxed);
            if token != 0 && !st.joins.contains_key(&token) {
                break token;
            }
        };
        st.joins.insert(cookie, join);
        cookie
    };
    wr(p_cookie, cookie as HANDLE);
    S_OK
}

pub unsafe extern "win64" fn RtwqUnjoinWorkQueue(
    dw_work_queue: DWORD,
    cookie: HANDLE,
) -> HRESULT {
    if cookie.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let id = cookie as usize;
        let queue = normalize_queue_id(dw_work_queue);
        if st.joins.get(&id).is_none_or(|join| join.queue != queue) {
            return RTWQ_E_NOT_FOUND;
        }
        st.joins.remove(&id)
    };
    // Detaching the file and releasing the queue pin both need their own
    // synchronization, including the RTWQ registry mutex just released.
    drop(removed);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{register_vtable, Guid, IID_IUnknown};
    use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent, WaitForSingleObject};
    use crate::types::{E_NOTIMPL, FALSE, TRUE, WAIT_OBJECT_0};
    use crate::misc::mfplat::IID_IMFAsyncCallback;
    use std::sync::atomic::AtomicI32 as TestAtomicI32;

    #[repr(C)]
    struct TestCallback {
        vtbl: *const usize,
        refs: AtomicU32,
        invoked: AtomicU32,
        last_status: TestAtomicI32,
        last_result: AtomicUsize,
        reenter_result: AtomicUsize,
        event: HANDLE,
        gate: HANDLE,
        serial: u32,
    }

    unsafe extern "win64" fn tc_qi(
        this: *mut TestCallback,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        let g = rd(riid);
        if g == IID_IUnknown || g == IID_IMFAsyncCallback {
            (&*this).refs.fetch_add(1, Ordering::Relaxed);
            wr(ppv, this as *mut c_void);
            S_OK
        } else {
            wr(ppv, std::ptr::null_mut());
            crate::types::E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn tc_add_ref(this: *mut TestCallback) -> u32 {
        (&*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn tc_release(this: *mut TestCallback) -> u32 {
        let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            let last_res = (&*this).last_result.swap(0, Ordering::AcqRel);
            if last_res != 0 {
                com_call_release(last_res as *mut c_void);
            }
            if !(*this).gate.is_null() {
                CloseHandle((*this).gate);
            }
            let ev = (&*this).event;
            if !ev.is_null() {
                CloseHandle(ev);
            }
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn tc_get_params(
        _this: *mut TestCallback,
        _flags: *mut u32,
        _queue: *mut u32,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn tc_invoke(this: *mut TestCallback, result: *mut c_void) -> HRESULT {
        let cb = &*this;
        let status = com_call_slot(result, 4, 0, 0, 0);
        cb.last_status.store(status, Ordering::Release);
        if !result.is_null() {
            com_call_add_ref(result);
        }
        let prev = cb.last_result.swap(result as usize, Ordering::AcqRel);
        if prev != 0 {
            com_call_release(prev as *mut c_void);
        }
        cb.invoked.fetch_add(1, Ordering::AcqRel);
        if !cb.event.is_null() {
            SetEvent(cb.event);
        }
        S_OK
    }

    fn tc_vtable() -> &'static [usize; 5] {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        VTBL.get_or_init(|| {
            register_vtable([
                tc_qi as *const () as usize,
                tc_add_ref as *const () as usize,
                tc_release as *const () as usize,
                tc_get_params as *const () as usize,
                tc_invoke as *const () as usize,
            ])
        })
    }

    unsafe fn make_test_callback() -> *mut TestCallback {
        let ev = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
        Box::into_raw(Box::new(TestCallback {
            vtbl: tc_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            invoked: AtomicU32::new(0),
            last_status: TestAtomicI32::new(0),
            last_result: AtomicUsize::new(0),
            reenter_result: AtomicUsize::new(0),
            event: ev,
            gate: std::ptr::null_mut(),
            serial: 0,
        }))
    }

    unsafe fn release_callback(cb: *mut TestCallback) {
        // tc_invoke retains a result which in turn owns the callback.
        // Break that cycle before releasing the test's reference.
        let result = (*cb).last_result.swap(0, Ordering::AcqRel) as *mut c_void;
        if !result.is_null() {
            com_call_release(result);
        }
        com_call_release(cb.cast());
    }

    #[test]
    fn mfplat_queue_forwarders_share_handlers_and_reference_counts() {
        let forwarders = [
            ("MFAddPeriodicCallback", RtwqAddPeriodicCallback as *const ()),
            ("MFAllocateWorkQueueEx", RtwqAllocateWorkQueue as *const ()),
            ("MFBeginRegisterWorkQueueWithMMCSSEx", RtwqBeginRegisterWorkQueueWithMMCSS as *const ()),
            ("MFBeginUnregisterWorkQueueWithMMCSS", RtwqBeginUnregisterWorkQueueWithMMCSS as *const ()),
            ("MFEndRegisterWorkQueueWithMMCSS", RtwqEndRegisterWorkQueueWithMMCSS as *const ()),
            ("MFEndUnregisterWorkQueueWithMMCSS", RtwqEndUnregisterWorkQueueWithMMCSS as *const ()),
            ("MFGetWorkQueueMMCSSClass", RtwqGetWorkQueueMMCSSClass as *const ()),
            ("MFGetWorkQueueMMCSSPriority", RtwqGetWorkQueueMMCSSPriority as *const ()),
            ("MFGetWorkQueueMMCSSTaskId", RtwqGetWorkQueueMMCSSTaskId as *const ()),
            ("MFJoinWorkQueue", RtwqJoinWorkQueue as *const ()),
            ("MFUnjoinWorkQueue", RtwqUnjoinWorkQueue as *const ()),
            ("MFLockPlatform", RtwqLockPlatform as *const ()),
            ("MFLockSharedWorkQueue", RtwqLockSharedWorkQueue as *const ()),
            ("MFPutWaitingWorkItem", RtwqPutWaitingWorkItem as *const ()),
            ("MFRegisterPlatformWithMMCSS", RtwqRegisterPlatformWithMMCSS as *const ()),
            ("MFRemovePeriodicCallback", RtwqRemovePeriodicCallback as *const ()),
            ("MFUnlockPlatform", RtwqUnlockPlatform as *const ()),
            ("MFUnregisterPlatformFromMMCSS", RtwqUnregisterPlatformFromMMCSS as *const ()),
            ("MFBeginRegisterWorkQueueWithMMCSS", mfplat::MFBeginRegisterWorkQueueWithMMCSS as *const ()),
        ];
        for (name, address) in forwarders {
            assert_eq!(crate::lookup("mfplat.dll", name), Some(address), "{name}");
        }
        unsafe {
            let initial = startup_ref_count();
            assert_eq!(mfplat::MFStartup(mfplat::MF_VERSION, 0), S_OK);
            let locks = PLATFORM_LOCK.load(Ordering::Acquire);
            assert!(locks > 0);
            assert_eq!(RtwqStartup(), S_OK);
            assert_eq!(startup_ref_count(), initial + 2);
            assert_eq!(PLATFORM_LOCK.load(Ordering::Acquire), locks);
            assert_eq!(mfplat::MFShutdown(), S_OK);

            let mut storage = [0xa5u8; 6];
            let id = storage.as_mut_ptr().add(1).cast::<u32>();
            for _ in 0..locks {
                assert_eq!(mfplat::MFUnlockPlatform(), S_OK);
            }
            assert_eq!(mfplat::MFAllocateWorkQueue(id), RTWQ_E_SHUTDOWN);
            assert_eq!(rd(id), 0);
            assert_eq!(RtwqUnlockPlatform(), S_OK);
            assert_eq!(PLATFORM_LOCK.load(Ordering::Acquire), -1);
            assert_eq!(RtwqAllocateWorkQueue(0, id), RTWQ_E_SHUTDOWN);
            assert_eq!(mfplat::MFLockPlatform(), S_OK);
            for _ in 0..locks {
                assert_eq!(RtwqLockPlatform(), S_OK);
            }
            assert_eq!(mfplat::MFAllocateWorkQueueEx(3, id), E_INVALIDARG);
            assert_eq!(mfplat::MFAllocateWorkQueueEx(2, id), S_OK);
            let q = rd(id);
            assert_ne!(q & RTWQ_CALLBACK_QUEUE_PRIVATE_MASK, 0);
            assert_eq!((storage[0], storage[5]), (0xa5, 0xa5));
            let mut serial = 0;
            assert_eq!(mfplat::MFAllocateSerialWorkQueue(q, &mut serial), S_OK);
            assert_eq!(mfplat::MFLockWorkQueue(q), S_OK);
            assert_eq!(RtwqUnlockWorkQueue(q), S_OK);
            assert_eq!(mfplat::MFUnlockWorkQueue(q), S_OK);
            let mut tid = u32::MAX;
            assert_eq!(RtwqGetWorkQueueMMCSSTaskId(q, &mut tid), S_OK);
            assert_eq!(tid, 0);
            assert_eq!(RtwqUnlockWorkQueue(serial), S_OK);
            assert_eq!(mfplat::MFLockWorkQueue(q), RTWQ_E_INVALID_WORKQUEUE);

            let regular = [0u16];
            assert_eq!(mfplat::MFLockSharedWorkQueue(regular.as_ptr(), 0, &mut tid, id), E_INVALIDARG);
            assert_eq!(mfplat::MFLockSharedWorkQueue(regular.as_ptr(), 1, std::ptr::null_mut(), id), E_INVALIDARG);
            assert_eq!(mfplat::MFLockSharedWorkQueue(regular.as_ptr(), 0, std::ptr::null_mut(), id), S_OK);
            let shared = rd(id);
            assert_eq!(RtwqLockSharedWorkQueue(regular.as_ptr(), 0, std::ptr::null_mut(), id), S_OK);
            assert_eq!(rd(id), shared);
            assert_eq!(RtwqUnlockWorkQueue(shared), S_OK);
            assert_eq!(mfplat::MFUnlockWorkQueue(shared), S_OK);
            assert_eq!(RtwqShutdown(), S_OK);
            assert_eq!(startup_ref_count(), initial);
            if initial == 0 {
                assert_eq!(mfplat::MFShutdown(), S_OK);
                assert_eq!(startup_ref_count(), 0);
                assert_eq!(mfplat::MFAllocateWorkQueue(id), RTWQ_E_SHUTDOWN);
            }
        }
    }

    #[test]
    fn native_result_event_is_owned_and_ignored_when_callback_is_present() {
        unsafe {
            assert_eq!(RtwqStartup(), S_OK);
            let null = std::ptr::null_mut();
            let cb = make_test_callback();
            let mut with_callback = null;
            let mut event_only = null;
            assert_eq!(MFCreateAsyncResult(null, cb.cast(), null, &mut with_callback), S_OK);
            assert_eq!(MFCreateAsyncResult(null, null, null, &mut event_only), S_OK);
            let ignored = CreateEventW(null, FALSE, FALSE, std::ptr::null());
            let completion = CreateEventW(null, FALSE, FALSE, std::ptr::null());
            wr(with_callback.cast::<u8>().add(0x38).cast::<HANDLE>(), ignored);
            wr(event_only.cast::<u8>().add(0x38).cast::<HANDLE>(), completion);
            assert_eq!(MFInvokeCallback(with_callback), S_OK);
            assert_eq!(WaitForSingleObject((*cb).event, 3000), WAIT_OBJECT_0);
            // A second item on the same single-worker queue confirms that
            // the callback's full completion path has already returned.
            assert_eq!(RtwqPutWorkItem(RTWQ_CALLBACK_QUEUE_STANDARD, 0, event_only), S_OK);
            assert_eq!(WaitForSingleObject(completion, 3000), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(ignored, 0), crate::types::WAIT_TIMEOUT);
            // MF and RTWQ use the same fallback for undefined system IDs.
            assert_eq!(mfplat::MFPutWorkItemEx2(6, 0, event_only), S_OK);
            assert_eq!(WaitForSingleObject(completion, 3000), WAIT_OBJECT_0);
            assert_eq!(RtwqPutWorkItem(0x0000_ffff, 0, event_only), S_OK);
            assert_eq!(WaitForSingleObject(completion, 3000), WAIT_OBJECT_0);
            assert_eq!(mfplat::MFPutWorkItem(0, cb.cast(), null), S_OK);
            assert_eq!(WaitForSingleObject((*cb).event, 3000), WAIT_OBJECT_0);
            assert_eq!(
                mfplat::MFPutWorkItemEx2(0xdead_0001, 0, event_only),
                RTWQ_E_INVALID_WORKQUEUE
            );
            assert_eq!(RtwqInvokeCallback(event_only), S_OK);
            assert_eq!(WaitForSingleObject(completion, 0), WAIT_OBJECT_0);
            release_callback(cb);
            assert_eq!(com_call_release(with_callback), 0);
            assert!(handles::get(ignored).is_none());
            com_call_release(event_only);

            // The writable hEvent field cannot transfer ownership of a
            // different kernel object, such as a pipe, to a result.
            let mut reader = null;
            let mut writer = null;
            assert_eq!(file::CreatePipe(&mut reader, &mut writer, null, 4096), TRUE);
            let mut invalid = null;
            assert_eq!(MFCreateAsyncResult(null, null, null, &mut invalid), S_OK);
            wr(invalid.cast::<u8>().add(0x38).cast::<HANDLE>(), reader);
            assert_eq!(RtwqInvokeCallback(invalid), mfplat::E_HANDLE);
            assert_eq!(RtwqPutWorkItem(1, 0, invalid), mfplat::E_HANDLE);
            assert_eq!(RtwqPutWaitingWorkItem(null, 0, invalid, null.cast()), mfplat::E_HANDLE);
            assert_eq!(com_call_release(invalid), 0);
            assert_eq!(CloseHandle(reader), TRUE);
            assert_eq!(CloseHandle(writer), TRUE);
            assert_eq!(RtwqShutdown(), S_OK);
        }
    }

    #[test]
    fn result_locks_and_private_extensions_end_with_their_owner() {
        struct Token(Arc<AtomicU32>);
        impl Drop for Token {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::Release);
            }
        }
        unsafe {
            let null = std::ptr::null_mut();
            let before = startup_ref_count();
            assert_eq!(RtwqStartup(), S_OK);
            let base = PLATFORM_LOCK.load(Ordering::Acquire);
            let cached = state().lock().unwrap().cached_result_locks;
            let mut first = null;
            let mut second = null;
            assert_eq!(MFCreateAsyncResult(null, null, null, &mut first), S_OK);
            assert_eq!(RtwqCreateAsyncResult(null, null, null, &mut second), S_OK);
            let peak = base + 2u32.saturating_sub(cached) as i32;
            assert_eq!(PLATFORM_LOCK.load(Ordering::Acquire), peak);
            let token = Arc::new(AtomicU32::new(0));
            let extension = async_work::async_extension(first).unwrap();
            assert!(extension.set(Box::new(Token(Arc::clone(&token)))).is_ok());
            assert!(async_work::async_extension(second).unwrap().get().is_none());
            assert!(async_work::async_extension(null).is_none());
            let event = CreateEventW(null, FALSE, FALSE, std::ptr::null());
            wr(first.cast::<u8>().add(0x38).cast::<HANDLE>(), event);
            assert_eq!(com_call_release(first), 0);
            assert!(handles::get(event).is_none());
            assert_eq!(token.load(Ordering::Acquire), 1);
            assert_eq!(PLATFORM_LOCK.load(Ordering::Acquire), peak);
            let mut reused = null;
            assert_eq!(MFCreateAsyncResult(null, null, null, &mut reused), S_OK);
            assert!(async_work::async_extension(reused).unwrap().get().is_none());
            assert_eq!(PLATFORM_LOCK.load(Ordering::Acquire), peak);
            com_call_release(reused);
            assert_eq!(mfplat::MFShutdown(), S_OK);
            if before == 0 {
                assert_eq!(PLATFORM_LOCK.load(Ordering::Acquire), base - cached as i32);
            }
            com_call_release(second);
            if before == 0 {
                assert_eq!(PLATFORM_LOCK.load(Ordering::Acquire), base - 1 - cached as i32);
            }
        }
    }

    #[test]
    fn relative_and_absolute_timers_respect_expiry_and_cancellation() {
        unsafe {
            let null = std::ptr::null_mut();
            assert_eq!(RtwqStartup(), S_OK);
            let mut result = null;
            assert_eq!(MFCreateAsyncResult(null, null, null, &mut result), S_OK);
            let event = CreateEventW(null, FALSE, FALSE, std::ptr::null());
            wr(result.cast::<u8>().add(0x38).cast::<HANDLE>(), event);
            let now_ms = (crate::types::now_filetime() / 10_000) as i64;
            for delay in [i64::MIN, now_ms + 60_000, i64::MAX] {
                let mut key = 0;
                assert_eq!(RtwqScheduleWorkItem(result, delay, &mut key), S_OK);
                assert_eq!(WaitForSingleObject(event, 5), crate::types::WAIT_TIMEOUT);
                assert_eq!(mfplat::MFCancelWorkItem(key), S_OK);
            }
            for delay in [now_ms - 1, 0, -5] {
                let mut key = 0;
                assert_eq!(RtwqScheduleWorkItem(result, delay, &mut key), S_OK);
                assert_eq!(WaitForSingleObject(event, 3000), WAIT_OBJECT_0);
                assert_eq!(RtwqCancelWorkItem(key), RTWQ_E_NOT_FOUND);
            }
            assert_eq!(RtwqShutdown(), S_OK);
            com_call_release(result);
        }
    }

    #[test]
    fn mixed_dll_wait_and_timer_cancellation_releases_unkeyed_work() {
        unsafe {
            let null = std::ptr::null_mut();
            let initial = startup_ref_count();
            assert_eq!(mfplat::MFStartup(mfplat::MF_VERSION, 0), S_OK);
            let cb = make_test_callback();
            let mut ar = null;
            assert_eq!(RtwqCreateAsyncResult(null, cb.cast(), null, &mut ar), S_OK);
            let mut key_bytes = [0x5au8; 10];
            let key = key_bytes.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(mfplat::MFPutWaitingWorkItem(usize::MAX as HANDLE, 0, ar, key), mfplat::E_HANDLE);
            assert_eq!(mfplat::MFPutWaitingWorkItem(null, 1, ar, key), S_OK);
            assert_eq!((key_bytes[0], key_bytes[9]), (0x5a, 0x5a));
            assert_eq!(mfplat::MFCancelWorkItem(rd(key)), S_OK);
            assert_eq!(RtwqCancelWorkItem(rd(key)), RTWQ_E_NOT_FOUND);
            assert_eq!(WaitForSingleObject((*cb).event, 3000), WAIT_OBJECT_0);
            assert_eq!((*cb).last_status.load(Ordering::Acquire), RTWQ_E_OPERATION_CANCELLED);
            assert_eq!((*cb).invoked.load(Ordering::Acquire), 1);

            let signal = CreateEventW(null, FALSE, FALSE, std::ptr::null());
            assert_eq!(com_call_slot(ar, 5, 0, 0, 0), S_OK);
            assert_eq!(mfplat::MFPutWaitingWorkItem(signal, -1, ar, std::ptr::null_mut()), S_OK);
            assert_eq!(SetEvent(signal), TRUE);
            assert_eq!(WaitForSingleObject((*cb).event, 3000), WAIT_OBJECT_0);
            assert_eq!((*cb).invoked.load(Ordering::Acquire), 2);
            assert_eq!((*cb).last_status.load(Ordering::Acquire), S_OK);
            CloseHandle(signal);
            assert_eq!(mfplat::MFScheduleWorkItemEx(ar, -60_000, key), S_OK);
            assert_eq!(RtwqCancelWorkItem(rd(key)), S_OK);
            assert_eq!(mfplat::MFCancelWorkItem(rd(key)), RTWQ_E_NOT_FOUND);
            com_call_release(ar);
            release_callback(cb);

            // Use a separate callback so no worker from the two completed
            // notifications can race the final reference count check.
            let pending = make_test_callback();
            let mut retained = null;
            assert_eq!(MFCreateAsyncResult(null, pending.cast(), null, &mut retained), S_OK);
            if initial == 0 {
                assert_eq!(mfplat::MFPutWaitingWorkItem(null, 0, retained, std::ptr::null_mut()), S_OK);
                assert_eq!(RtwqScheduleWorkItem(retained, -60_000, key), S_OK);
            }
            com_call_release(retained);
            assert_eq!(RtwqShutdown(), S_OK);
            assert_eq!((*pending).invoked.load(Ordering::Acquire), 0);
            assert_eq!((*pending).refs.load(Ordering::Acquire), 1);
            if initial == 0 {
                assert_eq!(mfplat::MFCancelWorkItem(rd(key)), RTWQ_E_SHUTDOWN);
            }
            release_callback(pending);
        }
    }

    #[test]
    fn claimed_wait_cannot_be_cancelled_or_reposted_after_restart() {
        unsafe extern "win64" fn pause_dispatch(
            this: *mut TestCallback, _: *mut u32, _: *mut u32,
        ) -> HRESULT {
            SetEvent((*this).event);
            let _ = WaitForSingleObject((*this).gate, 5000);
            E_NOTIMPL
        }
        unsafe {
            if startup_ref_count() != 0 {
                return;
            }
            static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
            let vtbl = VTBL.get_or_init(|| {
                let mut methods = *tc_vtable();
                methods[3] = pause_dispatch as *const () as usize;
                register_vtable(methods)
            });
            let null = std::ptr::null_mut();
            assert_eq!(RtwqStartup(), S_OK);
            let cb = make_test_callback();
            (*cb).vtbl = vtbl.as_ptr();
            (*cb).gate = CreateEventW(null, TRUE, FALSE, std::ptr::null());
            let signal = CreateEventW(null, FALSE, TRUE, std::ptr::null());
            let mut result = null;
            assert_eq!(MFCreateAsyncResult(null, cb.cast(), null, &mut result), S_OK);
            let mut key = 0;
            assert_eq!(RtwqPutWaitingWorkItem(signal, 0, result, &mut key), S_OK);
            assert_eq!(WaitForSingleObject((*cb).event, 3000), WAIT_OBJECT_0);
            assert_eq!(RtwqCancelWorkItem(key), RTWQ_E_NOT_FOUND);
            let (done, completed) = std::sync::mpsc::channel();
            let shutdown = std::thread::spawn(move || {
                let _ = done.send(RtwqShutdown());
            });
            let until = std::time::Instant::now() + Duration::from_secs(3);
            while startup_ref_count() != 0 {
                assert!(std::time::Instant::now() < until);
                std::thread::yield_now();
            }
            assert!(completed.try_recv().is_err());
            assert_eq!(RtwqStartup(), S_OK);
            assert_eq!(SetEvent((*cb).gate), TRUE);
            assert_eq!(completed.recv_timeout(Duration::from_secs(3)).unwrap(), S_OK);
            shutdown.join().unwrap();
            assert_eq!(com_call_release(result), 0);
            assert_eq!((*cb).invoked.load(Ordering::Acquire), 0);
            assert_eq!(CloseHandle(signal), TRUE);
            release_callback(cb);
            assert_eq!(RtwqShutdown(), S_OK);
        }
    }

    #[test]
    fn periodic_callback_can_remove_itself_with_its_published_key() {
        unsafe extern "win64" fn remove(ctx: *mut TestCallback) {
            let hr = RtwqRemovePeriodicCallback((*ctx).serial);
            (*ctx).last_status.store(hr, Ordering::Release);
            (*ctx).invoked.fetch_add(1, Ordering::AcqRel);
            SetEvent((*ctx).event);
        }
        unsafe {
            let addr = remove as *const () as usize;
            crate::register_native_va(addr as u64, addr);
            let cb = make_test_callback();
            let key = std::ptr::addr_of_mut!((*cb).serial);
            assert_eq!(RtwqStartup(), S_OK);
            assert_eq!(mfplat::MFAddPeriodicCallback(remove as *const c_void, cb.cast(), key), S_OK);
            assert_eq!(WaitForSingleObject((*cb).event, 3000), WAIT_OBJECT_0);
            assert_eq!((*cb).last_status.load(Ordering::Acquire), S_OK);
            assert_eq!(mfplat::MFRemovePeriodicCallback(rd(key)), RTWQ_E_NOT_FOUND);
            let until = std::time::Instant::now() + Duration::from_secs(3);
            while (*cb).refs.load(Ordering::Acquire) != 1 {
                assert!(std::time::Instant::now() < until, "periodic callback retained the context");
                std::thread::yield_now();
            }
            assert_eq!((*cb).invoked.load(Ordering::Acquire), 1);
            release_callback(cb);
            assert_eq!(RtwqShutdown(), S_OK);
        }
    }

    #[test]
    fn mf_periodic_callback_holds_borrowed_context_until_removed() {
        unsafe extern "win64" fn periodic(ctx: *mut TestCallback) {
            (*ctx).invoked.fetch_add(1, Ordering::AcqRel);
            SetEvent((*ctx).event);
        }
        unsafe {
            let ptr = periodic as *const () as usize;
            crate::register_native_va(ptr as u64, ptr);
            let context = make_test_callback();
            let mut key = [0x5au8; 6];
            let key_ptr = key.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(RtwqStartup(), S_OK);
            assert_eq!(mfplat::MFAddPeriodicCallback(periodic as *const c_void, context.cast(), key_ptr), S_OK);
            assert_eq!((key[0], key[5]), (0x5a, 0x5a));
            assert_eq!((*context).refs.load(Ordering::Acquire), 2);
            assert_eq!(WaitForSingleObject((*context).event, 3000), WAIT_OBJECT_0);
            assert_eq!(mfplat::MFRemovePeriodicCallback(rd(key_ptr)), S_OK);
            assert_eq!((*context).refs.load(Ordering::Acquire), 1);
            assert!((*context).invoked.load(Ordering::Acquire) > 0);
            assert_eq!(RtwqRemovePeriodicCallback(rd(key_ptr)), RTWQ_E_NOT_FOUND);
            release_callback(context);
            assert_eq!(mfplat::MFShutdown(), S_OK);
        }
    }

    #[test]
    fn mf_mmcss_end_validates_operation_and_reports_registration() {
        unsafe {
            let null = std::ptr::null_mut();
            assert_eq!(RtwqStartup(), S_OK);
            let mut q = 0;
            assert_eq!(mfplat::MFAllocateWorkQueue(&mut q), S_OK);
            let cb = make_test_callback();
            let class = crate::strings::to_wide_z("Playback");
            let mut unrelated = null;
            assert_eq!(MFCreateAsyncResult(null, null, null, &mut unrelated), S_OK);
            let mut task_id = 0;
            assert_eq!(mfplat::MFEndRegisterWorkQueueWithMMCSS(unrelated, &mut task_id), E_INVALIDARG);
            assert!(async_work::async_extension(cb.cast()).is_none());
            com_call_release(unrelated);
            assert_eq!(mfplat::MFBeginRegisterWorkQueueWithMMCSS(q, class.as_ptr(), 71, cb.cast(), null), S_OK);
            assert_eq!(WaitForSingleObject((*cb).event, 3000), WAIT_OBJECT_0);
            let result = (*cb).last_result.load(Ordering::Acquire) as *mut c_void;
            assert_eq!(mfplat::MFEndUnregisterWorkQueueWithMMCSS(result), E_INVALIDARG);
            assert_eq!(RtwqEndRegisterWorkQueueWithMMCSS(result, &mut task_id), S_OK);
            assert_eq!(task_id, 71);
            assert_eq!(mfplat::MFEndRegisterWorkQueueWithMMCSS(result, &mut task_id), mfplat::MF_E_INVALIDREQUEST);
            let mut priority = i32::MIN;
            assert_eq!(mfplat::MFGetWorkQueueMMCSSPriority(q, &mut priority), S_OK);
            assert_eq!(priority, 0);
            let mut storage = [0xfdu8; 20];
            let buf = storage.as_mut_ptr().add(1).cast::<u16>();
            let mut cap = 8;
            assert_eq!(mfplat::MFGetWorkQueueMMCSSClass(q, buf, &mut cap), RTWQ_E_BUFFERTOOSMALL);
            assert_eq!(cap, 9);
            assert_eq!(storage, [0xfd; 20]);
            assert_eq!(RtwqGetWorkQueueMMCSSClass(q, buf, &mut cap), S_OK);
            assert_eq!(from_wide(buf), "Playback");
            assert_eq!((storage[0], storage[19]), (0xfd, 0xfd));
            assert_eq!(mfplat::MFBeginUnregisterWorkQueueWithMMCSS(q, cb.cast(), null), S_OK);
            assert_eq!(WaitForSingleObject((*cb).event, 3000), WAIT_OBJECT_0);
            let result = (*cb).last_result.load(Ordering::Acquire) as *mut c_void;
            assert_eq!(RtwqEndRegisterWorkQueueWithMMCSS(result, &mut task_id), E_INVALIDARG);
            assert_eq!(mfplat::MFEndUnregisterWorkQueueWithMMCSS(result), S_OK);
            assert_eq!(mfplat::MFGetWorkQueueMMCSSTaskId(q, &mut task_id), S_OK);
            assert_eq!(task_id, 0);

            // Metadata checks do not request a host QoS change.
            assert_eq!(mfplat::MFRegisterPlatformWithMMCSS(class.as_ptr(), &mut task_id, -1), S_OK);
            let mut system_task = 0;
            assert_eq!(RtwqGetWorkQueueMMCSSTaskId(RTWQ_CALLBACK_QUEUE_IO, &mut system_task), S_OK);
            assert_eq!(system_task, task_id);
            assert_ne!(system_task, 0);
            assert_eq!(state().lock().unwrap().queue_mmcss(RTWQ_CALLBACK_QUEUE_IO).unwrap().worker_priority, 1);
            assert_eq!(mfplat::MFGetWorkQueueMMCSSTaskId(q, &mut task_id), S_OK);
            assert_eq!(task_id, 0);
            assert_eq!(mfplat::MFUnregisterPlatformFromMMCSS(), S_OK);
            assert_eq!(RtwqGetWorkQueueMMCSSTaskId(RTWQ_CALLBACK_QUEUE_IO, &mut system_task), S_OK);
            assert_eq!(system_task, 0);
            assert_eq!(mfplat::MFUnlockWorkQueue(q), S_OK);
            release_callback(cb);
            assert_eq!(RtwqShutdown(), S_OK);
        }
    }

    unsafe fn blocking_callback() -> *mut TestCallback {
        unsafe extern "win64" fn block(this: *mut TestCallback, _: *mut c_void) -> HRESULT {
            (*this).invoked.fetch_add(1, Ordering::AcqRel);
            SetEvent((*this).event);
            let status = WaitForSingleObject((*this).gate, 5000);
            (*this).last_status.store(status as i32, Ordering::Release);
            S_OK
        }
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        let vtbl = VTBL.get_or_init(|| {
            let mut methods = *tc_vtable();
            methods[4] = block as *const () as usize;
            register_vtable(methods)
        });
        let cb = make_test_callback();
        (*cb).vtbl = vtbl.as_ptr();
        (*cb).gate = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
        cb
    }

    #[test]
    fn shutdown_waits_for_started_system_work_and_retires_timers() {
        unsafe {
            if startup_ref_count() != 0 {
                // This test must never consume another client's startup.
                return;
            }
            assert_eq!(RtwqStartup(), S_OK);
            let null = std::ptr::null_mut();
            let cb = blocking_callback();
            (*cb).last_status.store(E_FAIL, Ordering::Release);
            let mut result = null;
            let mut key = 0;
            assert_eq!(MFCreateAsyncResult(null, cb.cast(), null, &mut result), S_OK);
            assert_eq!(RtwqScheduleWorkItem(result, -60_000, &mut key), S_OK);
            let old_timer = active_timer(false).unwrap();
            assert_eq!(RtwqPutWorkItem(RTWQ_CALLBACK_QUEUE_STANDARD, 0, result), S_OK);
            assert_eq!(WaitForSingleObject((*cb).event, 3000), WAIT_OBJECT_0);
            let (done, completed) = std::sync::mpsc::channel();
            let shutdown = std::thread::spawn(move || {
                let _ = done.send(mfplat::MFShutdown());
            });
            let until = std::time::Instant::now() + Duration::from_secs(3);
            while startup_ref_count() != 0 {
                assert!(std::time::Instant::now() < until);
                std::thread::yield_now();
            }
            assert!(completed.try_recv().is_err());
            assert_eq!(SetEvent((*cb).gate), TRUE);
            assert_eq!(completed.recv_timeout(Duration::from_secs(3)).unwrap(), S_OK);
            shutdown.join().unwrap();
            assert_eq!((*cb).last_status.load(Ordering::Acquire) as u32, WAIT_OBJECT_0);
            assert_eq!((*cb).invoked.load(Ordering::Acquire), 1);
            assert_eq!(RtwqStartup(), S_OK);
            assert!(active_timer(false).is_none());
            assert_eq!(RtwqCancelWorkItem(key), RTWQ_E_NOT_FOUND);
            assert_eq!(RtwqScheduleWorkItem(result, -60_000, &mut key), S_OK);
            assert!(!Arc::ptr_eq(&old_timer, &active_timer(false).unwrap()));
            assert_eq!(RtwqCancelWorkItem(key), S_OK);
            assert_eq!(com_call_release(result), 0);
            release_callback(cb);
            assert_eq!(RtwqShutdown(), S_OK);
        }
    }

    #[test]
    fn reentrant_restart_during_addref_cannot_register_into_next_session() {
        unsafe extern "win64" fn restarting_addref(this: *mut TestCallback) -> u32 {
            let refs = tc_add_ref(this);
            if (*this).reenter_result.swap(0, Ordering::AcqRel) != 0 {
                RtwqShutdown();
                RtwqStartup();
            }
            refs
        }
        unsafe {
            if startup_ref_count() != 0 {
                return;
            }
            static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
            let vtbl = VTBL.get_or_init(|| {
                let mut methods = *tc_vtable();
                methods[1] = restarting_addref as *const () as usize;
                register_vtable(methods)
            });
            let null = std::ptr::null_mut();
            assert_eq!(RtwqStartup(), S_OK);
            let cb = make_test_callback();
            (*cb).vtbl = vtbl.as_ptr();
            let mut result = null;
            assert_eq!(MFCreateAsyncResult(null, cb.cast(), null, &mut result), S_OK);
            (*cb).reenter_result.store(1, Ordering::Release);
            let mut key = 0;
            assert_eq!(RtwqScheduleWorkItem(result, -5000, &mut key), RTWQ_E_SHUTDOWN);
            assert!(active_timer(false).is_none());
            (*cb).reenter_result.store(1, Ordering::Release);
            assert_eq!(RtwqPutWaitingWorkItem(null, 0, result, &mut key), RTWQ_E_SHUTDOWN);
            assert_eq!(key, 0);
            // A private queue deliberately survives a restart until it is
            // unlocked. A submission interrupted by that restart must not.
            let mut queue = 0;
            assert_eq!(RtwqAllocateWorkQueue(RTWQ_STANDARD_WORKQUEUE, &mut queue), S_OK);
            (*cb).reenter_result.store(1, Ordering::Release);
            assert_eq!(RtwqPutWorkItem(queue, 0, result), RTWQ_E_SHUTDOWN);
            (*cb).reenter_result.store(1, Ordering::Release);
            assert_eq!(mfplat::MFPutWorkItem(queue, cb.cast(), null), RTWQ_E_SHUTDOWN);
            (*cb).reenter_result.store(1, Ordering::Release);
            assert_eq!(MFInvokeCallback(result), RTWQ_E_SHUTDOWN);
            assert_eq!(RtwqUnlockWorkQueue(queue), S_OK);
            assert_eq!((*cb).invoked.load(Ordering::Acquire), 0);
            assert_eq!(com_call_release(result), 0);
            assert_eq!((*cb).refs.load(Ordering::Acquire), 1);
            release_callback(cb);
            assert_eq!(RtwqShutdown(), S_OK);
        }
    }

    #[test]
    fn deadline_requests_reorder_waiting_lanes_and_cancel_before_dispatch() {
        unsafe {
            let null = std::ptr::null_mut();
            assert_eq!(RtwqStartup(), S_OK);
            let (mut target, mut first, mut second) = (0, 0, 0);
            assert_eq!(mfplat::MFAllocateWorkQueue(&mut target), S_OK);
            assert_eq!(RtwqAllocateSerialWorkQueue(target, &mut first), S_OK);
            assert_eq!(RtwqAllocateSerialWorkQueue(target, &mut second), S_OK);
            let head = blocking_callback();
            let a = blocking_callback();
            let b = blocking_callback();
            assert_eq!(mfplat::MFPutWorkItem(target, head.cast(), null), S_OK);
            assert_eq!(WaitForSingleObject((*head).event, 3000), WAIT_OBJECT_0);
            assert_eq!(mfplat::MFPutWorkItem(first, a.cast(), null), S_OK);
            assert_eq!(mfplat::MFPutWorkItem(second, b.cast(), null), S_OK);

            // Deadlines can be replaced while the underlying pool is busy.
            let mut first_request = null;
            let mut buffer = [0x3du8; 10];
            let replacement = buffer.as_mut_ptr().add(1).cast::<HANDLE>();
            let mut second_request = null;
            assert_eq!(RtwqSetDeadline(first, -1, replacement), E_INVALIDARG);
            assert!(rd(replacement).is_null());
            assert_eq!(RtwqSetDeadline(first, 600_000_000, &mut first_request), S_OK);
            assert_eq!(RtwqSetDeadline2(first, 500_000_000, 10_000_000, replacement), S_OK);
            assert_eq!((buffer[0], buffer[9]), (0x3d, 0x3d));
            assert_eq!(RtwqSetDeadline(second, 100_000_000, &mut second_request), S_OK);
            let t = std::time::Instant::now();
            let jobs = [(first, t), (second, t)];
            assert_eq!(deadline_index(jobs.into_iter()), 0);
            assert_eq!(RtwqCancelDeadline(rd(replacement)), S_OK);
            assert_eq!(RtwqCancelDeadline(rd(replacement)), RTWQ_E_NOT_FOUND);
            assert_eq!(deadline_index(jobs.into_iter()), 1);
            assert_eq!(SetEvent((*head).gate), TRUE);
            assert_eq!(WaitForSingleObject((*b).event, 3000), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject((*a).event, 0), crate::types::WAIT_TIMEOUT);
            assert_eq!(SetEvent((*b).gate), TRUE);
            assert_eq!(WaitForSingleObject((*a).event, 3000), WAIT_OBJECT_0);
            assert_eq!(SetEvent((*a).gate), TRUE);
            assert_eq!(RtwqCancelDeadline(first_request), S_OK);
            for queue in [second, first, target] {
                assert_eq!(RtwqUnlockWorkQueue(queue), S_OK);
            }
            assert_eq!(RtwqCancelDeadline(second_request), RTWQ_E_NOT_FOUND);
            for cb in [head, a, b] {
                release_callback(cb);
            }
            assert_eq!(RtwqShutdown(), S_OK);
        }
    }

    #[test]
    fn multithreaded_long_running_hint_compensates_for_a_busy_pool() {
        unsafe {
            assert_eq!(RtwqStartup(), S_OK);
            let mut queue = 0;
            assert_eq!(RtwqAllocateWorkQueue(RTWQ_MULTITHREADED_WORKQUEUE, &mut queue), S_OK);
            let cb = blocking_callback();
            assert_eq!(RtwqSetLongRunning(queue, TRUE), S_OK);
            for _ in 0..=async_work::MULTITHREADED_MAX_WORKERS {
                assert_eq!(mfplat::MFPutWorkItem(queue, cb.cast(), std::ptr::null_mut()), S_OK);
                assert_eq!(WaitForSingleObject((*cb).event, 3000), WAIT_OBJECT_0);
            }
            assert_eq!((*cb).invoked.load(Ordering::Acquire) as usize,
                async_work::MULTITHREADED_MAX_WORKERS + 1);
            assert_eq!(RtwqSetLongRunning(queue, FALSE), S_OK);
            assert!(!long_running(queue));
            assert_eq!(SetEvent((*cb).gate), TRUE);
            assert_eq!(RtwqUnlockWorkQueue(queue), S_OK);
            release_callback(cb);
            assert_eq!(RtwqShutdown(), S_OK);
        }
    }

    #[test]
    fn private_multithreaded_queue_drains_two_blocking_calls_concurrently() {
        unsafe extern "win64" fn concurrent(this: *mut TestCallback, _: *mut c_void) -> HRESULT {
            if (*this).invoked.fetch_add(1, Ordering::AcqRel) == 0 {
                let status = WaitForSingleObject((*this).gate, 3000);
                (*this).last_status.store(status as i32, Ordering::Release);
                SetEvent((*this).event);
            } else {
                SetEvent((*this).gate);
            }
            S_OK
        }
        unsafe {
            static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
            let vtbl = VTBL.get_or_init(|| {
                let mut methods = *tc_vtable();
                methods[4] = concurrent as *const () as usize;
                register_vtable(methods)
            });
            let null = std::ptr::null_mut();
            assert_eq!(mfplat::MFStartup(mfplat::MF_VERSION, 0), S_OK);
            let cb = make_test_callback();
            (*cb).vtbl = vtbl.as_ptr();
            (*cb).gate = CreateEventW(null, FALSE, FALSE, std::ptr::null());
            let mut q = 0;
            assert_eq!(mfplat::MFAllocateWorkQueueEx(RTWQ_MULTITHREADED_WORKQUEUE, &mut q), S_OK);
            assert_eq!(mfplat::MFPutWorkItem(q, cb.cast(), null), S_OK);
            assert_eq!(mfplat::MFPutWorkItem(q, cb.cast(), null), S_OK);
            assert_eq!(WaitForSingleObject((*cb).event, 5000), WAIT_OBJECT_0);
            assert_eq!((*cb).last_status.load(Ordering::Acquire) as u32, WAIT_OBJECT_0);
            assert_eq!((*cb).invoked.load(Ordering::Acquire), 2);
            assert_eq!(RtwqUnlockWorkQueue(q), S_OK);
            release_callback(cb);
            assert_eq!(RtwqShutdown(), S_OK);
        }
    }

    #[test]
    fn window_queue_dispatches_thread_messages_without_an_hwnd() {
        unsafe extern "win64" fn remember_worker(this: *mut TestCallback, _: *mut c_void) -> HRESULT {
            (*this).last_status.store(crate::teb::thread_id() as i32, Ordering::Release);
            SetEvent((*this).event);
            S_OK
        }
        unsafe extern "win64" fn timer(_: HANDLE, _: u32, id: usize, _: u32) {
            let cb = &*(id as *const TestCallback);
            if crate::teb::thread_id() == cb.last_status.load(Ordering::Acquire) as u32 {
                cb.invoked.fetch_add(1, Ordering::AcqRel);
            }
            SetEvent(cb.event);
        }
        unsafe {
            static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
            let vtbl = VTBL.get_or_init(|| {
                let mut methods = *tc_vtable();
                methods[4] = remember_worker as *const () as usize;
                register_vtable(methods)
            });
            let timer_proc = timer as *const () as usize;
            crate::register_native_va(timer_proc as u64, timer_proc);
            assert_eq!(RtwqStartup(), S_OK);
            let cb = make_test_callback();
            (*cb).vtbl = vtbl.as_ptr();
            let mut q = 0;
            assert_eq!(mfplat::MFAllocateWorkQueueEx(RTWQ_WINDOW_WORKQUEUE, &mut q), S_OK);
            assert_eq!(mfplat::MFPutWorkItem(q, cb.cast(), std::ptr::null_mut()), S_OK);
            assert_eq!(WaitForSingleObject((*cb).event, 3000), WAIT_OBJECT_0);
            let worker = (*cb).last_status.load(Ordering::Acquire) as u32;
            assert_ne!(worker, crate::teb::thread_id());
            // A posted WM_TIMER carries a TIMERPROC and needs no real
            // window, AppKit connection, input device or system timer.
            assert_eq!(
                crate::user32::message::PostThreadMessageW(
                    worker, crate::user32::wm::TIMER, cb as usize, timer_proc as isize,
                ),
                TRUE
            );
            assert_eq!(WaitForSingleObject((*cb).event, 3000), WAIT_OBJECT_0);
            assert_eq!((*cb).invoked.load(Ordering::Acquire), 1);
            assert_eq!(mfplat::MFUnlockWorkQueue(q), S_OK);
            release_callback(cb);
            assert_eq!(mfplat::MFShutdown(), S_OK);
        }
    }

    #[test]
    fn async_result_addref_may_reenter_get_object_and_get_status() {
        unsafe extern "win64" fn reentrant_addref(this: *mut TestCallback) -> u32 {
            let refs = tc_add_ref(this);
            let result = (*this).reenter_result.swap(0, Ordering::AcqRel) as *mut c_void;
            if !result.is_null() {
                let mut nested: *mut c_void = std::ptr::null_mut();
                let hr = com_call_slot(result, 6, (&mut nested as *mut *mut c_void) as u64, 0, 0);
                if hr == S_OK && nested == this.cast() && com_call_slot(result, 4, 0, 0, 0) == S_OK {
                    (*this).invoked.fetch_add(1, Ordering::AcqRel);
                }
                if !nested.is_null() {
                    com_call_release(nested);
                }
                (*this).reenter_result.store(result as usize, Ordering::Release);
            }
            refs
        }
        unsafe {
            static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
            let vtbl = VTBL.get_or_init(|| {
                let mut methods = *tc_vtable();
                methods[1] = reentrant_addref as *const () as usize;
                register_vtable(methods)
            });
            let cb = make_test_callback();
            (*cb).vtbl = vtbl.as_ptr();
            let mut result = std::ptr::null_mut();
            assert_eq!(MFCreateAsyncResult(cb.cast(), cb.cast(), cb.cast(), &mut result), S_OK);
            (*cb).reenter_result.store(result as usize, Ordering::Release);
            for slot in [3, 6] {
                let mut out: *mut c_void = std::ptr::null_mut();
                assert_eq!(com_call_slot(result, slot, (&mut out as *mut *mut c_void) as u64, 0, 0), S_OK);
                assert_eq!(out, cb.cast());
                com_call_release(out);
            }
            assert_eq!((*cb).invoked.load(Ordering::Acquire), 2);
            (*cb).reenter_result.store(0, Ordering::Release);
            com_call_release(result);
            assert_eq!((*cb).refs.load(Ordering::Acquire), 1);
            release_callback(cb);
        }
    }

    #[test]
    fn joined_io_honors_overlapped_ownership_suppression_and_queue_lifetime() {
        unsafe {
            let null = std::ptr::null_mut();
            let initial = startup_ref_count();
            assert_eq!(mfplat::MFStartup(mfplat::MF_VERSION, 0), S_OK);
            let mut q = 0;
            assert_eq!(mfplat::MFAllocateWorkQueue(&mut q), S_OK);

            // No socket or external traffic. This is the same retained
            // completion binding used by external overlapped handles.
            let h = 0x7274_7771_00b0usize as HANDLE;
            let mut cookie = usize::MAX as HANDLE;
            assert_eq!(RtwqJoinWorkQueue(q, h, &mut cookie), mfplat::E_HANDLE);
            assert!(cookie.is_null());
            file::register_external_io_handle(h);
            let mut storage = [0x5au8; 10];
            let out = storage.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(RtwqJoinWorkQueue(q, h, out), S_OK);
            cookie = rd(out);
            assert!(!cookie.is_null());
            assert_eq!((storage[0], storage[9]), (0x5a, 0x5a));
            assert!(file::handle_has_completion_sink(h));
            assert_eq!(RtwqJoinWorkQueue(q, h, out), E_INVALIDARG);
            assert!(rd(out).is_null());
            assert_eq!(RtwqUnjoinWorkQueue(RTWQ_CALLBACK_QUEUE_STANDARD, cookie), RTWQ_E_NOT_FOUND);
            assert!(file::handle_has_completion_sink(h));
            assert_eq!(mfplat::MFUnlockWorkQueue(q), S_OK);
            assert_eq!(RtwqLockWorkQueue(q), S_OK);
            assert_eq!(RtwqUnlockWorkQueue(q), S_OK);

            // A stand-alone OVERLAPPED is not an IMFAsyncResult, even if
            // its surrounding storage happens to be mapped.
            let mut plain = [0u64; 4];
            assert!(!file::complete_overlapped_io(h, plain.as_mut_ptr().cast(), 0, 7, false));

            let cb = make_test_callback();
            let mut ar = null;
            assert_eq!(MFCreateAsyncResult(null, cb.cast(), null, &mut ar), S_OK);
            let ov = ar.cast::<u8>().add(8).cast();
            let event_field = ar.cast::<u8>().add(0x20).cast::<HANDLE>();
            wr(event_field, 1usize as HANDLE);
            assert!(!file::complete_overlapped_io(h, ov, 0, 11, false));
            assert_eq!(rd(ar.cast::<u8>().add(0x34).cast::<u32>()), 0);
            wr(event_field, null);
            assert_eq!(file::SetFileCompletionNotificationModes(h, 1), TRUE);
            assert!(!file::complete_overlapped_io(h, ov, 0, 13, true));
            assert_eq!(rd(ar.cast::<u8>().add(0x34).cast::<u32>()), 0);
            assert!(file::complete_overlapped_io(h, ov, 0, 37, false));
            assert_eq!(WaitForSingleObject((*cb).event, 3000), WAIT_OBJECT_0);
            assert_eq!((*cb).last_status.load(Ordering::Acquire), S_OK);
            assert_eq!((*cb).invoked.load(Ordering::Acquire), 1);
            assert_eq!(rd(ar.cast::<u8>().add(0x34).cast::<u32>()), 37);
            assert_eq!(rd(ar.cast::<u8>().add(0x10).cast::<usize>()), 37);

            assert!(file::complete_overlapped_io(h, ov, 0xc000_0120, 0, false));
            com_call_release(ar);
            assert_eq!(WaitForSingleObject((*cb).event, 3000), WAIT_OBJECT_0);
            assert_eq!((*cb).last_status.load(Ordering::Acquire), win32_hresult(995));
            assert_eq!((*cb).invoked.load(Ordering::Acquire), 2);
            assert_eq!(RtwqUnjoinWorkQueue(q, cookie), S_OK);
            assert_eq!(RtwqUnjoinWorkQueue(q, cookie), RTWQ_E_NOT_FOUND);
            assert!(!file::handle_has_completion_sink(h));
            release_callback(cb);

            if initial == 0 {
                assert_eq!(RtwqJoinWorkQueue(RTWQ_CALLBACK_QUEUE_IO, h, &mut cookie), S_OK);
            }
            assert_eq!(RtwqShutdown(), S_OK);
            assert!(!file::handle_has_completion_sink(h));
            file::unregister_external_io_handle(h);
        }
    }

    #[test]
    fn captured_io_cannot_cross_shutdown_into_a_new_session() {
        unsafe {
            if startup_ref_count() != 0 {
                return;
            }
            let null = std::ptr::null_mut();
            assert_eq!(RtwqStartup(), S_OK);
            let mut reader = null;
            let mut writer = null;
            assert_eq!(file::CreatePipe(&mut reader, &mut writer, null, 4096), TRUE);
            let mut queue = 0;
            assert_eq!(mfplat::MFAllocateWorkQueue(&mut queue), S_OK);
            let mut cookie = null;
            assert_eq!(RtwqJoinWorkQueue(queue, reader, &mut cookie), S_OK);
            let cb = make_test_callback();
            let mut result = null;
            assert_eq!(MFCreateAsyncResult(null, cb.cast(), null, &mut result), S_OK);
            // Split pre-publication capture from post-publication dispatch.
            // This models a shutdown after the kernel pin but before posting.
            let tap = Arc::clone(&state().lock().unwrap().joins[&(cookie as usize)].tap);
            let post = tap(result as usize + 8, 0, 4).unwrap();
            drop(tap);
            assert_eq!(RtwqUnlockWorkQueue(queue), S_OK);
            assert_eq!(RtwqShutdown(), S_OK);
            assert!(!file::handle_has_completion_sink(reader));
            assert_eq!(RtwqStartup(), S_OK);
            post();
            assert_eq!(RtwqLockWorkQueue(queue), RTWQ_E_INVALID_WORKQUEUE);
            assert_eq!(com_call_release(result), 0);
            assert_eq!((*cb).invoked.load(Ordering::Acquire), 0);
            release_callback(cb);
            assert_eq!(CloseHandle(reader), TRUE);
            assert_eq!(CloseHandle(writer), TRUE);
            assert_eq!(RtwqShutdown(), S_OK);
        }
    }

    #[test]
    fn mf_joined_pipe_delivers_the_actual_readfile_completion() {
        unsafe {
            let null = std::ptr::null_mut();
            assert_eq!(RtwqStartup(), S_OK);
            let mut queue = 0;
            assert_eq!(mfplat::MFAllocateWorkQueue(&mut queue), S_OK);
            let mut reader = null;
            let mut writer = null;
            assert_eq!(file::CreatePipe(&mut reader, &mut writer, null, 4096), TRUE);
            let mut cookie = null;
            assert_eq!(mfplat::MFJoinWorkQueue(queue, reader, &mut cookie), S_OK);
            let cb = make_test_callback();
            let mut ar = null;
            assert_eq!(RtwqCreateAsyncResult(null, cb.cast(), null, &mut ar), S_OK);
            let ov = ar.cast::<u8>().add(8).cast();
            let src = b"rtwq";
            let mut data = [0u8; 4];
            let mut written = 0;
            assert_eq!(file::WriteFile(writer, src.as_ptr().cast(), 4, &mut written, std::ptr::null_mut()), TRUE);
            assert_eq!(written, 4);
            let mut read = 0;
            assert_eq!(file::ReadFile(reader, data.as_mut_ptr().cast(), 4, &mut read, ov), TRUE);
            assert_eq!(read, 4);
            assert_eq!(&data, src);
            assert_eq!(WaitForSingleObject((*cb).event, 3000), WAIT_OBJECT_0);
            assert_eq!((*cb).last_result.load(Ordering::Acquire), ar as usize);
            assert_eq!((*cb).last_status.load(Ordering::Acquire), S_OK);
            assert_eq!(rd(ar.cast::<u8>().add(0x34).cast::<u32>()), 4);
            assert_eq!(mfplat::MFUnjoinWorkQueue(queue, cookie), S_OK);
            assert_eq!(CloseHandle(reader), TRUE);
            assert_eq!(CloseHandle(writer), TRUE);
            com_call_release(ar);
            release_callback(cb);
            assert_eq!(mfplat::MFUnlockWorkQueue(queue), S_OK);
            assert_eq!(mfplat::MFShutdown(), S_OK);
        }
    }

    #[test]
    fn serial_reply_waits_for_ack_and_preserves_fifo_across_priorities() {
        unsafe extern "win64" fn reply_mode(
            this: *mut TestCallback,
            flags: *mut u32,
            queue: *mut u32,
        ) -> HRESULT {
            wr(flags, 8);
            wr(queue, (*this).serial);
            S_OK
        }
        unsafe extern "win64" fn acknowledge_immediately(
            this: *mut TestCallback, result: *mut c_void,
        ) -> HRESULT {
            let status = mfplat::MFInvokeCallback(result);
            (*this).last_status.store(status, Ordering::Release);
            SetEvent((*this).event);
            status
        }
        unsafe {
            static DELAYED: OnceLock<[usize; 5]> = OnceLock::new();
            static INLINE: OnceLock<[usize; 5]> = OnceLock::new();
            let delayed = DELAYED.get_or_init(|| {
                let mut methods = *tc_vtable();
                methods[3] = reply_mode as *const () as usize;
                register_vtable(methods)
            });
            let inline = INLINE.get_or_init(|| {
                let mut methods = *delayed;
                methods[4] = acknowledge_immediately as *const () as usize;
                register_vtable(methods)
            });
            let null = std::ptr::null_mut();
            assert_eq!(RtwqStartup(), S_OK);
            let mut serial = 0;
            assert_eq!(mfplat::MFAllocateSerialWorkQueue(RTWQ_CALLBACK_QUEUE_IO, &mut serial), S_OK);
            let mut nested = 0;
            assert_eq!(mfplat::MFAllocateSerialWorkQueue(serial, &mut nested), S_OK);
            let first = make_test_callback();
            let second = make_test_callback();
            let third = make_test_callback();
            for cb in [first, second, third] {
                (*cb).serial = nested;
                (*cb).vtbl = delayed.as_ptr();
            }
            (*third).vtbl = inline.as_ptr();
            let mut original = null;
            assert_eq!(MFCreateAsyncResult(null, first.cast(), null, &mut original), S_OK);
            assert_eq!(mfplat::MFInvokeCallback(original), S_OK);
            assert_eq!(WaitForSingleObject((*first).event, 3000), WAIT_OBJECT_0);
            let token = (*first).last_result.load(Ordering::Acquire) as *mut c_void;
            assert!(!token.is_null());
            assert_ne!(token, original);
            com_call_release(original);
            assert_eq!(mfplat::MFPutWorkItem2(nested, -1, second.cast(), null), S_OK);
            assert_eq!(mfplat::MFPutWorkItem2(nested, 1, third.cast(), null), S_OK);
            assert_eq!(WaitForSingleObject((*second).event, 20), crate::types::WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject((*third).event, 0), crate::types::WAIT_TIMEOUT);
            assert_eq!(RtwqInvokeCallback(token), S_OK);
            assert_eq!(mfplat::MFInvokeCallback(token), mfplat::MF_E_INVALIDREQUEST);
            assert_eq!(WaitForSingleObject((*second).event, 3000), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject((*third).event, 0), crate::types::WAIT_TIMEOUT);
            let next = (*second).last_result.load(Ordering::Acquire) as *mut c_void;
            assert_eq!(mfplat::MFInvokeCallback(next), S_OK);
            assert_eq!(WaitForSingleObject((*third).event, 3000), WAIT_OBJECT_0);
            assert_eq!((*third).last_status.load(Ordering::Acquire), S_OK);

            // Final unlock while a receipt is outstanding must release
            // both its head and the unstarted tail without invoking either.
            let fourth = make_test_callback();
            let fifth = make_test_callback();
            (*fourth).serial = nested;
            (*fourth).vtbl = delayed.as_ptr();
            assert_eq!(mfplat::MFPutWorkItem2(nested, 0, fourth.cast(), null), S_OK);
            assert_eq!(mfplat::MFPutWorkItem2(nested, 0, fifth.cast(), null), S_OK);
            assert_eq!(WaitForSingleObject((*fourth).event, 3000), WAIT_OBJECT_0);
            let stale = (*fourth).last_result.load(Ordering::Acquire) as *mut c_void;
            assert_eq!(mfplat::MFUnlockWorkQueue(nested), S_OK);
            assert_eq!(mfplat::MFUnlockWorkQueue(serial), S_OK);
            assert_eq!(mfplat::MFInvokeCallback(stale), RTWQ_E_INVALID_WORKQUEUE);
            let until = std::time::Instant::now() + Duration::from_secs(3);
            while (*fifth).refs.load(Ordering::Acquire) != 1 {
                assert!(std::time::Instant::now() < until, "pending item was leaked");
                std::thread::yield_now();
            }
            assert_eq!((*fifth).invoked.load(Ordering::Acquire), 0);
            for cb in [first, second, third, fourth, fifth] {
                release_callback(cb);
            }
            assert_eq!(RtwqShutdown(), S_OK);
        }
    }

    #[test]
    fn platform_work_queues_serial_and_shared() {
        unsafe {
            assert_eq!(RtwqStartup(), S_OK);

            // Standard & undefined queue IDs dispatch real callbacks.
            let cb = make_test_callback();
            let mut ar: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                RtwqCreateAsyncResult(std::ptr::null_mut(), cb as *mut c_void, std::ptr::null_mut(), &mut ar),
                S_OK
            );
            assert_eq!(RtwqPutWorkItem(RTWQ_CALLBACK_QUEUE_UNDEFINED, 0, ar), S_OK);
            assert_eq!(WaitForSingleObject((&*cb).event, 2000), WAIT_OBJECT_0);
            assert_eq!((&*cb).invoked.load(Ordering::Acquire), 1);

            // Invalid private queue ID returns RTWQ_E_INVALID_WORKQUEUE.
            assert_eq!(RtwqPutWorkItem(0x00FF_0000, 0, ar), RTWQ_E_INVALID_WORKQUEUE);

            // Allocate custom queue + serial queue on top of it.
            let mut q = 0u32;
            assert_eq!(RtwqAllocateWorkQueue(RTWQ_MULTITHREADED_WORKQUEUE, &mut q), S_OK);
            assert_ne!(q, 0);
            let mut sq = 0u32;
            assert_eq!(RtwqAllocateSerialWorkQueue(q, &mut sq), S_OK);
            assert_ne!(sq, 0);

            assert_eq!(RtwqPutWorkItem(sq, 0, ar), S_OK);
            assert_eq!(WaitForSingleObject((&*cb).event, 2000), WAIT_OBJECT_0);
            assert_eq!((&*cb).invoked.load(Ordering::Acquire), 2);

            assert_eq!(RtwqLockWorkQueue(sq), S_OK);
            assert_eq!(RtwqUnlockWorkQueue(sq), S_OK);
            assert_eq!(RtwqUnlockWorkQueue(sq), S_OK);
            assert_eq!(RtwqUnlockWorkQueue(q), S_OK);

            // Shared work queue reuses same queue ID for identical (class, priority).
            let cls = to_wide("Pro Audio");
            let mut cls_z = cls;
            cls_z.push(0);
            let mut tid1 = 0u32;
            let mut sh1 = 0u32;
            assert_eq!(RtwqLockSharedWorkQueue(cls_z.as_ptr(), 1, &mut tid1, &mut sh1), S_OK);
            assert_ne!(tid1, 0);
            assert_ne!(sh1, 0);

            let mut tid2 = 0u32;
            let mut sh2 = 0u32;
            assert_eq!(RtwqLockSharedWorkQueue(cls_z.as_ptr(), 1, &mut tid2, &mut sh2), S_OK);
            assert_eq!(sh1, sh2);
            assert_eq!(tid1, tid2);

            assert_eq!(RtwqUnlockWorkQueue(sh1), S_OK);
            assert_eq!(RtwqUnlockWorkQueue(sh2), S_OK);

            com_call_release(ar);
            release_callback(cb);
            assert_eq!(RtwqShutdown(), S_OK);
        }
    }

    #[test]
    fn waiting_scheduled_and_periodic_work_items() {
        unsafe {
            assert_eq!(RtwqStartup(), S_OK);

            // 1. Waiting work item fires when event is signaled.
            let cb = make_test_callback();
            let ev = CreateEventW(std::ptr::null_mut(), FALSE, FALSE, std::ptr::null());
            let mut ar: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                RtwqCreateAsyncResult(std::ptr::null_mut(), cb as *mut c_void, std::ptr::null_mut(), &mut ar),
                S_OK
            );
            let mut key = 0u64;
            assert_eq!(RtwqPutWaitingWorkItem(ev, 0, ar, &mut key), S_OK);
            assert_ne!(key, 0);
            SetEvent(ev);
            assert_eq!(WaitForSingleObject((&*cb).event, 2000), WAIT_OBJECT_0);
            assert_eq!((&*cb).invoked.load(Ordering::Acquire), 1);
            assert_eq!((&*cb).last_status.load(Ordering::Acquire), S_OK);
            CloseHandle(ev);

            // 2. Canceling a waiting work item invokes callback with RTWQ_E_OPERATION_CANCELLED.
            let mut key2 = 0u64;
            assert_eq!(RtwqPutWaitingWorkItem(std::ptr::null_mut(), 0, ar, &mut key2), S_OK);
            assert_eq!(RtwqCancelWorkItem(key2), S_OK);
            assert_eq!(WaitForSingleObject((&*cb).event, 2000), WAIT_OBJECT_0);
            assert_eq!((&*cb).last_status.load(Ordering::Acquire), RTWQ_E_OPERATION_CANCELLED);
            assert_eq!(RtwqCancelWorkItem(key2), RTWQ_E_NOT_FOUND);

            // 3. Scheduled work item cancellation.
            let mut tkey = 0u64;
            assert_eq!(RtwqScheduleWorkItem(ar, -5000, &mut tkey), S_OK);
            assert_eq!(RtwqCancelWorkItem(tkey), S_OK);
            assert_eq!(RtwqCancelWorkItem(tkey), RTWQ_E_NOT_FOUND);

            // 4. Periodic callback fires repeatedly and stops on remove.
            static PERIODIC_HITS: AtomicU32 = AtomicU32::new(0);
            unsafe extern "win64" fn periodic_cb(_ctx: *mut c_void) {
                PERIODIC_HITS.fetch_add(1, Ordering::Relaxed);
            }
            PERIODIC_HITS.store(0, Ordering::Relaxed);
            let mut pkey = 0u32;
            assert_eq!(
                RtwqAddPeriodicCallback(periodic_cb as *const c_void, std::ptr::null_mut(), &mut pkey),
                S_OK
            );
            assert_ne!(pkey, 0);
            std::thread::sleep(Duration::from_millis(55));
            assert_eq!(RtwqRemovePeriodicCallback(pkey), S_OK);
            let hits = PERIODIC_HITS.load(Ordering::Relaxed);
            assert!(hits >= 2, "expected >= 2 periodic callbacks, got {hits}");
            assert_eq!(RtwqRemovePeriodicCallback(pkey), RTWQ_E_NOT_FOUND);

            com_call_release(ar);
            release_callback(cb);
            assert_eq!(RtwqShutdown(), S_OK);
        }
    }

    #[test]
    fn mmcss_registration_queries_and_platform_mmcss() {
        unsafe {
            assert_eq!(RtwqStartup(), S_OK);

            let mut q = 0u32;
            assert_eq!(RtwqAllocateWorkQueue(RTWQ_STANDARD_WORKQUEUE, &mut q), S_OK);

            let cb = make_test_callback();
            let mut cls = to_wide("Audio");
            cls.push(0);
            assert_eq!(
                RtwqBeginRegisterWorkQueueWithMMCSS(q, cls.as_ptr(), 0, 2, cb as *mut c_void, std::ptr::null_mut()),
                S_OK
            );
            assert_eq!(WaitForSingleObject((&*cb).event, 2000), WAIT_OBJECT_0);
            let res_ptr = (&*cb).last_result.load(Ordering::Acquire) as *mut c_void;
            assert!(!res_ptr.is_null());

            let mut reg_tid = 0u32;
            assert_eq!(RtwqEndRegisterWorkQueueWithMMCSS(res_ptr, &mut reg_tid), S_OK);
            assert_ne!(reg_tid, 0);

            // Query MMCSS class (first check buffer-too-small, then exact copy).
            let mut len = 0u32;
            assert_eq!(RtwqGetWorkQueueMMCSSClass(q, std::ptr::null_mut(), &mut len), RTWQ_E_BUFFERTOOSMALL);
            assert_eq!(len, 6); // "Audio\0"
            let mut buf = vec![0u16; len as usize];
            assert_eq!(RtwqGetWorkQueueMMCSSClass(q, buf.as_mut_ptr(), &mut len), S_OK);
            assert_eq!(from_wide(buf.as_ptr()), "Audio");

            let mut got_tid = 0u32;
            assert_eq!(RtwqGetWorkQueueMMCSSTaskId(q, &mut got_tid), S_OK);
            assert_eq!(got_tid, reg_tid);

            let mut got_prio = 0i32;
            assert_eq!(RtwqGetWorkQueueMMCSSPriority(q, &mut got_prio), S_OK);
            assert_eq!(got_prio, 2);

            // Platform MMCSS registration & unregistration (both names).
            let mut plat_tid = 0u32;
            assert_eq!(RtwqRegisterPlatformWithMMCSS(cls.as_ptr(), &mut plat_tid, 1), S_OK);
            assert_ne!(plat_tid, 0);
            assert_eq!(RtwqUnregisterPlatformWithMMCSS(), S_OK);
            assert_eq!(RtwqUnregisterPlatformFromMMCSS(), S_OK);

            // Deadlines & Join/Unjoin.
            let mut dreq: HANDLE = std::ptr::null_mut();
            assert_eq!(RtwqSetDeadline(q, 100_000, &mut dreq), S_OK);
            assert!(!dreq.is_null());
            assert_eq!(RtwqCancelDeadline(dreq), S_OK);

            assert_eq!(RtwqUnlockWorkQueue(q), S_OK);
            release_callback(cb);
            assert_eq!(RtwqShutdown(), S_OK);
        }
    }

    #[repr(C)]
    struct ReentrantPlatformEvents {
        vtbl: *const usize,
        refs: AtomicU32,
        init_hits: AtomicU32,
        shutdown_start_hits: AtomicU32,
        shutdown_complete_hits: AtomicU32,
    }

    unsafe extern "win64" fn pe_qi(
        this: *mut ReentrantPlatformEvents,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        if rd(riid) == IID_IUnknown {
            pe_add_ref(this);
            wr(ppv, this as *mut c_void);
            S_OK
        } else {
            wr(ppv, std::ptr::null_mut());
            crate::types::E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn pe_add_ref(this: *mut ReentrantPlatformEvents) -> u32 {
        // Re-enter rtworkq inside AddRef to prove `state()` is NOT held during AddRef.
        let mut tid = 0u32;
        let _ = RtwqGetWorkQueueMMCSSTaskId(RTWQ_CALLBACK_QUEUE_STANDARD, &mut tid);
        (&*this).refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "win64" fn pe_release(this: *mut ReentrantPlatformEvents) -> u32 {
        // Re-enter rtworkq inside Release to prove `state()` is NOT held during Release.
        let mut tid = 0u32;
        let _ = RtwqGetWorkQueueMMCSSTaskId(RTWQ_CALLBACK_QUEUE_STANDARD, &mut tid);
        let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn pe_init(this: *mut ReentrantPlatformEvents) -> HRESULT {
        (&*this).init_hits.fetch_add(1, Ordering::Relaxed);
        let mut tid = 0u32;
        let _ = RtwqGetWorkQueueMMCSSTaskId(RTWQ_CALLBACK_QUEUE_STANDARD, &mut tid);
        S_OK
    }

    unsafe extern "win64" fn pe_shutdown_start(this: *mut ReentrantPlatformEvents) -> HRESULT {
        (&*this).shutdown_start_hits.fetch_add(1, Ordering::Relaxed);
        S_OK
    }

    unsafe extern "win64" fn pe_shutdown_complete(this: *mut ReentrantPlatformEvents) -> HRESULT {
        (&*this).shutdown_complete_hits.fetch_add(1, Ordering::Relaxed);
        S_OK
    }

    fn pe_vtable() -> &'static [usize; 6] {
        static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
        VTBL.get_or_init(|| {
            register_vtable([
                pe_qi as *const () as usize,
                pe_add_ref as *const () as usize,
                pe_release as *const () as usize,
                pe_init as *const () as usize,
                pe_shutdown_start as *const () as usize,
                pe_shutdown_complete as *const () as usize,
            ])
        })
    }

    #[test]
    fn reentrant_platform_events_destroyed_queue_cleanup_and_shared_race() {
        unsafe {
            // 1. Re-entrant IRtwqPlatformEvents AddRef/Release/Startup/Shutdown must not deadlock.
            let pe = Box::into_raw(Box::new(ReentrantPlatformEvents {
                vtbl: pe_vtable().as_ptr(),
                refs: AtomicU32::new(1),
                init_hits: AtomicU32::new(0),
                shutdown_start_hits: AtomicU32::new(0),
                shutdown_complete_hits: AtomicU32::new(0),
            }));
            assert_eq!(RtwqRegisterPlatformEvents(pe as *mut c_void), S_OK);
            // Duplicate registration exercises outside-lock AddRef + Release drop path.
            assert_eq!(RtwqRegisterPlatformEvents(pe as *mut c_void), S_OK);
            assert_eq!((&*pe).refs.load(Ordering::Acquire), 2);

            assert_eq!(RtwqStartup(), S_OK);
            assert_eq!((&*pe).init_hits.load(Ordering::Acquire), 1);

            // 2. Private and serial queues are removed from `st.queues` once fully unlocked,
            //    and destroyed handles return RTWQ_E_INVALID_WORKQUEUE across all queue APIs.
            let mut q = 0u32;
            assert_eq!(RtwqAllocateWorkQueue(RTWQ_STANDARD_WORKQUEUE, &mut q), S_OK);
            let mut sq = 0u32;
            assert_eq!(RtwqAllocateSerialWorkQueue(q, &mut sq), S_OK);

            // Unlock parent first: serial queue still keeps `q` alive.
            assert_eq!(RtwqUnlockWorkQueue(q), S_OK);
            let mut tid = 0u32;
            assert_eq!(RtwqGetWorkQueueMMCSSTaskId(q, &mut tid), S_OK);

            // Unlock serial queue: drops both `sq` and `q` to refcount 0.
            assert_eq!(RtwqUnlockWorkQueue(sq), S_OK);
            assert_eq!(RtwqGetWorkQueueMMCSSTaskId(sq, &mut tid), RTWQ_E_INVALID_WORKQUEUE);
            assert_eq!(RtwqGetWorkQueueMMCSSTaskId(q, &mut tid), RTWQ_E_INVALID_WORKQUEUE);
            let mut prio = 0i32;
            assert_eq!(RtwqGetWorkQueueMMCSSPriority(q, &mut prio), RTWQ_E_INVALID_WORKQUEUE);
            let mut len = 0u32;
            assert_eq!(RtwqGetWorkQueueMMCSSClass(q, std::ptr::null_mut(), &mut len), RTWQ_E_INVALID_WORKQUEUE);
            assert_eq!(RtwqSetLongRunning(q, TRUE), RTWQ_E_INVALID_WORKQUEUE);
            let mut dreq: HANDLE = std::ptr::null_mut();
            assert_eq!(RtwqSetDeadline(q, 10_000, &mut dreq), RTWQ_E_INVALID_WORKQUEUE);
            let mut cookie: HANDLE = std::ptr::null_mut();
            assert_eq!(RtwqJoinWorkQueue(q, 1 as HANDLE, &mut cookie), RTWQ_E_INVALID_WORKQUEUE);
            let cb = make_test_callback();
            let mut cls = to_wide("Audio");
            cls.push(0);
            assert_eq!(
                RtwqBeginRegisterWorkQueueWithMMCSS(q, cls.as_ptr(), 0, 1, cb as *mut c_void, std::ptr::null_mut()),
                RTWQ_E_INVALID_WORKQUEUE
            );
            release_callback(cb);

            // 3. Concurrent LockSharedWorkQueue / UnlockWorkQueue stress test.
            let threads: Vec<_> = (0..4)
                .map(|_| {
                    std::thread::spawn(|| {
                        let mut c = to_wide("Pro Audio");
                        c.push(0);
                        for _ in 0..50 {
                            let mut t = 0u32;
                            let mut sh = 0u32;
                            assert_eq!(RtwqLockSharedWorkQueue(c.as_ptr(), 0, &mut t, &mut sh), S_OK);
                            assert_ne!(sh, 0);
                            assert_eq!(RtwqUnlockWorkQueue(sh), S_OK);
                        }
                    })
                })
                .collect();
            for th in threads {
                th.join().unwrap();
            }

            assert_eq!(RtwqShutdown(), S_OK);
            assert_eq!((&*pe).shutdown_start_hits.load(Ordering::Acquire), 1);
            assert_eq!((&*pe).shutdown_complete_hits.load(Ordering::Acquire), 1);
            assert_eq!(RtwqUnregisterPlatformEvents(pe as *mut c_void), S_OK);
            assert_eq!(RtwqUnregisterPlatformEvents(pe as *mut c_void), RTWQ_E_NOT_FOUND);
            assert_eq!((&*pe).refs.load(Ordering::Acquire), 1);
            com_call_release(pe as *mut c_void);
        }
    }
}
