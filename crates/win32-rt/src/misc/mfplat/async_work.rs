//! `IMFAsyncResult`, `MFCreateAsyncResult`, `MFInvokeCallback`, Media Foundation
//! work queues (`MFAllocateWorkQueue`, `MFAllocateSerialWorkQueue`, `MFLockWorkQueue`,
//! `MFUnlockWorkQueue`, `MFPutWorkItem[2]`, `MFPutWorkItemEx[2]`), and scheduled
//! timer work items (`MFScheduleWorkItem[Ex]`, `MFCancelWorkItem`, `MFGetTimerPeriodicity`).
//!
//! Serial work queue FIFO chaining and scheduled timer cancellation are based on
//! Wine 11.23 and 12.0-rc2 `dlls/rtworkq/queue.c` and `dlls/mfplat/queue.c`,
//! Copyright 2019-2020 Nikolay Sivov for CodeWeavers, LGPL-2.1-or-later.

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::com::{
    com_call_add_ref, com_call_release, com_call_slot, read_guid, register_vtable,
    warn_qi_failed_once, write_null_out, ComPtr, Guid, IID_IUnknown,
};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, HANDLE, HRESULT, S_OK};

use super::{
    IID_IMFAsyncResult, MFASYNC_CALLBACK_QUEUE_IO, MFASYNC_CALLBACK_QUEUE_LONG_FUNCTION,
    MFASYNC_CALLBACK_QUEUE_MULTITHREADED, MFASYNC_CALLBACK_QUEUE_RT,
    MFASYNC_CALLBACK_QUEUE_STANDARD, MFASYNC_CALLBACK_QUEUE_TIMER, MF_E_INVALID_WORKQUEUE,
    MF_E_NOT_FOUND,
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
    overlapped: std::cell::UnsafeCell<[u8; 32]>,
    p_callback: usize,
    hr_status_result: AtomicI32,
    dw_bytes_transferred: AtomicU32,
    h_event: AtomicUsize,
}

const _: () = assert!(std::mem::size_of::<MfAsyncResultHeader>() == 64);

#[repr(C)]
struct AsyncResultObj {
    /// Exact public `MFASYNCRESULT` prefix so callers casting `IMFAsyncResult*` to
    /// `MFASYNCRESULT*` observe the documented Windows offsets.
    pub_hdr: MfAsyncResultHeader,
    refs: AtomicU32,
    callback: Option<ComPtr>,
    state: Option<ComPtr>,
    // Only the object can be rebound. An Arc pins it while GetObject calls
    // guest AddRef without holding the mutex across an external call.
    inner: Mutex<Option<Arc<ComPtr>>>,
    extension: OnceLock<Box<dyn std::any::Any + Send + Sync>>,
    // Released after all COM references and operation state.
    _platform_lock: crate::misc::rtworkq::AsyncResultLock,
}

impl Drop for AsyncResultObj {
    fn drop(&mut self) {
        // Guest releases run before closing the event, with no mutex held.
        drop(self.inner.get_mut().unwrap_or_else(|e| e.into_inner()).take());
        drop(self.callback.take());
        drop(self.state.take());
        let event = self.pub_hdr.h_event.swap(0, Ordering::AcqRel) as HANDLE;
        // hEvent is guest-writable. Don't consume a file, thread, or
        // other unrelated object if an invalid result was supplied.
        if !event.is_null() && crate::handles::get_as::<crate::handles::Event>(event).is_some() {
            unsafe { crate::kernel32::threads::CloseHandle(event) };
        }
    }
}

/// Private Begin/End operation state lives exactly as long as the result.
/// The caller holds a reference to the result for the lifetime of the borrow.
pub(in crate::misc) unsafe fn async_extension<'a>(
    result: *mut c_void,
) -> Option<&'a OnceLock<Box<dyn std::any::Any + Send + Sync>>> {
    let obj = result.cast::<AsyncResultObj>();
    if obj.is_null() || !obj.is_aligned() || !is_live_native_result(result)
        || result.cast::<*const usize>().read_unaligned() != async_result_vtable().as_ptr()
    {
        return None;
    }
    Some(&(*obj).extension)
}

#[inline]
unsafe fn async_res_ref<'a>(this: usize) -> Option<&'a AsyncResultObj> {
    if this == 0 || !(this as *const AsyncResultObj).is_aligned() {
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
        live_overlapped_results().lock().unwrap_or_else(|e| e.into_inner())
            .remove(&(this + OVERLAPPED_OFFSET));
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
    let Some(state) = &r.state else {
        return E_POINTER;
    };
    com_call_add_ref(state.as_ptr());
    out.write_unaligned(state.as_ptr());
    S_OK
}

unsafe extern "win64" fn async_res_get_status(this: usize) -> HRESULT {
    let Some(r) = async_res_ref(this) else {
        return E_INVALIDARG;
    };
    r.pub_hdr.hr_status_result.load(Ordering::Acquire)
}

unsafe extern "win64" fn async_res_set_status(this: usize, hr: HRESULT) -> HRESULT {
    let Some(r) = async_res_ref(this) else {
        return E_INVALIDARG;
    };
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
    let object = r.inner.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some(object) = object else {
        return E_POINTER;
    };
    com_call_add_ref(object.as_ptr());
    out.write_unaligned(object.as_ptr());
    S_OK
}

unsafe extern "win64" fn async_res_get_state_no_add_ref(this: usize) -> *mut c_void {
    let Some(r) = async_res_ref(this) else {
        return std::ptr::null_mut();
    };
    r.state.as_ref().map_or(std::ptr::null_mut(), ComPtr::as_ptr)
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
    if async_extension(async_res).is_none() {
        return false;
    }
    let object = ComPtr::retain(obj).map(Arc::new);
    let old = {
        let r = &*async_res.cast::<AsyncResultObj>();
        let mut stored = r.inner.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *stored, object)
    };
    drop(old);
    true
}

/// A queued callback and any event are pinned before guest code can close
/// a handle or release the last external reference. Dispatch never relies
/// on the handle still referring to the same object.
struct AsyncTarget {
    callback: Option<ComPtr>,
    event: Option<Arc<crate::handles::Event>>,
}

impl AsyncTarget {
    unsafe fn acquire(callback: usize, event: usize) -> Result<Self, HRESULT> {
        let event = if event == 0 {
            None
        } else {
            let object = crate::handles::get_as::<crate::handles::Event>(event as HANDLE);
            if callback == 0 && object.is_none() {
                return Err(super::E_HANDLE);
            }
            object
        };
        if callback == 0 && event.is_none() {
            return Err(E_INVALIDARG);
        }
        Ok(Self { callback: ComPtr::retain(callback as *mut c_void), event })
    }

    unsafe fn invoke(self, delivered: *mut c_void) -> HRESULT {
        let mut hr = S_OK;
        if let Some(callback) = self.callback {
            hr = com_call_slot(callback.as_ptr(), 4, delivered as u64, 0, 0);
        }
        if let Some(event) = self.event {
            event.set();
        }
        hr
    }
}

