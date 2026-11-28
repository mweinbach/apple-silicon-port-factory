//! `IMFAsyncResult`, `MFCreateAsyncResult`, `MFInvokeCallback`, and Media Foundation
//! work queues (`MFAllocateWorkQueue`, `MFUnlockWorkQueue`, `MFPutWorkItem`, `MFPutWorkItemEx`).

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_release, com_call_slot, read_guid, register_vtable,
    warn_qi_failed_once, write_null_out, Guid, IID_IUnknown,
};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, HANDLE, HRESULT, S_OK};

use super::{
    IID_IMFAsyncResult, MFASYNC_CALLBACK_QUEUE_IO, MFASYNC_CALLBACK_QUEUE_LONG_FUNCTION,
    MFASYNC_CALLBACK_QUEUE_MULTITHREADED, MFASYNC_CALLBACK_QUEUE_RT,
    MFASYNC_CALLBACK_QUEUE_STANDARD, MFASYNC_CALLBACK_QUEUE_TIMER, MF_E_INVALID_WORKQUEUE,
};

// ============================================================================
// IMFAsyncResult / MFASYNCRESULT (slots 0..8)
// ============================================================================

/// Public Win64 `MFASYNCRESULT` layout (mfapi.h, 64 bytes):
/// `+0x00` vtbl, `+0x08` OVERLAPPED (32B), `+0x28` pCallback, `+0x30` hrStatusResult,
/// `+0x34` dwBytesTransferred, `+0x38` hEvent.
#[repr(C)]
struct MfAsyncResultHeader {
    vtbl: *const usize,
    overlapped: [u8; 32],
    p_callback: usize,
    hr_status_result: AtomicI32,
    dw_bytes_transferred: u32,
    h_event: AtomicUsize,
}

const _: () = assert!(std::mem::size_of::<MfAsyncResultHeader>() == 64);

struct AsyncResultInner {
    status: HRESULT,
    object: usize,   // AddRef'd IUnknown* (0 if none)
    callback: usize, // AddRef'd IMFAsyncCallback* (0 if none)
    state: usize,    // AddRef'd IUnknown* (0 if none)
}

#[repr(C)]
struct AsyncResultObj {
    /// Exact public `MFASYNCRESULT` prefix so callers casting `IMFAsyncResult*` to
    /// `MFASYNCRESULT*` observe the documented Windows offsets.
    pub_hdr: MfAsyncResultHeader,
    refs: AtomicU32,
    inner: Mutex<AsyncResultInner>,
}

impl Drop for AsyncResultObj {
    fn drop(&mut self) {
        let inner = self.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        let (obj, cb, st) = (inner.object, inner.callback, inner.state);
        inner.object = 0;
        inner.callback = 0;
        inner.state = 0;
        unsafe {
            if obj != 0 {
                com_call_release(obj as *mut c_void);
            }
            if cb != 0 {
                com_call_release(cb as *mut c_void);
            }
            if st != 0 {
                com_call_release(st as *mut c_void);
            }
        }
    }
}

#[inline]
unsafe fn async_res_ref<'a>(this: usize) -> Option<&'a AsyncResultObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const AsyncResultObj))
    }
}

unsafe extern "win64" fn async_res_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(r) = async_res_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(g) = read_guid(riid) else {
        return E_POINTER;
    };
    if g == IID_IUnknown || g == IID_IMFAsyncResult {
        r.refs.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    warn_qi_failed_once("IMFAsyncResult", &g);
    E_NOINTERFACE
}

unsafe extern "win64" fn async_res_add_ref(this: usize) -> u32 {
    let Some(r) = async_res_ref(this) else {
        return 0;
    };
    r.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn async_res_release(this: usize) -> u32 {
    let Some(r) = async_res_ref(this) else {
        return 0;
    };
    let prev = r.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut AsyncResultObj));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe extern "win64" fn async_res_get_state(this: usize, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(r) = async_res_ref(this) else {
        return E_INVALIDARG;
    };
    let st = {
        let inner = r.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.state == 0 {
            // Per Microsoft Learn IMFAsyncResult::GetState: returns E_POINTER when no state object was set.
            return E_POINTER;
        }
        com_call_add_ref(inner.state as *mut c_void);
        inner.state
    };
    std::ptr::write_unaligned(out, st as *mut c_void);
    S_OK
}

