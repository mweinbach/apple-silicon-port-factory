//! `IMFAsyncResult`, `MFCreateAsyncResult`, `MFInvokeCallback`, and Media Foundation
//! work queues (`MFAllocateWorkQueue`, `MFUnlockWorkQueue`, `MFPutWorkItem`, `MFPutWorkItemEx`).

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_release, com_call_slot, read_guid, register_vtable,
    warn_qi_failed_once, write_null_out, Guid, IID_IUnknown,
};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, HRESULT, S_OK};

use super::{
    IID_IMFAsyncResult, MFASYNC_CALLBACK_QUEUE_IO, MFASYNC_CALLBACK_QUEUE_LONG_FUNCTION,
    MFASYNC_CALLBACK_QUEUE_MULTITHREADED, MFASYNC_CALLBACK_QUEUE_RT,
    MFASYNC_CALLBACK_QUEUE_STANDARD, MFASYNC_CALLBACK_QUEUE_TIMER, MF_E_INVALID_WORKQUEUE,
};

// ============================================================================
// IMFAsyncResult (slots 0..8)
// ============================================================================

struct AsyncResultInner {
    status: HRESULT,
    object: usize,   // AddRef'd IUnknown* (0 if none)
    callback: usize, // AddRef'd IMFAsyncCallback* (0 if none)
    state: usize,    // AddRef'd IUnknown* (0 if none)
}

#[repr(C)]
struct AsyncResultObj {
    vtbl: *const usize,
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
    r.inner.lock().unwrap_or_else(|e| e.into_inner()).status = hr;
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

/// Internal helper: extract an AddRef'd `IMFAsyncCallback*` from one of our `AsyncResultObj`s.
unsafe fn async_result_get_callback(async_res: *mut c_void) -> Option<usize> {
    if async_res.is_null() {
        return None;
    }
    let vt = std::ptr::read_unaligned(async_res as *const *const usize);
    if vt != async_result_vtable().as_ptr() {
        return None;
    }
    let r = &*(async_res as *const AsyncResultObj);
    let inner = r.inner.lock().unwrap_or_else(|e| e.into_inner());
    if inner.callback != 0 {
        com_call_add_ref(inner.callback as *mut c_void);
        Some(inner.callback)
    } else {
        None
    }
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
        vtbl: async_result_vtable().as_ptr(),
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

pub(super) unsafe fn invoke_callback(p_async_result: *mut c_void) -> HRESULT {
    if p_async_result.is_null() {
        return E_POINTER;
    }
    let Some(cb) = async_result_get_callback(p_async_result) else {
        return E_INVALIDARG;
    };
    // IMFAsyncCallback::Invoke is vtable slot 4.
    let hr = com_call_slot(cb as *mut c_void, 4, p_async_result as u64, 0, 0);
    com_call_release(cb as *mut c_void);
    hr
}

// ============================================================================
// Media Foundation Work Queues
// ============================================================================

const MULTITHREADED_MAX_WORKERS: usize = 8;

struct WorkQueueInner {
    items: VecDeque<usize>, // AddRef'd IMFAsyncResult*
    closed: bool,
    active_workers: usize,
    idle_workers: usize,
    max_workers: usize,
}

struct WorkQueue {
    inner: Mutex<WorkQueueInner>,
    cv: Condvar,
}

impl WorkQueue {
    fn new(max_workers: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(WorkQueueInner {
                items: VecDeque::new(),
                closed: false,
                active_workers: 0,
                idle_workers: 0,
                max_workers: max_workers.max(1),
            }),
            cv: Condvar::new(),
        })
    }

    fn enqueue(self: &Arc<Self>, async_res: usize) -> HRESULT {
        let need_spawn = {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if st.closed {
                return MF_E_INVALID_WORKQUEUE;
            }
            st.items.push_back(async_res);
            let spawn = st.items.len() > st.idle_workers && st.active_workers < st.max_workers;
            if spawn {
                st.active_workers += 1;
            }
            self.cv.notify_one();
            spawn
        };

        if need_spawn {
            let q = Arc::clone(self);
            let body: Box<dyn FnOnce() -> u32 + Send> = Box::new(move || {
                loop {
                    let next = {
                        let mut st = q.inner.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(item) = st.items.pop_front() {
                                break Some(item);
                            }
                            if st.closed {
                                st.active_workers = st.active_workers.saturating_sub(1);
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
                        let _ = invoke_callback(item as *mut c_void);
                        com_call_release(item as *mut c_void);
                    }
                }
                0
            });
            if crate::thread::spawn(body, 256 * 1024, false, false).is_err() {
                // Roll back the queued item only when zero workers remain to service it.
                // Caller retains ownership of `async_res` and releases it on error.
                let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                st.active_workers = st.active_workers.saturating_sub(1);
                if st.active_workers == 0 {
                    if let Some(pos) = st.items.iter().rposition(|&x| x == async_res) {
                        st.items.remove(pos);
                    }
                    return E_FAIL;
                }
            }
        }
        S_OK
    }

    fn close(&self) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.closed = true;
        self.cv.notify_all();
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
    // Ensure the async result carries a callback before scheduling it.
    let Some(cb) = async_result_get_callback(p_result) else {
        return E_INVALIDARG;
    };
    com_call_release(cb as *mut c_void);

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