/// Read the MFASYNCRESULT targets using unaligned-safe access. The caller
/// holds a reference to the result for the duration of this call.
unsafe fn extract_async_target(async_res: *mut c_void) -> Result<AsyncTarget, HRESULT> {
    if async_res.is_null() {
        return Err(E_INVALIDARG);
    }
    let mut vt_bytes = [0u8; 8];
    if !crate::crash::safe_read(async_res as usize as u64, &mut vt_bytes) {
        return Err(E_INVALIDARG);
    }
    let vt = usize::from_ne_bytes(vt_bytes) as *const usize;
    if vt == async_result_vtable().as_ptr() {
        if !async_res.cast::<AsyncResultObj>().is_aligned() || !is_live_native_result(async_res) {
            return Err(E_INVALIDARG);
        }
        let r = &*async_res.cast::<AsyncResultObj>();
        let callback = r.callback.as_ref().map_or(0, ComPtr::as_usize);
        // Wine 12.0-rc2 dlls/mfplat/tests/mfplat.c, test_MFInvokeCallback:
        // a native result with a callback owns hEvent but doesn't signal it.
        let event = if callback == 0 {
            r.pub_hdr.h_event.load(Ordering::Acquire)
        } else {
            0
        };
        return AsyncTarget::acquire(callback, event);
    }

    // Preserve the runtime's completion notification for foreign guest
    // MFASYNCRESULT implementations that supply both fields.
    let mut hdr = [0u8; 64];
    if !crate::crash::safe_read(async_res as usize as u64, &mut hdr) {
        return Err(E_INVALIDARG);
    }
    let callback = usize::from_le_bytes(hdr[0x28..0x30].try_into().unwrap());
    let event = usize::from_le_bytes(hdr[0x38..0x40].try_into().unwrap());
    AsyncTarget::acquire(callback, event)
}

pub(in crate::misc) unsafe fn validate_target(result: *mut c_void) -> Result<(), HRESULT> {
    extract_async_target(result).map(drop)
}

pub(super) unsafe fn create_async_result(
    punk_object: *mut c_void,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
    pp_async_result: *mut *mut c_void,
) -> HRESULT {
    if pp_async_result.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_async_result);
    let platform_lock = match crate::misc::rtworkq::AsyncResultLock::acquire() {
        Ok(lock) => lock,
        Err(hr) => return hr,
    };
    let obj = Box::new(AsyncResultObj {
        pub_hdr: MfAsyncResultHeader {
            vtbl: async_result_vtable().as_ptr(),
            overlapped: std::cell::UnsafeCell::new([0u8; 32]),
            p_callback: p_callback as usize,
            hr_status_result: AtomicI32::new(S_OK),
            dw_bytes_transferred: AtomicU32::new(0),
            h_event: AtomicUsize::new(0),
        },
        refs: AtomicU32::new(1),
        callback: ComPtr::retain(p_callback),
        state: ComPtr::retain(punk_state),
        inner: Mutex::new(ComPtr::retain(punk_object).map(Arc::new)),
        extension: OnceLock::new(),
        _platform_lock: platform_lock,
    });
    {
        let mut live = live_overlapped_results().lock().unwrap_or_else(|e| e.into_inner());
        if live.try_reserve(1).is_err() {
            return crate::types::E_OUTOFMEMORY;
        }
        live.insert(std::ptr::addr_of!(obj.pub_hdr.overlapped) as usize);
    }
    std::ptr::write_unaligned(pp_async_result, Box::into_raw(obj) as *mut c_void);
    S_OK
}

// An ordinary OVERLAPPED need not be embedded in an MFASYNCRESULT. Index
// only results we allocated, keyed by the address of the public overlapped
// field. Never dereference adjacent bytes supplied by an arbitrary I/O
// caller in order to discover whether it supplied a result object.
fn live_overlapped_results() -> &'static Mutex<std::collections::HashSet<usize>> {
    static LIVE: OnceLock<Mutex<std::collections::HashSet<usize>>> = OnceLock::new();
    LIVE.get_or_init(Default::default)
}

fn is_live_native_result(result: *mut c_void) -> bool {
    let Some(address) = (result as usize).checked_add(OVERLAPPED_OFFSET) else {
        return false;
    };
    live_overlapped_results().lock().unwrap_or_else(|e| e.into_inner()).contains(&address)
}

const OVERLAPPED_OFFSET: usize = std::mem::offset_of!(MfAsyncResultHeader, overlapped);
const _: () = assert!(OVERLAPPED_OFFSET == 8);
const _: () = assert!(std::mem::offset_of!(MfAsyncResultHeader, hr_status_result) == 0x30);
const _: () = assert!(std::mem::offset_of!(MfAsyncResultHeader, dw_bytes_transferred) == 0x34);

// A completion capture runs before the kernel publishes OVERLAPPED.Internal.
// Hold the live table only across native atomic operations. Final Release
// removes the address under this same mutex before freeing the allocation.
// No guest vtable calls or queue operations are permitted in this section.
pub(in crate::misc) fn capture_io_result(
    overlapped: usize,
    hr: HRESULT,
    bytes: u32,
) -> Option<ComPtr> {
    let live = live_overlapped_results().lock().unwrap_or_else(|e| e.into_inner());
    if !live.contains(&overlapped) {
        return None;
    }
    let ptr = overlapped.checked_sub(OVERLAPPED_OFFSET)? as *mut AsyncResultObj;
    let obj = unsafe { &*ptr };
    if obj.pub_hdr.vtbl != async_result_vtable().as_ptr() {
        return None;
    }
    obj.refs
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |refs| {
            if refs == 0 { None } else { refs.checked_add(1) }
        })
        .ok()?;
    obj.pub_hdr.dw_bytes_transferred.store(bytes, Ordering::Relaxed);
    obj.pub_hdr.hr_status_result.store(hr, Ordering::Release);
    unsafe { ComPtr::from_raw(ptr.cast()) }
}

// The capture already owns an AddRef. Submit it directly so neither
// GetParameters nor a guest AddRef runs on the I/O completion thread.
pub(in crate::misc) fn dispatch_io_result(
    queue: u32,
    generation: u64,
    result: ComPtr,
    on_done: Box<dyn FnOnce() + Send>,
) -> HRESULT {
    let Some(q) = lookup_queue(queue) else {
        return MF_E_INVALID_WORKQUEUE;
    };
    if crate::misc::rtworkq::active_generation() != Some(generation) {
        return super::MF_E_SHUTDOWN;
    }
    q.enqueue_item(QueuedWorkItem {
        queue_id: queue,
        result,
        target: None,
        reply: None,
        submitted: Instant::now(),
        priority: 0,
        on_start: None,
        on_done: Some(on_done),
    })
}

/// Exported `MFInvokeCallback(IMFAsyncResult *pAsyncResult)`:
/// Per Microsoft Learn, dispatches the callback asynchronously on the work queue requested
/// by `IMFAsyncCallback::GetParameters` (defaulting to `MFASYNC_CALLBACK_QUEUE_STANDARD`),
/// or signals `MFASYNCRESULT::hEvent` when no callback is present.
pub(super) unsafe fn invoke_callback(p_async_result: *mut c_void) -> HRESULT {
    invoke_at_priority(p_async_result, 0, None)
}