unsafe extern "win64" fn async_res_get_status(this: usize) -> HRESULT {
    let Some(r) = async_res_ref(this) else {
        return E_INVALIDARG;
    };
    r.inner.lock().unwrap_or_else(|e| e.into_inner()).status
}

unsafe extern "win64" fn async_res_set_status(this: usize, hr: HRESULT) -> HRESULT {
    let Some(r) = async_res_ref(this) else {
        return E_INVALIDARG;
    };
    let mut inner = r.inner.lock().unwrap_or_else(|e| e.into_inner());
    inner.status = hr;
    r.pub_hdr.hr_status_result.store(hr, Ordering::Release);
    S_OK
}

unsafe extern "win64" fn async_res_get_object(this: usize, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(r) = async_res_ref(this) else {
        return E_INVALIDARG;
    };
    let obj = {
        let inner = r.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.object == 0 {
            // Per Microsoft Learn IMFAsyncResult::GetObject: returns E_POINTER when no object is associated.
            return E_POINTER;
        }
        com_call_add_ref(inner.object as *mut c_void);
        inner.object
    };
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn async_res_get_state_no_add_ref(this: usize) -> *mut c_void {
    let Some(r) = async_res_ref(this) else {
        return std::ptr::null_mut();
    };
    r.inner.lock().unwrap_or_else(|e| e.into_inner()).state as *mut c_void
}

fn async_result_vtable() -> &'static [usize; 8] {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            async_res_qi as *const () as usize,
            async_res_add_ref as *const () as usize,
            async_res_release as *const () as usize,
            async_res_get_state as *const () as usize,
            async_res_get_status as *const () as usize,
            async_res_set_status as *const () as usize,
            async_res_get_object as *const () as usize,
            async_res_get_state_no_add_ref as *const () as usize,
        ])
    })
}

/// Internal helper: bind an `IUnknown*` (takes an AddRef) onto one of our `AsyncResultObj`s.
pub(super) unsafe fn async_result_set_object(async_res: *mut c_void, obj: *mut c_void) -> bool {
    if async_res.is_null() {
        return false;
    }
    let vt = std::ptr::read_unaligned(async_res as *const *const usize);
    if vt != async_result_vtable().as_ptr() {
        return false;
    }
    if !obj.is_null() {
        com_call_add_ref(obj);
    }
    let old = {
        let r = &*(async_res as *const AsyncResultObj);
        let mut inner = r.inner.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut inner.object, obj as usize)
    };
    if old != 0 {
        com_call_release(old as *mut c_void);
    }
    true
}

/// Extracted completion target for any `IMFAsyncResult*` (both our `AsyncResultObj`
/// and foreign guest `MFASYNCRESULT` implementations).
struct AsyncTarget {
    /// AddRef'd `IMFAsyncCallback*` (0 if none).
    callback: usize,
    /// Optional Win32 event handle from `MFASYNCRESULT::hEvent` (0 if none).
    h_event: usize,
}

/// Read `(pCallback [AddRef'd], hEvent)` from either our `AsyncResultObj` or a custom
/// guest `MFASYNCRESULT` struct using fault-safe reads.
unsafe fn extract_async_target(async_res: *mut c_void) -> Option<AsyncTarget> {
    if async_res.is_null() {
        return None;
    }
    let mut vt_bytes = [0u8; 8];
    if !crate::crash::safe_read(async_res as usize as u64, &mut vt_bytes) {
        return None;
    }
    let vt = usize::from_ne_bytes(vt_bytes) as *const usize;
    if vt == async_result_vtable().as_ptr() {
        let r = &*(async_res as *const AsyncResultObj);
        let inner = r.inner.lock().unwrap_or_else(|e| e.into_inner());
        let cb = inner.callback;
        if cb != 0 {
            com_call_add_ref(cb as *mut c_void);
        }
        let h_event = r.pub_hdr.h_event.load(Ordering::Acquire);
        if cb == 0 && h_event == 0 {
            return None;
        }
        return Some(AsyncTarget {
            callback: cb,
            h_event,
        });
    }

    // Foreign guest MFASYNCRESULT layout: pCallback at +0x28, hEvent at +0x38.
    let mut hdr_bytes = [0u8; 64];
    if !crate::crash::safe_read(async_res as usize as u64, &mut hdr_bytes) {
        return None;
    }
    let cb = usize::from_le_bytes(hdr_bytes[0x28..0x30].try_into().ok()?);
    let h_event = usize::from_le_bytes(hdr_bytes[0x38..0x40].try_into().ok()?);
    if cb == 0 && h_event == 0 {
        return None;
    }
    if cb != 0 {
        com_call_add_ref(cb as *mut c_void);
    }
    Some(AsyncTarget {
        callback: cb,
        h_event,
    })
}

