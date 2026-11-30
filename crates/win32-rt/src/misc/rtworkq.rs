// Ported from Wine 11.23 dlls/rtworkq/queue.c (LGPL-2.1-or-later)

//! `rtworkq.dll`: Windows Real-Time Work Queue (RTWorkQ) API.
//!
//! Wired directly onto `crate::misc::mfplat`'s real multi-threaded / serial work-queue and
//! timer scheduler (`MFStartup`/`MFShutdown`, `MFCreateAsyncResult`, `MFInvokeCallback`,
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

use crate::com::{com_call_add_ref, com_call_release, com_call_slot, write_null_out};
use crate::kernel32::threads::{
    CloseHandle, CreateEventW, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use crate::misc::mfplat::{
    self, MFAllocateSerialWorkQueue, MFAllocateWorkQueue, MFCancelWorkItem, MFCreateAsyncResult,
    MFInvokeCallback, MFLockWorkQueue, MFPutWorkItemEx2, MFScheduleWorkItemEx, MFShutdown,
    MFStartup, MFUnlockWorkQueue, MFASYNC_CALLBACK_QUEUE_IO, MFASYNC_CALLBACK_QUEUE_LONG_FUNCTION,
    MFASYNC_CALLBACK_QUEUE_MULTITHREADED, MFASYNC_CALLBACK_QUEUE_RT,
    MFASYNC_CALLBACK_QUEUE_STANDARD, MFASYNC_CALLBACK_QUEUE_TIMER, MFSTARTUP_LITE, MF_VERSION,
};
use crate::strings::{from_wide, rd, to_wide, wr};
use crate::types::{
    BOOL, DWORD, E_FAIL, E_INVALIDARG, E_NOTIMPL, E_POINTER, FALSE, HANDLE, HRESULT, INFINITE,
    LONG, LPCWSTR, LPWSTR, S_OK, TRUE, WAIT_FAILED, WAIT_OBJECT_0,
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
    mmcss_class: String,
    mmcss_task_id: u32,
    mmcss_priority: i32,
    long_running: bool,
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

struct WaitEntry {
    async_res: usize, // AddRef'd IRtwqAsyncResult*
    completed: AtomicBool,
    cancel_event: Mutex<usize>, // Win32 manual-reset event HANDLE (0 once closed)
}

impl WaitEntry {
    fn signal_cancel(&self) {
        let g = self.cancel_event.lock().unwrap_or_else(|e| e.into_inner());
        if *g != 0 {
            unsafe {
                let _ = SetEvent(*g as HANDLE);
            }
        }
    }

    fn close_cancel_event(&self) {
        let h = {
            let mut g = self.cancel_event.lock().unwrap_or_else(|e| e.into_inner());
            let prev = *g;
            *g = 0;
            prev
        };
        if h != 0 {
            unsafe {
                let _ = CloseHandle(h as HANDLE);
            }
        }
    }
}

struct PeriodicEntry {
    cancelled: AtomicBool,
    wake_mu: Mutex<bool>,
    wake_cv: Condvar,
    done_mu: Mutex<bool>,
    done_cv: Condvar,
    worker_tid: Mutex<Option<ThreadId>>,
}

impl PeriodicEntry {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            cancelled: AtomicBool::new(false),
            wake_mu: Mutex::new(false),
            wake_cv: Condvar::new(),
            done_mu: Mutex::new(false),
            done_cv: Condvar::new(),
            worker_tid: Mutex::new(None),
        })
    }

    fn cancel_and_join(&self) {
        self.cancelled.store(true, Ordering::Release);
        {
            let mut w = self.wake_mu.lock().unwrap_or_else(|e| e.into_inner());
            *w = true;
            self.wake_cv.notify_all();
        }
        // Avoid self-deadlock if called from inside the periodic callback itself.
        let is_self = {
            let tid = self.worker_tid.lock().unwrap_or_else(|e| e.into_inner());
            *tid == Some(std::thread::current().id())
        };
        if !is_self {
            let mut done = self.done_mu.lock().unwrap_or_else(|e| e.into_inner());
            while !*done {
                done = self.done_cv.wait(done).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}

struct RtwqState {
    queues: HashMap<u32, QueueMeta>,
    shared_queues: HashMap<(String, i32), u32>,
    waiting_items: HashMap<u64, Arc<WaitEntry>>,
    periodic_items: HashMap<u32, Arc<PeriodicEntry>>,
    mmcss_pending_results: HashMap<usize, u32>, // async_res ptr -> task_id
    platform_mmcss: Option<(String, u32, i32)>,
    platform_events: Vec<Arc<PlatformEventListener>>,
    deadlines: HashMap<usize, u32>, // token -> queue_id
    joins: HashMap<usize, (u32, usize)>, // cookie -> (queue_id, h_file)
}

impl RtwqState {
    fn new() -> Self {
        Self {
            queues: HashMap::new(),
            shared_queues: HashMap::new(),
            waiting_items: HashMap::new(),
            periodic_items: HashMap::new(),
            mmcss_pending_results: HashMap::new(),
            platform_mmcss: None,
            platform_events: Vec::new(),
            deadlines: HashMap::new(),
            joins: HashMap::new(),
        }
    }
}

static STARTUP_COUNT: AtomicI32 = AtomicI32::new(0);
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
fn is_platform_active() -> bool {
    STARTUP_COUNT.load(Ordering::Acquire) > 0 && PLATFORM_LOCK.load(Ordering::Acquire) > 0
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
fn normalize_queue_id(queue_id: u32) -> u32 {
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

pub unsafe extern "win64" fn RtwqStartup() -> HRESULT {
    let prev = STARTUP_COUNT.fetch_add(1, Ordering::AcqRel);
    if prev == 0 {
        PLATFORM_LOCK.fetch_add(1, Ordering::AcqRel);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);

        let listeners: Vec<Arc<PlatformEventListener>> = {
            let st = state().lock().unwrap_or_else(|e| e.into_inner());
            st.platform_events.clone()
        };
        for listener in &listeners {
            // IRtwqPlatformEvents::InitializationComplete is slot 3.
            let _ = com_call_slot(listener.ptr as *mut c_void, 3, 0, 0, 0);
        }
        drop(listeners);
    }
    S_OK
}

pub unsafe extern "win64" fn RtwqShutdown() -> HRESULT {
    let cur = STARTUP_COUNT.load(Ordering::Acquire);
    if cur <= 0 {
        return S_OK;
    }
    let prev = STARTUP_COUNT.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let (listeners, periodics): (Vec<Arc<PlatformEventListener>>, Vec<Arc<PeriodicEntry>>) = {
            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
            let evs = st.platform_events.clone();
            let pers: Vec<Arc<PeriodicEntry>> =
                st.periodic_items.drain().map(|(_, v)| v).collect();
            (evs, pers)
        };

        for listener in &listeners {
            // IRtwqPlatformEvents::ShutdownStart is slot 4.
            let _ = com_call_slot(listener.ptr as *mut c_void, 4, 0, 0, 0);
        }

        for p in periodics {
            p.cancel_and_join();
        }

        PLATFORM_LOCK.fetch_sub(1, Ordering::AcqRel);
        let _ = MFShutdown();

        for listener in &listeners {
            // IRtwqPlatformEvents::ShutdownComplete is slot 5.
            let _ = com_call_slot(listener.ptr as *mut c_void, 5, 0, 0, 0);
        }
        drop(listeners);
    }
    S_OK
}

pub unsafe extern "win64" fn RtwqLockPlatform() -> HRESULT {
    PLATFORM_LOCK.fetch_add(1, Ordering::AcqRel);
    S_OK
}

pub unsafe extern "win64" fn RtwqUnlockPlatform() -> HRESULT {
    PLATFORM_LOCK.fetch_sub(1, Ordering::AcqRel);
    S_OK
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
        let hr = MFAllocateWorkQueue(&mut qid);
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
    let norm_target = normalize_queue_id(dw_target_queue);
    let mut qid = 0u32;
    {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let hr = MFAllocateSerialWorkQueue(norm_target, &mut qid);
        if hr < 0 {
            return hr;
        }
        let target_private = if (norm_target & RTWQ_CALLBACK_QUEUE_PRIVATE_MASK) != 0 {
            // Mirror mfplat's target-queue reference held by the serial queue until closed.
            if let Some(target_meta) = st.queues.get_mut(&norm_target) {
                target_meta.refs = target_meta.refs.saturating_add(1);
            }
            Some(norm_target)
        } else {
            None
        };
        st.queues
            .insert(qid, QueueMeta::new_private(target_private));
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
    if class_str.is_empty() && !task_id.is_null() {
        return E_INVALIDARG;
    }
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }

    let req_tid = if !task_id.is_null() { rd(task_id) } else { 0 };
    let key = (class_str.to_ascii_lowercase(), base_priority);

    // Keep MFAllocateWorkQueue / MFLockWorkQueue synchronized under `state()` (mfplat's
    // work-queue registry never invokes guest COM or re-enters rtworkq) so concurrent
    // LockSharedWorkQueue and UnlockWorkQueue cannot race or poison `shared_queues`.
    let (qid, out_tid) = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let mut reused: Option<(u32, u32)> = None;
        if let Some(&existing_qid) = st.shared_queues.get(&key) {
            if st.queues.contains_key(&existing_qid) {
                if MFLockWorkQueue(existing_qid) >= 0 {
                    let meta = st.queues.get_mut(&existing_qid).unwrap();
                    meta.refs = meta.refs.saturating_add(1);
                    reused = Some((existing_qid, meta.mmcss_task_id));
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
            let mut new_qid = 0u32;
            let hr = MFAllocateWorkQueue(&mut new_qid);
            if hr < 0 {
                return hr;
            }
            let assigned_tid = if !class_str.is_empty() {
                alloc_mmcss_task_id(req_tid)
            } else {
                0
            };
            st.shared_queues.insert(key.clone(), new_qid);
            st.queues.insert(
                new_qid,
                QueueMeta {
                    refs: 1,
                    serial_target: None,
                    mmcss_class: class_str,
                    mmcss_task_id: assigned_tid,
                    mmcss_priority: base_priority,
                    long_running: false,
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
    let hr = MFLockWorkQueue(dw_work_queue);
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
    let hr = MFUnlockWorkQueue(dw_work_queue);
    if hr >= 0 {
        let mut cur = dw_work_queue;
        loop {
            let next_target = if let Some(meta) = st.queues.get_mut(&cur) {
                if meta.refs > 1 {
                    meta.refs -= 1;
                    None
                } else {
                    let removed = st.queues.remove(&cur).unwrap();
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
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    let q = normalize_queue_id(dw_queue);
    MFPutWorkItemEx2(q, l_priority, p_result)
}

// ============================================================================
// Waiting Work Items & Scheduled Work Items
// ============================================================================

unsafe fn put_waiting_work_item_internal(
    events: Vec<usize>,
    _l_priority: LONG,
    p_result: *mut c_void,
    p_key: *mut u64,
) -> HRESULT {
    if p_result.is_null() {
        return E_INVALIDARG;
    }
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    let cancel_ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
    if cancel_ev.is_null() {
        return E_FAIL;
    }

    let seq = NEXT_WAIT_SEQ.fetch_add(1, Ordering::Relaxed) & 0x00FF_FFFF_FFFF_FFFF;
    let key = WAIT_ITEM_KEY_TAG | seq.max(1);

    com_call_add_ref(p_result);
    let entry = Arc::new(WaitEntry {
        async_res: p_result as usize,
        completed: AtomicBool::new(false),
        cancel_event: Mutex::new(cancel_ev as usize),
    });

    if !p_key.is_null() {
        {
            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
            st.waiting_items.insert(key, Arc::clone(&entry));
        }
        wr(p_key, key);
    }

    let entry_bg = Arc::clone(&entry);
    let cancel_raw = cancel_ev as usize;
    let spawn_res = crate::thread::spawn(
        Box::new(move || {
            let mut handles: Vec<HANDLE> = Vec::with_capacity(events.len() + 1);
            handles.push(cancel_raw as HANDLE);
            for h in &events {
                if *h != 0 {
                    handles.push(*h as HANDLE);
                }
            }

            let wait_res = unsafe {
                if handles.len() == 1 {
                    WaitForSingleObject(handles[0], INFINITE)
                } else {
                    let r = WaitForMultipleObjects(
                        handles.len() as u32,
                        handles.as_ptr(),
                        FALSE,
                        INFINITE,
                    );
                    if r == WAIT_FAILED {
                        // Event handle may have been closed while waiting (Wine test case):
                        // fall back to waiting solely on cancel_event without spinning.
                        WaitForSingleObject(handles[0], INFINITE)
                    } else {
                        r
                    }
                }
            };

            let signaled_user_event =
                wait_res >= WAIT_OBJECT_0 + 1 && wait_res < WAIT_OBJECT_0 + handles.len() as u32;

            if signaled_user_event {
                if !entry_bg.completed.swap(true, Ordering::AcqRel) {
                    {
                        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
                        st.waiting_items.remove(&key);
                    }
                    unsafe {
                        let _ = MFInvokeCallback(entry_bg.async_res as *mut c_void);
                        com_call_release(entry_bg.async_res as *mut c_void);
                    }
                }
            } else if !entry_bg.completed.swap(true, Ordering::AcqRel) {
                // Cancelled or abandoned without canceller taking ownership.
                {
                    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
                    st.waiting_items.remove(&key);
                }
                unsafe {
                    com_call_release(entry_bg.async_res as *mut c_void);
                }
            }

            entry_bg.close_cancel_event();
            0
        }),
        128 * 1024,
        false,
        false,
    );

    if spawn_res.is_err() {
        {
            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
            st.waiting_items.remove(&key);
        }
        entry.close_cancel_event();
        com_call_release(p_result);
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
        let entry = {
            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
            st.waiting_items.remove(&key)
        };
        let Some(entry) = entry else {
            return RTWQ_E_NOT_FOUND;
        };
        let won = !entry.completed.swap(true, Ordering::AcqRel);
        entry.signal_cancel();
        if won {
            let ar = entry.async_res as *mut c_void;
            // IRtwqAsyncResult::SetStatus is vtable slot 5.
            let _ = com_call_slot(ar, 5, RTWQ_E_OPERATION_CANCELLED as u32 as u64, 0, 0);
            let _ = MFInvokeCallback(ar);
            com_call_release(ar);
        }
        return S_OK;
    }
    MFCancelWorkItem(key)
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
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }

    let key = NEXT_PERIODIC_KEY.fetch_add(1, Ordering::Relaxed).max(1);
    let entry = PeriodicEntry::new();
    let cb_addr = callback as usize;
    let ctx_addr = context as usize;
    if ctx_addr != 0 {
        com_call_add_ref(context);
    }

    {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.periodic_items.insert(key, Arc::clone(&entry));
    }

    let entry_bg = Arc::clone(&entry);
    let spawn_res = crate::thread::spawn(
        Box::new(move || {
            {
                let mut tid = entry_bg.worker_tid.lock().unwrap_or_else(|e| e.into_inner());
                *tid = Some(std::thread::current().id());
            }
            loop {
                {
                    let guard = entry_bg.wake_mu.lock().unwrap_or_else(|e| e.into_inner());
                    if entry_bg.cancelled.load(Ordering::Acquire) {
                        break;
                    }
                    let _ = entry_bg
                        .wake_cv
                        .wait_timeout(guard, Duration::from_millis(PERIODIC_PERIOD_MS))
                        .unwrap_or_else(|e| e.into_inner());
                }
                if entry_bg.cancelled.load(Ordering::Acquire) {
                    break;
                }
                unsafe {
                    crate::call_guest8(cb_addr, ctx_addr as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
            if ctx_addr != 0 {
                unsafe {
                    com_call_release(ctx_addr as *mut c_void);
                }
            }
            {
                let mut done = entry_bg.done_mu.lock().unwrap_or_else(|e| e.into_inner());
                *done = true;
                entry_bg.done_cv.notify_all();
            }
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
        if ctx_addr != 0 {
            com_call_release(context);
        }
        return E_FAIL;
    }

    if !p_key.is_null() {
        wr(p_key, key);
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
    entry.cancel_and_join();
    S_OK
}

// ============================================================================
// MMCSS Registration & Query Exports
// ============================================================================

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
    let class_str = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        if !validate_queue_exists(&st, dw_work_queue) {
            return RTWQ_E_INVALID_WORKQUEUE;
        }
        let q = normalize_queue_id(dw_work_queue);
        st.queues
            .get(&q)
            .map(|m| m.mmcss_class.clone())
            .unwrap_or_default()
    };

    let wide = to_wide(&class_str);
    let required = (wide.len() + 1) as u32;
    let cap = rd(pcch_class);
    wr(pcch_class, required);
    if pwsz_class.is_null() || cap < required {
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
    let q = normalize_queue_id(dw_work_queue);
    let tid = st.queues.get(&q).map(|m| m.mmcss_task_id).unwrap_or(0);
    wr(pdw_task_id, tid);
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
    let q = normalize_queue_id(dw_work_queue);
    let prio = st.queues.get(&q).map(|m| m.mmcss_priority).unwrap_or(0);
    wr(pl_priority, prio);
    S_OK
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
    let class_str = from_wide(wsz_class);
    let _avrt_hint = crate::misc::avrt::task_class(&class_str);
    let assigned_tid = alloc_mmcss_task_id(dw_task_id);

    {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        if !validate_queue_exists(&st, dw_work_queue) {
            return RTWQ_E_INVALID_WORKQUEUE;
        }
        let q = normalize_queue_id(dw_work_queue);
        let entry = st.queues.entry(q).or_default();
        entry.mmcss_class = class_str;
        entry.mmcss_task_id = assigned_tid;
        entry.mmcss_priority = l_priority;
    }

    let mut ar: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateAsyncResult(std::ptr::null_mut(), p_done_callback, p_done_state, &mut ar);
    if hr < 0 {
        return hr;
    }
    {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.mmcss_pending_results.insert(ar as usize, assigned_tid);
    }
    let q = normalize_queue_id(dw_work_queue);
    let inv_hr = MFPutWorkItemEx2(q, 0, ar);
    com_call_release(ar);
    inv_hr
}

pub unsafe extern "win64" fn RtwqEndRegisterWorkQueueWithMMCSS(
    p_result: *mut c_void,
    pdw_task_id: *mut DWORD,
) -> HRESULT {
    if p_result.is_null() {
        return E_POINTER;
    }
    let tid = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.mmcss_pending_results.remove(&(p_result as usize)).unwrap_or(0)
    };
    if !pdw_task_id.is_null() {
        wr(pdw_task_id, tid);
    }
    // IRtwqAsyncResult::GetStatus is vtable slot 4.
    com_call_slot(p_result, 4, 0, 0, 0)
}

pub unsafe extern "win64" fn RtwqBeginUnregisterWorkQueueWithMMCSS(
    dw_work_queue: DWORD,
    p_done_callback: *mut c_void,
    p_done_state: *mut c_void,
) -> HRESULT {
    if p_done_callback.is_null() {
        return E_POINTER;
    }
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        if !validate_queue_exists(&st, dw_work_queue) {
            return RTWQ_E_INVALID_WORKQUEUE;
        }
        let q = normalize_queue_id(dw_work_queue);
        if let Some(meta) = st.queues.get_mut(&q) {
            meta.mmcss_class.clear();
            meta.mmcss_task_id = 0;
            meta.mmcss_priority = 0;
        }
    }
    let mut ar: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateAsyncResult(std::ptr::null_mut(), p_done_callback, p_done_state, &mut ar);
    if hr < 0 {
        return hr;
    }
    let q = normalize_queue_id(dw_work_queue);
    let inv_hr = MFPutWorkItemEx2(q, 0, ar);
    com_call_release(ar);
    inv_hr
}

pub unsafe extern "win64" fn RtwqEndUnregisterWorkQueueWithMMCSS(
    p_result: *mut c_void,
) -> HRESULT {
    if p_result.is_null() {
        return E_POINTER;
    }
    com_call_slot(p_result, 4, 0, 0, 0)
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
    let class_str = from_wide(wsz_class);
    let _avrt_hint = crate::misc::avrt::task_class(&class_str);
    let req = rd(pdw_task_id);
    let tid = alloc_mmcss_task_id(req);
    {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.platform_mmcss = Some((class_str, tid, l_priority));
    }
    wr(pdw_task_id, tid);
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

pub unsafe extern "win64" fn RtwqSetLongRunning(dw_work_queue: DWORD, enable: BOOL) -> HRESULT {
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !validate_queue_exists(&st, dw_work_queue) {
        return RTWQ_E_INVALID_WORKQUEUE;
    }
    let q = normalize_queue_id(dw_work_queue);
    st.queues.entry(q).or_default().long_running = enable != 0;
    S_OK
}

pub unsafe extern "win64" fn RtwqSetDeadline(
    dw_work_queue: DWORD,
    _deadline_100ns: i64,
    p_request: *mut HANDLE,
) -> HRESULT {
    if p_request.is_null() {
        return E_POINTER;
    }
    write_null_out(p_request);
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !validate_queue_exists(&st, dw_work_queue) {
        return RTWQ_E_INVALID_WORKQUEUE;
    }
    let tok = NEXT_TOKEN.fetch_add(4, Ordering::Relaxed);
    st.deadlines.insert(tok, dw_work_queue);
    wr(p_request, tok as HANDLE);
    S_OK
}

pub unsafe extern "win64" fn RtwqSetDeadline2(
    dw_work_queue: DWORD,
    deadline_100ns: i64,
    _pre_deadline_100ns: i64,
    p_request: *mut HANDLE,
) -> HRESULT {
    RtwqSetDeadline(dw_work_queue, deadline_100ns, p_request)
}

pub unsafe extern "win64" fn RtwqCancelDeadline(h_request: HANDLE) -> HRESULT {
    if h_request.is_null() {
        return E_INVALIDARG;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if st.deadlines.remove(&(h_request as usize)).is_some() {
        S_OK
    } else {
        RTWQ_E_NOT_FOUND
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
    if !is_platform_active() {
        return RTWQ_E_SHUTDOWN;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if !validate_queue_exists(&st, dw_work_queue) {
        return RTWQ_E_INVALID_WORKQUEUE;
    }
    let cookie = NEXT_TOKEN.fetch_add(4, Ordering::Relaxed);
    st.joins.insert(cookie, (dw_work_queue, h_file as usize));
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
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&(q, _)) = st.joins.get(&(cookie as usize)) {
        if q == dw_work_queue {
            st.joins.remove(&(cookie as usize));
            return S_OK;
        }
    }
    RTWQ_E_NOT_FOUND
}

// Keep E_NOTIMPL imported cleanly for test / caller parity checks.
const _: HRESULT = E_NOTIMPL;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{register_vtable, Guid, IID_IUnknown};
    use crate::misc::mfplat::IID_IMFAsyncCallback;
    use std::sync::atomic::AtomicI32 as TestAtomicI32;

    #[repr(C)]
    struct TestCallback {
        vtbl: *const usize,
        refs: AtomicU32,
        invoked: AtomicU32,
        last_status: TestAtomicI32,
        last_result: AtomicUsize,
        event: HANDLE,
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
            event: ev,
        }))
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
            com_call_release(cb as *mut c_void);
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
            com_call_release(cb as *mut c_void);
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
            com_call_release(cb as *mut c_void);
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
            com_call_release(cb as *mut c_void);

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