pub(in crate::misc) unsafe fn invoke_at_priority(
    p_async_result: *mut c_void,
    priority: i32,
    generation: Option<u64>,
) -> HRESULT {
    // Direct MF calls can also be used before startup. Once there is an
    // active session, capture it before guest AddRef and GetParameters.
    let current = crate::misc::rtworkq::active_generation();
    if generation.is_some() && generation != current {
        return super::MF_E_SHUTDOWN;
    }
    let generation = current;
    if p_async_result.is_null() {
        return E_POINTER;
    }
    // An acknowledgement must bypass the queue it unblocks.
    if let Some(gate) = reply_gate(p_async_result) {
        return gate.signal(REPLY_RECEIVED);
    }
    let target = match extract_async_target(p_async_result) {
        Ok(target) => target,
        Err(hr) => return hr,
    };
    if let Some(callback) = target.callback {
        // GetParameters may name a private queue. Pin it before the
        // guest's Release can free its last reference, as Wine does in
        // invoke_async_callback. A stale preference uses the default queue.
        let requested = callback_preferred_queue(callback.as_ptr());
        let queue_id = if crate::misc::rtworkq::RtwqLockWorkQueue(requested) >= 0 {
            requested
        } else {
            MFASYNC_CALLBACK_QUEUE_STANDARD
        };
        drop(callback);
        let hr = enqueue_result(queue_id, priority, p_async_result, None, None, generation);
        crate::misc::rtworkq::RtwqUnlockWorkQueue(queue_id);
        hr
    } else if let Some(event) = target.event {
        event.set();
        S_OK
    } else {
        E_INVALIDARG
    }
}

// ============================================================================
// Media Foundation Work Queues
// ============================================================================

pub(in crate::misc) const MULTITHREADED_MAX_WORKERS: usize = 8;

pub(in crate::misc) struct WorkerApartment(bool);

impl WorkerApartment {
    pub(in crate::misc) fn enter() -> Self {
        let hr = unsafe { crate::misc::ole32::CoInitializeEx(std::ptr::null_mut(), 0) };
        Self(hr >= 0)
    }
}

impl Drop for WorkerApartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { crate::misc::ole32::CoUninitialize() };
        }
    }
}

fn spawn_mf_worker(body: Box<dyn FnOnce() -> u32 + Send>) -> bool {
    crate::thread::spawn(body, 256 * 1024, false, false).is_ok()
}

struct QueuedWorkItem {
    queue_id: u32,
    result: ComPtr,
    // Joined I/O is captured without guest calls, so it resolves the
    // callback on its worker. Normal items own the target from submission.
    target: Option<AsyncTarget>,
    reply: Option<SerialReply>,
    submitted: Instant,
    priority: i32,
    on_start: Option<Box<dyn FnOnce() -> HRESULT + Send>>,
    on_done: Option<Box<dyn FnOnce() + Send>>,
}

struct WorkQueueInner {
    items: VecDeque<QueuedWorkItem>,
    closed: bool,
    /// Workers whose OS thread creation succeeded and have not yet exited.
    live_workers: usize,
    /// Workers whose OS thread creation is currently in flight.
    spawning_workers: usize,
    finishing_workers: usize,
    idle_workers: usize,
    long_running_workers: usize,
    max_workers: usize,
}

fn push_by_priority(items: &mut VecDeque<QueuedWorkItem>, item: QueuedWorkItem) {
    // Windows threadpool callback priorities have three classes.
    if items.is_empty() || item.priority.signum() <= items.back().unwrap().priority.signum() {
        items.push_back(item);
        return;
    }
    let pos = items
        .iter()
        .position(|existing| existing.priority.signum() < item.priority.signum())
        .unwrap_or(items.len());
    items.insert(pos, item);
}

// A window work queue must wake for both work submissions and Win32
// messages. Use an auto-reset event so messages require no polling and a
// submission between checking the FIFO and entering the wait cannot be lost.
struct WindowWake(usize);

impl WindowWake {
    unsafe fn create() -> Result<Self, HRESULT> {
        let event = crate::kernel32::threads::CreateEventW(
            std::ptr::null_mut(), 0, 0, std::ptr::null(),
        );
        if event.is_null() {
            return Err(E_FAIL);
        }
        Ok(Self(event as usize))
    }