pub(super) unsafe fn create_async_result(
    punk_object: *mut c_void,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
    pp_async_result: *mut *mut c_void,
) -> HRESULT {
    if pp_async_result.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_async_result);
    if !punk_object.is_null() {
        com_call_add_ref(punk_object);
    }
    if !p_callback.is_null() {
        com_call_add_ref(p_callback);
    }
    if !punk_state.is_null() {
        com_call_add_ref(punk_state);
    }
    let obj = Box::new(AsyncResultObj {
        pub_hdr: MfAsyncResultHeader {
            vtbl: async_result_vtable().as_ptr(),
            overlapped: [0u8; 32],
            p_callback: p_callback as usize,
            hr_status_result: AtomicI32::new(S_OK),
            dw_bytes_transferred: 0,
            h_event: AtomicUsize::new(0),
        },
        refs: AtomicU32::new(1),
        inner: Mutex::new(AsyncResultInner {
            status: S_OK,
            object: punk_object as usize,
            callback: p_callback as usize,
            state: punk_state as usize,
        }),
    });
    std::ptr::write_unaligned(pp_async_result, Box::into_raw(obj) as *mut c_void);
    S_OK
}

/// Direct callback/event execution performed on the work-queue worker thread.
unsafe fn invoke_callback_direct(p_async_result: *mut c_void) -> HRESULT {
    if p_async_result.is_null() {
        return E_POINTER;
    }
    let Some(target) = extract_async_target(p_async_result) else {
        return E_INVALIDARG;
    };
    let mut hr = S_OK;
    if target.callback != 0 {
        // IMFAsyncCallback::Invoke is vtable slot 4.
        hr = com_call_slot(target.callback as *mut c_void, 4, p_async_result as u64, 0, 0);
        com_call_release(target.callback as *mut c_void);
    }
    if target.h_event != 0 {
        let _ = crate::kernel32::threads::SetEvent(target.h_event as HANDLE);
    }
    hr
}

/// Exported `MFInvokeCallback(IMFAsyncResult *pAsyncResult)`:
/// Per Microsoft Learn, dispatches the callback asynchronously on the work queue requested
/// by `IMFAsyncCallback::GetParameters` (defaulting to `MFASYNC_CALLBACK_QUEUE_STANDARD`),
/// or signals `MFASYNCRESULT::hEvent` when no callback is present.
pub(super) unsafe fn invoke_callback(p_async_result: *mut c_void) -> HRESULT {
    if p_async_result.is_null() {
        return E_POINTER;
    }
    let Some(target) = extract_async_target(p_async_result) else {
        return E_INVALIDARG;
    };
    if target.callback != 0 {
        let queue_id = callback_preferred_queue(target.callback as *mut c_void);
        com_call_release(target.callback as *mut c_void);
        put_work_item_ex(queue_id, p_async_result)
    } else if target.h_event != 0 {
        let _ = crate::kernel32::threads::SetEvent(target.h_event as HANDLE);
        S_OK
    } else {
        E_INVALIDARG
    }
}

// ============================================================================
// Media Foundation Work Queues
// ============================================================================

const MULTITHREADED_MAX_WORKERS: usize = 8;

fn spawn_mf_worker(body: Box<dyn FnOnce() -> u32 + Send>) -> bool {
    crate::thread::spawn(body, 256 * 1024, false, false).is_ok()
}

struct WorkQueueInner {
    items: VecDeque<usize>, // AddRef'd IMFAsyncResult*
    closed: bool,
    /// Workers whose OS thread creation succeeded and have not yet exited.
    live_workers: usize,
    /// Workers whose OS thread creation is currently in flight.
    spawning_workers: usize,
    idle_workers: usize,
    max_workers: usize,
}