    fn wait(&self) {
        use crate::user32::message::{MsgWaitForMultipleObjectsEx, QS_ALLINPUT};
        let event = self.0 as HANDLE;
        const MWMO_INPUTAVAILABLE: u32 = 4;
        unsafe {
            MsgWaitForMultipleObjectsEx(1, &event, crate::types::INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }

    fn dispatch_messages(&self) {
        use crate::user32::message::{DispatchMessageW, PeekMessageW, TranslateMessage, PM_REMOVE};
        use crate::user32::MSG;
        let mut message = MSG::default();
        // Give callbacks a turn even if the message queue stays busy.
        for _ in 0..32 {
            unsafe {
                if PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) == 0 {
                    break;
                }
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

impl Drop for WindowWake {
    fn drop(&mut self) {
        unsafe { crate::kernel32::threads::CloseHandle(self.0 as HANDLE) };
    }
}

thread_local! {
    static IN_MF_WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

struct WorkQueue {
    window: Option<WindowWake>,
    inner: Mutex<WorkQueueInner>,
    cv: Condvar,
    /// Signaled whenever an in-flight initial worker creation completes or the queue closes.
    spawn_cv: Condvar,
}

impl WorkQueue {
    fn new(max_workers: usize) -> Arc<Self> {
        Self::create(max_workers, None)
    }

    fn create(max_workers: usize, window: Option<WindowWake>) -> Arc<Self> {
        Arc::new(Self {
            window,
            inner: Mutex::new(WorkQueueInner {
                items: VecDeque::new(),
                closed: false,
                live_workers: 0,
                spawning_workers: 0,
                finishing_workers: 0,
                idle_workers: 0,
                long_running_workers: 0,
                max_workers: max_workers.max(1),
            }),
            cv: Condvar::new(),
            spawn_cv: Condvar::new(),
        })
    }

    fn notify(&self, all: bool) {
        if let Some(window) = &self.window {
            unsafe { crate::kernel32::threads::SetEvent(window.0 as HANDLE) };
        } else if all {
            self.cv.notify_all();
        } else {
            self.cv.notify_one();
        }
    }

    fn make_worker_body(self: &Arc<Self>) -> Box<dyn FnOnce() -> u32 + Send> {
        let q = Arc::clone(self);
        Box::new(move || {
            IN_MF_WORKER.set(true);
            let apartment = WorkerApartment::enter();
            'worker: loop {
                if let Some(window) = &q.window {
                    window.dispatch_messages();
                }
                let next = {
                    let mut st = q.inner.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        if let Some(front) = st.items.front() {
                            let priority = front.priority.signum();
                            let ready = st.items.iter()
                                .take_while(|item| item.priority.signum() == priority)
                                .map(|item| (item.queue_id, item.submitted));
                            let index = crate::misc::rtworkq::deadline_index(ready);
                            let item = st.items.remove(index).unwrap();
                            let long_running = st.max_workers > 1
                                && crate::misc::rtworkq::long_running(item.queue_id);
                            if long_running {
                                st.long_running_workers += 1;
                            }
                            break Some((item, long_running));
                        }
                        // Retire compensation capacity as soon as the pool
                        // is idle. A standard or window queue never grows.
                        if st.spawning_workers == 0 && (st.closed || st.live_workers > st.max_workers) {
                            st.live_workers = st.live_workers.saturating_sub(1);
                            st.finishing_workers += 1;
                            break None;
                        }
                        if let Some(window) = &q.window {
                            drop(st);
                            window.wait();
                            continue 'worker;
                        }
                        st.idle_workers += 1;
                        st = q.cv.wait(st).unwrap_or_else(|e| e.into_inner());
                        st.idle_workers = st.idle_workers.saturating_sub(1);
                    }
                };
                let Some((item, long_running)) = next else {
                    break;
                };
                unsafe {
                    let result = item.result.as_ptr();
                    let priority = if let Some(setup) = item.on_start {
                        // Internal control items set the result's status just
                        // before dispatching the completion callback.
                        let _ = async_res_set_status(result as usize, setup());
                        None
                    } else {
                        crate::misc::rtworkq::scoped_worker_priority(item.queue_id)
                    };
                    let delivered = item.reply.as_ref().map_or(result, |r| r.token.as_ptr());
                    let target = item.target.or_else(|| extract_async_target(result).ok());
                    if let Some(target) = target {
                        let _ = target.invoke(delivered);
                    }
                    drop(priority);
                    drop(item.result);
                }
                if long_running {
                    let mut st = q.inner.lock().unwrap_or_else(|e| e.into_inner());
                    st.long_running_workers -= 1;
                }
                if let Some(on_done) = item.on_done {
                    on_done();
                }
            }
            drop(apartment);
            IN_MF_WORKER.set(false);
            let mut st = q.inner.lock().unwrap_or_else(|e| e.into_inner());
            st.finishing_workers -= 1;
            q.spawn_cv.notify_all();
            0
        })
    }

    fn enqueue_item(self: &Arc<Self>, item: QueuedWorkItem) -> HRESULT {
        self.enqueue_item_with(item, spawn_mf_worker)
    }

    fn enqueue_item_with<F>(self: &Arc<Self>, item: QueuedWorkItem, spawner: F) -> HRESULT
    where
        F: FnOnce(Box<dyn FnOnce() -> u32 + Send>) -> bool,
    {
        enum Action {
            SpawnInitial(QueuedWorkItem),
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
                    break Action::SpawnInitial(item);
                }
                // At least one confirmed live worker exists to drain `st.items`.
                // Compensate for long-running callbacks with at most one
                // spare worker. Never relax explicit serial ordering.
                let compensate = st.max_workers > 1 && (st.long_running_workers != 0
                    || crate::misc::rtworkq::long_running(item.queue_id));
                push_by_priority(&mut st.items, item);
                let total_workers = st.live_workers + st.spawning_workers;
                let spawn_extra = st.items.len() > st.idle_workers
                    && total_workers < st.max_workers + usize::from(compensate);
                if spawn_extra {
                    st.spawning_workers += 1;
                }
                self.notify(false);
                break Action::Accepted { spawn_extra };
            }
        };

        match action {
            Action::SpawnInitial(item) => {
                let ok = spawner(self.make_worker_body());
                let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                st.spawning_workers = st.spawning_workers.saturating_sub(1);
                if !ok {
                    if st.closed && st.spawning_workers == 0 {
                        self.notify(true);
                    }
                    self.spawn_cv.notify_all();
                    return E_FAIL;
                }
                st.live_workers += 1;
                self.spawn_cv.notify_all();
                if st.closed {
                    if st.spawning_workers == 0 {
                        self.notify(true);
                    }
                    return MF_E_INVALID_WORKQUEUE;
                }
                push_by_priority(&mut st.items, item);
                self.notify(false);
                S_OK
            }
            Action::Accepted { spawn_extra } => {
                if spawn_extra {
                    let ok = spawner(self.make_worker_body());
                    let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    st.spawning_workers = st.spawning_workers.saturating_sub(1);
                    if ok {
                        st.live_workers += 1;
                        if !st.items.is_empty() || st.live_workers > st.max_workers {
                            self.notify(false);
                        }
                    }
                    if st.closed && st.spawning_workers == 0 {
                        self.notify(true);
                        self.spawn_cv.notify_all();
                    }
                }
                S_OK
            }
        }
    }

    fn close(&self) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.closed = true;
        self.notify(true);
        self.spawn_cv.notify_all();
    }
}

// MFASYNC_REPLY_CALLBACK changes the result passed to the user's Invoke:
// it receives an acknowledgement token, and returning from Invoke alone
// no longer advances the serial queue. See Wine 12.0-rc2 queue.c,
// serial_queue_submit and serial_queue_is_ack_token, and
// https://learn.microsoft.com/windows/win32/api/mfapi/nf-mfapi-mfallocateserialworkqueue
const MFASYNC_REPLY_CALLBACK: u32 = 0x8;
const REPLY_RECEIVED: u32 = 1;
const INVOCATION_RETURNED: u32 = 2;

struct ReplyGate {
    queue_id: u32,
    queue: std::sync::Weak<SerialWorkQueue>,
    state: AtomicU32,
}

impl ReplyGate {
    fn signal(&self, flag: u32) -> HRESULT {
        let Some(queue) = self.queue.upgrade() else {
            return MF_E_INVALID_WORKQUEUE;
        };
        if queue.inner.lock().unwrap_or_else(|e| e.into_inner()).closed {
            return MF_E_INVALID_WORKQUEUE;
        }
        // Inline acknowledgement is as valid as a delayed reply. The
        // second edge advances once, after Invoke has actually returned.
        let old = self.state.fetch_or(flag, Ordering::AcqRel);
        if old & flag != 0 {
            return super::MF_E_INVALIDREQUEST;
        }
        if old != 0 {
            queue.advance_after_completion();
        }
        S_OK
    }
}

struct SerialReply {
    token: ComPtr,
    gate: Arc<ReplyGate>,
}

type ReplyCallback = crate::com::ComObj<Arc<ReplyGate>>;

unsafe fn reply_gate(result: *mut c_void) -> Option<Arc<ReplyGate>> {
    // Advancing the queue may drop its last reference to the token.
    async_extension(result)?.get()?.downcast_ref::<Arc<ReplyGate>>().cloned()
}

unsafe extern "win64" fn reply_qi(
    this: *mut ReplyCallback,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    crate::com::qi_helper(this, iid, out, &[super::IID_IMFAsyncCallback])
}

unsafe extern "win64" fn reply_parameters(
    this: *mut ReplyCallback,
    flags: *mut u32,
    queue: *mut u32,
) -> HRESULT {
    if this.is_null() || flags.is_null() || queue.is_null() {
        return E_POINTER;
    }
    let gate = &(*this).inner;
    flags.write_unaligned(0);
    queue.write_unaligned(gate.queue_id);
    S_OK
}

unsafe extern "win64" fn reply_invoke(this: *mut ReplyCallback, result: *mut c_void) -> HRESULT {
    let Some(gate) = reply_gate(result) else {
        return E_INVALIDARG;
    };
    if this.is_null() || !Arc::ptr_eq(&gate, &(*this).inner) {
        return E_INVALIDARG;
    }
    gate.signal(REPLY_RECEIVED)
}

impl SerialReply {
    unsafe fn new(queue_id: u32, queue: &Arc<SerialWorkQueue>) -> Result<Self, HRESULT> {
        static VTABLE: OnceLock<[usize; 5]> = OnceLock::new();
        let vtable = VTABLE.get_or_init(|| register_vtable([
            reply_qi as *const () as usize,
            crate::com::com_add_ref::<Arc<ReplyGate>> as *const () as usize,
            crate::com::com_release::<Arc<ReplyGate>> as *const () as usize,
            reply_parameters as *const () as usize,
            reply_invoke as *const () as usize,
        ]));
        let gate = Arc::new(ReplyGate {
            queue_id,
            queue: Arc::downgrade(queue),
            state: AtomicU32::new(0),
        });
        let callback = ReplyCallback::new(vtable.as_ptr(), Arc::clone(&gate));
        let mut token = std::ptr::null_mut();
        let hr = create_async_result(
            std::ptr::null_mut(),
            callback.cast(),
            std::ptr::null_mut(),
            &mut token,
        );
        ReplyCallback::release(callback);
        if hr < 0 {
            return Err(hr);
        }
        let token = ComPtr::from_raw(token).ok_or(E_FAIL)?;
        async_extension(token.as_ptr())
            .ok_or(E_FAIL)?
            .set(Box::new(Arc::clone(&gate)))
            .map_err(|_| E_FAIL)?;
        Ok(Self { token, gate })
    }
}

/// Strictly serialized FIFO work queue delegating execution to a target queue
/// (based on Wine 11.23 `dlls/rtworkq/queue.c` `serial_queue_ops`).
struct SerialWorkQueueInner {
    pending: VecDeque<QueuedWorkItem>,
    // As in Wine's pending head, both the original and receipt live until
    // acknowledgement. The receipt has only a weak link back to this queue.
    awaiting_reply: Option<(ComPtr, ComPtr)>,
    in_flight: bool,
    closed: bool,
}

struct SerialWorkQueue {
    target_queue_id: u32,
    inner: Mutex<SerialWorkQueueInner>,
}

impl SerialWorkQueue {
    fn new(target_queue_id: u32) -> Arc<Self> {
        Arc::new(Self {
            target_queue_id,
            inner: Mutex::new(SerialWorkQueueInner {
                pending: VecDeque::new(),
                awaiting_reply: None,
                in_flight: false,
                closed: false,
            }),
        })
    }

    fn wrap_for_target(self: &Arc<Self>, mut item: QueuedWorkItem) -> QueuedWorkItem {
        // Only the serial queue that issued this receipt awaits a reply.
        // Any further serial queues in the target chain advance normally.
        let gate = item.reply.as_ref()
            .filter(|reply| std::ptr::eq(reply.gate.queue.as_ptr(), Arc::as_ptr(self)))
            .map(|reply| {
                let held = (item.result.clone(), reply.token.clone());
                let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if !st.closed {
                    debug_assert!(st.awaiting_reply.is_none());
                    st.awaiting_reply = Some(held);
                }
                Arc::clone(&reply.gate)
            });
        let q = Arc::clone(self);
        let prev_done = item.on_done.take();
        item.on_done = Some(Box::new(move || {
            if let Some(f) = prev_done {
                f();
            }
            if let Some(gate) = gate {
                gate.signal(INVOCATION_RETURNED);
            } else {
                q.advance_after_completion();
            }
        }));
        item
    }

    fn enqueue_item(self: &Arc<Self>, item: QueuedWorkItem) -> HRESULT {
        let dispatch_now = {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if st.closed {
                return MF_E_INVALID_WORKQUEUE;
            }
            if st.in_flight {
                st.pending.push_back(item);
                None
            } else {
                st.in_flight = true;
                Some(item)
            }
        };

        if let Some(item) = dispatch_now {
            let hr = match lookup_queue(self.target_queue_id) {
                Some(target) => target.enqueue_item(self.wrap_for_target(item)),
                None => MF_E_INVALID_WORKQUEUE,
            };
            if hr < 0 {
                // Another thread may have pushed into `st.pending` while `in_flight` was true;
                // advance/drain pending items instead of stranding them with `in_flight = false`.
                self.advance_after_completion();
                return hr;
            }
        }
        S_OK
    }

    fn advance_after_completion(self: &Arc<Self>) {
        loop {
            let (next, held) = {
                let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if st.closed {
                    return;
                }
                let next = st.pending.pop_front();
                st.in_flight = next.is_some();
                (next, st.awaiting_reply.take())
            };
            // Guest Release can post more work and unlock the queue.
            drop(held);
            let Some(item) = next else {
                return;
            };
            let Some(target) = lookup_queue(self.target_queue_id) else {
                continue;
            };
            let wrapped = self.wrap_for_target(item);
            if target.enqueue_item(wrapped) >= 0 {
                return;
            }
        }
    }

    fn close(&self) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.closed = true;
    }
}

#[derive(Clone)]
enum QueueHandle {
    Pool(Arc<WorkQueue>),
    Serial(Arc<SerialWorkQueue>),
}

impl QueueHandle {
    fn enqueue_item(&self, item: QueuedWorkItem) -> HRESULT {
        match self {
            QueueHandle::Pool(q) => q.enqueue_item(item),
            QueueHandle::Serial(q) => q.enqueue_item(item),
        }
    }

    fn close_and_target(&self) -> Option<u32> {
        match self {
            QueueHandle::Pool(q) => {
                q.close();
                None
            }
            QueueHandle::Serial(q) => {
                q.close();
                Some(q.target_queue_id)
            }
        }
    }
}

struct WorkQueueRegistry {
    standard: HashMap<u32, Arc<WorkQueue>>,
    custom: HashMap<u32, (u32, QueueHandle)>, // id -> (lock_count, queue)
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

    fn alloc_id(&mut self) -> u32 {
        loop {
            let id = self.next_custom_id;
            self.next_custom_id = self.next_custom_id.wrapping_add(1).max(0x0001_0001);
            if !self.custom.contains_key(&id) {
                return id;
            }
        }
    }
}

fn work_queues() -> &'static Mutex<WorkQueueRegistry> {
    static REG: OnceLock<Mutex<WorkQueueRegistry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(WorkQueueRegistry::new()))
}

/// System pools belong to the generation being shut down. Private queue
/// IDs, including per-stream serializers, outlive it until their final unlock.
pub(in crate::misc) struct RetiringPools(HashMap<u32, Arc<WorkQueue>>);

pub(in crate::misc) fn retire_system_queues() -> RetiringPools {
    let pools = {
        let mut registry = work_queues().lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut registry.standard)
    };
    for pool in pools.values() {
        pool.close();
    }
    RetiringPools(pools)
}