struct WorkQueue {
    inner: Mutex<WorkQueueInner>,
    cv: Condvar,
    /// Signaled whenever an in-flight initial worker creation completes or the queue closes.
    spawn_cv: Condvar,
}

impl WorkQueue {
    fn new(max_workers: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(WorkQueueInner {
                items: VecDeque::new(),
                closed: false,
                live_workers: 0,
                spawning_workers: 0,
                idle_workers: 0,
                max_workers: max_workers.max(1),
            }),
            cv: Condvar::new(),
            spawn_cv: Condvar::new(),
        })
    }

    fn make_worker_body(self: &Arc<Self>) -> Box<dyn FnOnce() -> u32 + Send> {
        let q = Arc::clone(self);
        Box::new(move || {
            loop {
                let next = {
                    let mut st = q.inner.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        if let Some(item) = st.items.pop_front() {
                            break Some(item);
                        }
                        if st.closed && st.spawning_workers == 0 {
                            st.live_workers = st.live_workers.saturating_sub(1);
                            break None;
                        }
                        st.idle_workers += 1;
                        st = q.cv.wait(st).unwrap_or_else(|e| e.into_inner());
                        st.idle_workers = st.idle_workers.saturating_sub(1);
                    }
                };
                let Some(item) = next else {
                    break;
                };
                unsafe {
                    let _ = invoke_callback_direct(item as *mut c_void);
                    com_call_release(item as *mut c_void);
                }
            }
            0
        })
    }

    fn enqueue(self: &Arc<Self>, async_res: usize) -> HRESULT {
        self.enqueue_with(async_res, spawn_mf_worker)
    }

    fn enqueue_with<F>(self: &Arc<Self>, async_res: usize, spawner: F) -> HRESULT
    where
        F: FnOnce(Box<dyn FnOnce() -> u32 + Send>) -> bool,
    {
        enum Action {
            SpawnInitial,
            Accepted { spawn_extra: bool },
        }

        let action = {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if st.closed {
                    return MF_E_INVALID_WORKQUEUE;
                }
                if st.live_workers == 0 {
                    if st.spawning_workers > 0 {
                        // Never accept work on the assumption that an in-flight initial worker
                        // spawn will succeed; wait until it either comes online, fails, or closes.
                        st = self.spawn_cv.wait(st).unwrap_or_else(|e| e.into_inner());
                        continue;
                    }
                    st.spawning_workers += 1;
                    break Action::SpawnInitial;
                }
                // At least one confirmed live worker exists to drain `st.items`.
                st.items.push_back(async_res);
                let total_workers = st.live_workers + st.spawning_workers;
                let spawn_extra =
                    st.items.len() > st.idle_workers && total_workers < st.max_workers;
                if spawn_extra {
                    st.spawning_workers += 1;
                }
                self.cv.notify_one();
                break Action::Accepted { spawn_extra };
            }
        };

        match action {
            Action::SpawnInitial => {
                let ok = spawner(self.make_worker_body());
                let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                st.spawning_workers = st.spawning_workers.saturating_sub(1);
                if !ok {
                    if st.closed && st.spawning_workers == 0 {
                        self.cv.notify_all();
                    }
                    self.spawn_cv.notify_all();
                    return E_FAIL;
                }
                st.live_workers += 1;
                self.spawn_cv.notify_all();
                if st.closed {
                    if st.spawning_workers == 0 {
                        self.cv.notify_all();
                    }
                    return MF_E_INVALID_WORKQUEUE;
                }
                st.items.push_back(async_res);
                self.cv.notify_one();
                S_OK
            }
            Action::Accepted { spawn_extra } => {
                if spawn_extra {
                    let ok = spawner(self.make_worker_body());
                    let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    st.spawning_workers = st.spawning_workers.saturating_sub(1);
                    if ok {
                        st.live_workers += 1;
                        if !st.items.is_empty() {
                            self.cv.notify_one();
                        }
                    }
                    if st.closed && st.spawning_workers == 0 {
                        self.cv.notify_all();
                    }
                }
                S_OK
            }
        }
    }

    fn close(&self) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.closed = true;
        self.cv.notify_all();
        self.spawn_cv.notify_all();
    }
}