impl RetiringPools {
    pub(in crate::misc) fn finish_shutdown(self) {
        // MFShutdown must not be called from a work-queue thread. Even
        // there, signal shutdown without attempting to join the caller.
        if IN_MF_WORKER.get() {
            return;
        }
        for pool in self.0.into_values() {
            let mut st = pool.inner.lock().unwrap_or_else(|e| e.into_inner());
            while st.live_workers != 0 || st.spawning_workers != 0 || st.finishing_workers != 0 {
                st = pool.spawn_cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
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
        MFASYNC_CALLBACK_QUEUE_IO
        | MFASYNC_CALLBACK_QUEUE_MULTITHREADED
        | MFASYNC_CALLBACK_QUEUE_LONG_FUNCTION => MULTITHREADED_MAX_WORKERS,
        _ => 1,
    }
}

fn lookup_queue(dw_queue: u32) -> Option<QueueHandle> {
    let mut reg = work_queues().lock().unwrap_or_else(|e| e.into_inner());
    if is_standard_queue(dw_queue) {
        let concurrency = standard_queue_concurrency(dw_queue);
        return Some(QueueHandle::Pool(Arc::clone(
            reg.standard
                .entry(dw_queue)
                .or_insert_with(|| WorkQueue::new(concurrency)),
        )));
    }
    reg.custom.get(&dw_queue).map(|(_, q)| q.clone())
}

pub(in crate::misc) unsafe fn allocate_work_queue(
    kind: u32,
    pdw_work_queue: *mut u32,
) -> HRESULT {
    if pdw_work_queue.is_null() {
        return E_POINTER;
    }
    use crate::misc::rtworkq::{RTWQ_MULTITHREADED_WORKQUEUE, RTWQ_STANDARD_WORKQUEUE, RTWQ_WINDOW_WORKQUEUE};
    let queue = match kind {
        RTWQ_STANDARD_WORKQUEUE => WorkQueue::new(1),
        RTWQ_WINDOW_WORKQUEUE => match WindowWake::create() {
            Ok(window) => WorkQueue::create(1, Some(window)),
            Err(hr) => return hr,
        },
        RTWQ_MULTITHREADED_WORKQUEUE => WorkQueue::new(MULTITHREADED_MAX_WORKERS),
        _ => return E_INVALIDARG,
    };
    let mut reg = work_queues().lock().unwrap_or_else(|e| e.into_inner());
    let id = reg.alloc_id();
    reg.custom.insert(id, (1, QueueHandle::Pool(queue)));
    std::ptr::write_unaligned(pdw_work_queue, id);
    S_OK
}

/// A byte stream has one cursor. Serialize its transfers while allowing
/// independent streams to run concurrently on the system I/O pool. Acquire
/// no queue resources for streams which only use synchronous operations.
#[derive(Default)]
pub(super) struct SerialIoQueue(AtomicU32);

impl SerialIoQueue {
    pub(super) fn id(&self) -> Result<u32, HRESULT> {
        let id = self.0.load(Ordering::Acquire);
        if id != 0 {
            return Ok(id);
        }
        let mut fresh = 0;
        let hr = unsafe { allocate_serial_work_queue(MFASYNC_CALLBACK_QUEUE_IO, &mut fresh) };
        if hr < 0 {
            return Err(hr);
        }
        match self.0.compare_exchange(0, fresh, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => Ok(fresh),
            Err(existing) => {
                unsafe { crate::misc::rtworkq::RtwqUnlockWorkQueue(fresh) };
                Ok(existing)
            }
        }
    }
}

impl Drop for SerialIoQueue {
    fn drop(&mut self) {
        let id = *self.0.get_mut();
        if id != 0 {
            unsafe { crate::misc::rtworkq::RtwqUnlockWorkQueue(id) };
        }
    }
}

pub(super) unsafe fn allocate_serial_work_queue(
    dw_target_queue: u32,
    pdw_work_queue: *mut u32,
) -> HRESULT {
    crate::misc::rtworkq::allocate_serial_queue(dw_target_queue, pdw_work_queue)
}

pub(in crate::misc) unsafe fn allocate_serial_target(
    dw_target_queue: u32,
    pdw_work_queue: *mut u32,
) -> HRESULT {
    if pdw_work_queue.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_work_queue, 0);
    let mut reg = work_queues().lock().unwrap_or_else(|e| e.into_inner());
    if is_standard_queue(dw_target_queue) {
        let concurrency = standard_queue_concurrency(dw_target_queue);
        reg.standard
            .entry(dw_target_queue)
            .or_insert_with(|| WorkQueue::new(concurrency));
    } else if let Some((refs, _)) = reg.custom.get_mut(&dw_target_queue) {
        *refs = refs.saturating_add(1);
    } else {
        return MF_E_INVALID_WORKQUEUE;
    }
    let id = reg.alloc_id();
    reg.custom.insert(
        id,
        (1, QueueHandle::Serial(SerialWorkQueue::new(dw_target_queue))),
    );
    std::ptr::write_unaligned(pdw_work_queue, id);
    S_OK
}

pub(in crate::misc) fn lock_work_queue(dw_work_queue: u32) -> HRESULT {
    if is_standard_queue(dw_work_queue) {
        return S_OK;
    }
    let mut reg = work_queues().lock().unwrap_or_else(|e| e.into_inner());
    let Some((refs, _)) = reg.custom.get_mut(&dw_work_queue) else {
        return MF_E_INVALID_WORKQUEUE;
    };
    *refs = refs.saturating_add(1);
    S_OK
}

// Defer destruction of queued COM objects until RTWQ's metadata lock has
// been released. This includes closing a serial queue still awaiting reply.
pub(in crate::misc) struct QueueCleanup(Vec<QueueHandle>);

pub(in crate::misc) fn unlock_work_queue(dw_work_queue: u32) -> (HRESULT, QueueCleanup) {
    let mut cleanup = QueueCleanup(Vec::new());
    let hr = release_queue_chain(dw_work_queue, &mut cleanup);
    (hr, cleanup)
}

fn release_queue_chain(mut dw_work_queue: u32, cleanup: &mut QueueCleanup) -> HRESULT {
    let mut first = true;
    loop {
        if is_standard_queue(dw_work_queue) {
            return S_OK;
        }
        let to_close = {
            let mut reg = work_queues().lock().unwrap_or_else(|e| e.into_inner());
            let Some((refs, _)) = reg.custom.get_mut(&dw_work_queue) else {
                return if first { MF_E_INVALID_WORKQUEUE } else { S_OK };
            };
            if *refs > 1 {
                *refs -= 1;
                None
            } else {
                reg.custom.remove(&dw_work_queue).map(|(_, q)| q)
            }
        };
        first = false;
        let Some(q) = to_close else {
            return S_OK;
        };
        let target = q.close_and_target();
        cleanup.0.push(q);
        match target {
            Some(target_id) => dw_work_queue = target_id,
            None => return S_OK,
        }
    }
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
    if hr >= 0 && (is_standard_queue(queue) || lookup_queue(queue).is_some()) {
        queue
    } else {
        MFASYNC_CALLBACK_QUEUE_STANDARD
    }
}

pub(super) unsafe fn put_work_item_ex2(
    dw_queue: u32,
    l_priority: i32,
    p_result: *mut c_void,
) -> HRESULT {
    let generation = crate::misc::rtworkq::active_generation();
    put_result_at_generation(dw_queue, l_priority, p_result, generation)
}

pub(in crate::misc) unsafe fn put_result_at_generation(
    queue: u32,
    priority: i32,
    result: *mut c_void,
    generation: Option<u64>,
) -> HRESULT {
    let queue = crate::misc::rtworkq::normalize_queue_id(queue);
    enqueue_result(queue, priority, result, None, None, generation)
}

// The result must be one of our AsyncResultObj instances. The setup and
// completion hooks run on the target queue with no queue mutex held.
pub(in crate::misc) unsafe fn queue_control_item(
    queue: u32,
    result: *mut c_void,
    on_start: Box<dyn FnOnce() -> HRESULT + Send>,
    on_done: Box<dyn FnOnce() + Send>,
) -> HRESULT {
    enqueue_result(queue, 0, result, Some(on_start), Some(on_done), None)
}

unsafe fn enqueue_result(
    dw_queue: u32,
    l_priority: i32,
    p_result: *mut c_void,
    on_start: Option<Box<dyn FnOnce() -> HRESULT + Send>>,
    on_done: Option<Box<dyn FnOnce() + Send>>,
    generation: Option<u64>,
) -> HRESULT {
    if p_result.is_null() {
        return E_INVALIDARG;
    }
    let Some(q) = lookup_queue(dw_queue) else {
        return MF_E_INVALID_WORKQUEUE;
    };
    if let Some(gate) = reply_gate(p_result) {
        return if gate.queue_id == dw_queue {
            gate.signal(REPLY_RECEIVED)
        } else {
            E_INVALIDARG
        };
    }
    // Ensure the async result carries a callback or completion event before scheduling it.
    let target = match extract_async_target(p_result) {
        Ok(target) => target,
        Err(hr) => return hr,
    };
    let Some(result) = ComPtr::retain(p_result) else {
        return E_INVALIDARG;
    };
    let mut reply = None;
    if let (QueueHandle::Serial(serial), Some(callback), None) = (&q, target.callback.as_ref(), &on_start) {
        let mut flags = 0u32;
        let mut queue = 0u32;
        let hr = com_call_slot(
            callback.as_ptr(),
            3,
            (&mut flags as *mut u32) as u64,
            (&mut queue as *mut u32) as u64,
            0,
        );
        if hr >= 0 && flags & MFASYNC_REPLY_CALLBACK != 0 {
            match SerialReply::new(dw_queue, serial) {
                Ok(receipt) => reply = Some(receipt),
                Err(hr) => return hr,
            }
        }
    }
    // A callback can re-enter startup and shutdown from GetParameters
    // or AddRef. Do not send old work into the new generation.
    if generation.is_some() && generation != crate::misc::rtworkq::active_generation() {
        return super::MF_E_SHUTDOWN;
    }
    q.enqueue_item(QueuedWorkItem {
        queue_id: dw_queue,
        result,
        target: Some(target),
        reply,
        submitted: Instant::now(),
        priority: l_priority,
        on_start,
        on_done,
    })
}

pub(super) unsafe fn put_work_item_ex(dw_queue: u32, p_result: *mut c_void) -> HRESULT {
    put_work_item_ex2(dw_queue, 0, p_result)
}

pub(super) unsafe fn put_work_item2(
    dw_queue: u32,
    l_priority: i32,
    p_callback: *mut c_void,
    p_state: *mut c_void,
) -> HRESULT {
    if p_callback.is_null() {
        return E_INVALIDARG;
    }
    let generation = crate::misc::rtworkq::active_generation();
    let dw_queue = crate::misc::rtworkq::normalize_queue_id(dw_queue);
    if lookup_queue(dw_queue).is_none() {
        return MF_E_INVALID_WORKQUEUE;
    }
    let mut async_res: *mut c_void = std::ptr::null_mut();
    let hr = create_async_result(std::ptr::null_mut(), p_callback, p_state, &mut async_res);
    if hr < 0 {
        return hr;
    }
    let hr = enqueue_result(dw_queue, l_priority, async_res, None, None, generation);
    com_call_release(async_res);
    hr
}

pub(super) unsafe fn put_work_item(
    dw_queue: u32,
    p_callback: *mut c_void,
    p_state: *mut c_void,
) -> HRESULT {
    put_work_item2(dw_queue, 0, p_callback, p_state)
}

// ============================================================================
// Scheduled Timer Work Items (MFScheduleWorkItem[Ex] / MFCancelWorkItem)
// ============================================================================

const SCHEDULED_ITEM_KEY_TAG: u64 = 0x2000_0000_0000_0000;
static NEXT_TIMER_KEY_SEQ: AtomicU64 = AtomicU64::new(1);

struct ScheduledEntry {
    key: u64,
    start: Instant,
    delay: Duration,
    result: ComPtr,
}

#[derive(Default)]
struct TimerSchedulerState {
    entries: Vec<ScheduledEntry>,
    closed: bool,
    thread_started: bool,
    thread_starting: bool,
    worker: Option<std::thread::ThreadId>,
}

// Owned by one startup generation. Once closed, a caller still holding an
// Arc (for example after a reentrant AddRef) cannot submit to a new session.
#[derive(Default)]
pub(in crate::misc) struct TimerScheduler {
    generation: u64,
    state: Mutex<TimerSchedulerState>,
    cv: Condvar,
}

impl TimerScheduler {
    pub(in crate::misc) fn new(generation: u64) -> Self {
        Self { generation, ..Self::default() }
    }

    // Called under the RTWQ lifecycle mutex. Never release COM here.
    pub(in crate::misc) fn close(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        self.cv.notify_all();
    }

    pub(in crate::misc) fn finish_shutdown(&self) {
        let pending = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut st.entries)
        };
        drop(pending);
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let caller = std::thread::current().id();
        while (st.thread_starting || st.thread_started) && st.worker != Some(caller) {
            st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn next(&self) -> Option<ComPtr> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if st.closed {
                return None;
            }
            let now = Instant::now();
            let next = st.entries.iter().enumerate().map(|(index, entry)| {
                let elapsed = now.saturating_duration_since(entry.start);
                (entry.delay.saturating_sub(elapsed), entry.key, index)
            }).min();
            if let Some((wait, _, index)) = next {
                if wait.is_zero() {
                    return Some(st.entries.swap_remove(index).result);
                }
                // Only bound the host wait interval. Even i64::MIN remains
                // cancellable without truncating the requested delay.
                let slice = wait.min(Duration::from_secs(24 * 3600));
                st = self.cv.wait_timeout(st, slice).unwrap_or_else(|e| e.into_inner()).0;
            } else {
                st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    fn start(self: &Arc<Self>) -> Result<(), HRESULT> {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            while st.thread_starting && !st.closed {
                st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            if st.closed {
                return Err(super::MF_E_SHUTDOWN);
            }
            if st.thread_started {
                return Ok(());
            }
            st.thread_starting = true;
            st.thread_started = true;
        }
        let timer = Arc::clone(self);
        let ok = spawn_mf_worker(Box::new(move || {
            timer.state.lock().unwrap_or_else(|e| e.into_inner()).worker =
                Some(std::thread::current().id());
            let apartment = WorkerApartment::enter();
            while let Some(result) = timer.next() {
                unsafe { invoke_at_priority(result.as_ptr(), 0, Some(timer.generation)) };
            }
            drop(apartment);
            let mut st = timer.state.lock().unwrap_or_else(|e| e.into_inner());
            st.worker = None;
            st.thread_started = false;
            timer.cv.notify_all();
            0
        }));
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        // A fast worker may already have observed shutdown and exited.
        if !ok {
            st.thread_started = false;
        }
        st.thread_starting = false;
        self.cv.notify_all();
        if st.closed {
            Err(super::MF_E_SHUTDOWN)
        } else if !ok {
            Err(E_FAIL)
        } else {
            Ok(())
        }
    }
}

pub(super) unsafe fn schedule_work_item_ex(
    p_result: *mut c_void,
    timeout_ms: i64,
    p_key: *mut u64,
) -> HRESULT {
    if p_result.is_null() {
        return E_INVALIDARG;
    }
    let Some(timer) = crate::misc::rtworkq::active_timer(true) else {
        return super::MF_E_SHUTDOWN;
    };
    schedule_on_timer(timer, p_result, timeout_ms, p_key)
}

unsafe fn schedule_on_timer(
    timer: Arc<TimerScheduler>,
    p_result: *mut c_void,
    timeout_ms: i64,
    p_key: *mut u64,
) -> HRESULT {
    if let Err(hr) = validate_target(p_result) {
        return hr;
    }
    let Some(result) = ComPtr::retain(p_result) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = timer.start() {
        return hr;
    }

    // Wine 12.0-rc2 queue_submit_timer passes milliseconds scaled to
    // FILETIME ticks. Negative intervals are relative, while positive
    // intervals refer to the Windows epoch. Avoid a signed multiplication.
    let start = Instant::now();
    let delay = if timeout_ms <= 0 {
        Duration::from_millis(timeout_ms.unsigned_abs())
    } else {
        let now = crate::types::now_filetime();
        let elapsed = Duration::new(now / 10_000_000, (now % 10_000_000) as u32 * 100);
        Duration::from_millis(timeout_ms as u64).saturating_sub(elapsed)
    };
    let mut st = timer.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.closed || !crate::misc::rtworkq::is_platform_active() {
        return super::MF_E_SHUTDOWN;
    }
    let key = loop {
        let seq = NEXT_TIMER_KEY_SEQ.fetch_add(1, Ordering::Relaxed) & 0x0FFF_FFFF_FFFF_FFFF;
        let candidate = SCHEDULED_ITEM_KEY_TAG | seq;
        if seq != 0 && !st.entries.iter().any(|entry| entry.key == candidate) {
            break candidate;
        }
    };
    if st.entries.try_reserve(1).is_err() {
        return crate::types::E_OUTOFMEMORY;
    }
    st.entries.push(ScheduledEntry { key, start, delay, result });
    // Publish before waking the worker, even for an immediate timeout.
    if !p_key.is_null() {
        p_key.write_unaligned(key);
    }
    timer.cv.notify_all();
    S_OK
}

pub(super) unsafe fn schedule_work_item(
    p_callback: *mut c_void,
    p_state: *mut c_void,
    timeout_ms: i64,
    p_key: *mut u64,
) -> HRESULT {
    if p_callback.is_null() {
        return E_INVALIDARG;
    }
    let Some(timer) = crate::misc::rtworkq::active_timer(true) else {
        return super::MF_E_SHUTDOWN;
    };
    let mut async_res: *mut c_void = std::ptr::null_mut();
    let hr = create_async_result(std::ptr::null_mut(), p_callback, p_state, &mut async_res);
    if hr < 0 {
        return hr;
    }
    let hr = schedule_on_timer(timer, async_res, timeout_ms, p_key);
    com_call_release(async_res);
    hr
}

pub(in crate::misc) unsafe fn cancel_work_item(key: u64) -> HRESULT {
    let Some(timer) = crate::misc::rtworkq::active_timer(false) else {
        return MF_E_NOT_FOUND;
    };
    let removed = {
        let mut st = timer.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = st.entries.iter().position(|e| e.key == key) {
            timer.cv.notify_all();
            Some(st.entries.swap_remove(pos).result)
        } else {
            None
        }
    };
    if let Some(ar) = removed {
        drop(ar);
        S_OK
    } else {
        MF_E_NOT_FOUND
    }
}

pub(super) unsafe fn get_timer_periodicity(pdw_periodicity: *mut u32) -> HRESULT {
    if pdw_periodicity.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_periodicity, 10);
    S_OK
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
        let hr = q1.enqueue_item_with(
            QueuedWorkItem {
                queue_id: MFASYNC_CALLBACK_QUEUE_STANDARD,
                result: unsafe { ComPtr::from_raw(ar).unwrap() },
                target: None,
                reply: None,
                submitted: Instant::now(),
                priority: 0,
                on_start: None,
                on_done: None,
            },
            |_body| {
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
        let hr = q2.enqueue_item_with(
            QueuedWorkItem {
                queue_id: MFASYNC_CALLBACK_QUEUE_STANDARD,
                result: unsafe { ComPtr::from_raw(ar).unwrap() },
                target: None,
                reply: None,
                submitted: Instant::now(),
                priority: 0,
                on_start: None,
                on_done: None,
            },
            move |body| {
            if t2_succeeds {
                spawn_mf_worker(body)
            } else {
                false
            }
        });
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

#[test]
fn stream_queue_lives_across_startup_and_can_be_released_by_its_worker() {
    use crate::misc::{mfplat, rtworkq};
    unsafe {
        let null = std::ptr::null_mut();
        assert_eq!(mfplat::MFStartup(mfplat::MF_VERSION, 0), S_OK);
        let owner = SerialIoQueue::default();
        assert_eq!(owner.0.load(Ordering::Acquire), 0);
        let id = std::thread::scope(|scope| {
            let other = scope.spawn(|| owner.id().unwrap());
            let id = owner.id().unwrap();
            assert_eq!(other.join().unwrap(), id);
            id
        });
        assert_eq!(mfplat::MFShutdown(), S_OK);
        assert_eq!(rtworkq::RtwqStartup(), S_OK);
        assert_eq!(owner.id().unwrap(), id);
        assert_eq!(rtworkq::RtwqLockWorkQueue(id), S_OK);
        assert_eq!(rtworkq::RtwqUnlockWorkQueue(id), S_OK);

        let mut result = null;
        assert_eq!(create_async_result(null, null, null, &mut result), S_OK);
        let event = crate::kernel32::threads::CreateEventW(null, 0, 0, std::ptr::null());
        assert!(!event.is_null());
        (*result.cast::<AsyncResultObj>()).pub_hdr.h_event.store(event as usize, Ordering::Release);
        assert!(async_extension(result).unwrap().set(Box::new(owner)).is_ok());
        // Force the work item to hold the final result reference, as
        // when a caller releases a byte stream after beginning a read.
        let (start, wait) = std::sync::mpsc::channel();
        let (done, completed) = std::sync::mpsc::channel();
        let limit = Duration::from_secs(3);
        assert_eq!(
            queue_control_item(
                id,
                result,
                Box::new(move || wait.recv_timeout(limit).map_or(E_FAIL, |()| S_OK)),
                Box::new(move || {
                    let _ = done.send(rtworkq::RtwqLockWorkQueue(id));
                }),
            ),
            S_OK
        );
        assert_eq!(com_call_release(result), 1);
        start.send(()).unwrap();
        assert_eq!(completed.recv_timeout(limit).unwrap(), MF_E_INVALID_WORKQUEUE);
        assert_eq!(rtworkq::RtwqShutdown(), S_OK);
    }
}