struct WorkQueueRegistry {
    standard: HashMap<u32, Arc<WorkQueue>>,
    custom: HashMap<u32, (u32, Arc<WorkQueue>)>, // id -> (lock_count, queue)
    next_custom_id: u32,
}

impl WorkQueueRegistry {
    fn new() -> Self {
        Self {
            standard: HashMap::new(),
            custom: HashMap::new(),
            // Private/custom work queue IDs sit in the upper 16 bits (MFASYNC_CALLBACK_QUEUE_PRIVATE_MASK).
            next_custom_id: 0x0001_0001,
        }
    }
}

fn work_queues() -> &'static Mutex<WorkQueueRegistry> {
    static REG: OnceLock<Mutex<WorkQueueRegistry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(WorkQueueRegistry::new()))
}

fn is_standard_queue(dw_queue: u32) -> bool {
    matches!(
        dw_queue,
        MFASYNC_CALLBACK_QUEUE_STANDARD
            | MFASYNC_CALLBACK_QUEUE_RT
            | MFASYNC_CALLBACK_QUEUE_IO
            | MFASYNC_CALLBACK_QUEUE_TIMER
            | MFASYNC_CALLBACK_QUEUE_MULTITHREADED
            | MFASYNC_CALLBACK_QUEUE_LONG_FUNCTION
    )
}

fn standard_queue_concurrency(dw_queue: u32) -> usize {
    match dw_queue {
        MFASYNC_CALLBACK_QUEUE_MULTITHREADED | MFASYNC_CALLBACK_QUEUE_LONG_FUNCTION => {
            MULTITHREADED_MAX_WORKERS
        }
        _ => 1,
    }
}

fn lookup_queue(dw_queue: u32) -> Option<Arc<WorkQueue>> {
    let mut reg = work_queues().lock().unwrap_or_else(|e| e.into_inner());
    if is_standard_queue(dw_queue) {
        let concurrency = standard_queue_concurrency(dw_queue);
        return Some(Arc::clone(
            reg.standard
                .entry(dw_queue)
                .or_insert_with(|| WorkQueue::new(concurrency)),
        ));
    }
    reg.custom.get(&dw_queue).map(|(_, q)| Arc::clone(q))
}

pub(super) unsafe fn allocate_work_queue(pdw_work_queue: *mut u32) -> HRESULT {
    if pdw_work_queue.is_null() {
        return E_POINTER;
    }
    let mut reg = work_queues().lock().unwrap_or_else(|e| e.into_inner());
    let id = reg.next_custom_id;
    reg.next_custom_id = reg.next_custom_id.wrapping_add(1).max(0x0001_0001);
    reg.custom.insert(id, (1, WorkQueue::new(1)));
    std::ptr::write_unaligned(pdw_work_queue, id);
    S_OK
}

pub(super) fn unlock_work_queue(dw_work_queue: u32) -> HRESULT {
    if is_standard_queue(dw_work_queue) {
        return S_OK;
    }
    let to_close = {
        let mut reg = work_queues().lock().unwrap_or_else(|e| e.into_inner());
        let Some((refs, _)) = reg.custom.get_mut(&dw_work_queue) else {
            return MF_E_INVALID_WORKQUEUE;
        };
        if *refs > 1 {
            *refs -= 1;
            None
        } else {
            reg.custom.remove(&dw_work_queue).map(|(_, q)| q)
        }
    };
    if let Some(q) = to_close {
        q.close();
    }
    S_OK
}

/// Query `IMFAsyncCallback::GetParameters` (slot 3) to honor a callback's preferred work queue,
/// falling back to `MFASYNC_CALLBACK_QUEUE_STANDARD` if `E_NOTIMPL` or unset.
pub(super) unsafe fn callback_preferred_queue(p_callback: *mut c_void) -> u32 {
    if p_callback.is_null() {
        return MFASYNC_CALLBACK_QUEUE_STANDARD;
    }
    let mut flags = 0u32;
    let mut queue = 0u32;
    let hr = com_call_slot(
        p_callback,
        3,
        (&mut flags as *mut u32) as u64,
        (&mut queue as *mut u32) as u64,
        0,
    );
    if hr >= 0 && queue != 0 && lookup_queue(queue).is_some() {
        queue
    } else {
        MFASYNC_CALLBACK_QUEUE_STANDARD
    }
}

pub(super) unsafe fn put_work_item_ex(dw_queue: u32, p_result: *mut c_void) -> HRESULT {
    if p_result.is_null() {
        return E_INVALIDARG;
    }
    let Some(q) = lookup_queue(dw_queue) else {
        return MF_E_INVALID_WORKQUEUE;
    };
    // Ensure the async result carries a callback or completion event before scheduling it.
    let Some(target) = extract_async_target(p_result) else {
        return E_INVALIDARG;
    };
    if target.callback != 0 {
        com_call_release(target.callback as *mut c_void);
    }

    com_call_add_ref(p_result);
    let hr = q.enqueue(p_result as usize);
    if hr < 0 {
        com_call_release(p_result);
    }
    hr
}

pub(super) unsafe fn put_work_item(
    dw_queue: u32,
    p_callback: *mut c_void,
    p_state: *mut c_void,
) -> HRESULT {
    if p_callback.is_null() {
        return E_INVALIDARG;
    }
    if lookup_queue(dw_queue).is_none() {
        return MF_E_INVALID_WORKQUEUE;
    }
    let mut async_res: *mut c_void = std::ptr::null_mut();
    let hr = create_async_result(std::ptr::null_mut(), p_callback, p_state, &mut async_res);
    if hr < 0 {
        return hr;
    }
    let hr = put_work_item_ex(dw_queue, async_res);
    com_call_release(async_res);
    hr
}

#[cfg(test)]
pub(super) fn test_concurrent_initial_spawn_failure(
    cb1: usize,
    cb2: usize,
    t2_succeeds: bool,
) -> (HRESULT, HRESULT, usize) {
    let q = WorkQueue::new(1);
    let q1 = Arc::clone(&q);
    let q2 = Arc::clone(&q);
    let entered_spawn = Arc::new((Mutex::new(false), Condvar::new()));
    let release_spawn = Arc::new((Mutex::new(false), Condvar::new()));
    let entered1 = Arc::clone(&entered_spawn);
    let release1 = Arc::clone(&release_spawn);

    let t1 = std::thread::spawn(move || {
        let mut ar: *mut c_void = std::ptr::null_mut();
        unsafe {
            assert_eq!(
                create_async_result(
                    std::ptr::null_mut(),
                    cb1 as *mut c_void,
                    std::ptr::null_mut(),
                    &mut ar,
                ),
                S_OK
            );
        }
        let hr = q1.enqueue_with(ar as usize, |_body| {
            {
                let (m, cv) = &*entered1;
                *m.lock().unwrap() = true;
                cv.notify_all();
            }
            {
                let (m, cv) = &*release1;
                let mut g = m.lock().unwrap();
                while !*g {
                    g = cv.wait(g).unwrap();
                }
            }
            false
        });
        if hr < 0 {
            unsafe { com_call_release(ar) };
        }
        hr
    });

    // Wait until t1 is inside its initial worker spawn attempt.
    {
        let (m, cv) = &*entered_spawn;
        let mut g = m.lock().unwrap();
        while !*g {
            g = cv.wait(g).unwrap();
        }
    }

    // Start t2 concurrently while t1's initial spawn is still in flight.
    let t2 = std::thread::spawn(move || {
        let mut ar: *mut c_void = std::ptr::null_mut();
        unsafe {
            assert_eq!(
                create_async_result(
                    std::ptr::null_mut(),
                    cb2 as *mut c_void,
                    std::ptr::null_mut(),
                    &mut ar,
                ),
                S_OK
            );
        }
        let hr = q2.enqueue_with(ar as usize, move |body| {
            if t2_succeeds {
                spawn_mf_worker(body)
            } else {
                false
            }
        });
        if hr < 0 {
            unsafe { com_call_release(ar) };
        }
        hr
    });

    // Give t2 time to enter `enqueue_with` and block on `spawn_cv` before failing t1's spawn.
    std::thread::sleep(std::time::Duration::from_millis(20));
    {
        let (m, cv) = &*release_spawn;
        *m.lock().unwrap() = true;
        cv.notify_all();
    }

    let hr1 = t1.join().unwrap();
    let hr2 = t2.join().unwrap();
    let queued_after = q.inner.lock().unwrap().items.len();
    q.close();
    (hr1, hr2, queued_after)
}
