// Ported from Wine 11.23 dlls/coremessaging/ (LGPL-2.1-or-later)
//! `coremessaging.dll`: Windows CoreMessaging / `Windows.System.DispatcherQueue` runtime.
//!
//! Provides:
//! - `CreateDispatcherQueueController` returning real `IDispatcherQueueController` and
//!   `IDispatcherQueue` (`+ IDispatcherQueue2`, `IDispatcherQueueTimer`) COM objects with
//!   real dedicated-thread or current-thread task queuing and `ShutdownQueueAsync` returning
//!   an `IAsyncAction` + `IAsyncInfo` state machine.
//! - `CreateDispatcherQueueForCurrentThread` and `GetDispatcherQueueForCurrentThread`.
//! - `DllGetActivationFactory` for `Windows.System.DispatcherQueueController`
//!   (`IDispatcherQueueControllerStatics::CreateOnDedicatedThread`) and
//!   `Windows.System.DispatcherQueue` (`IDispatcherQueueStatics::GetForCurrentThread`).
//! - `DllGetClassObject`, `DllCanUnloadNow`, and remaining `coremessaging.spec` entry points.

use crate::com::{
    com_call_add_ref, com_call_release, com_call_slot, guid, name_iid, read_guid,
    register_vtable_once, write_null_out, ComPtr, Guid, IID_IActivationFactory, IID_IAgileObject,
    IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle, ThreadId};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants, HRESULTs, and IIDs
// ---------------------------------------------------------------------------

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const E_ILLEGAL_METHOD_CALL: HRESULT = 0x8000_000Eu32 as i32;
const E_ILLEGAL_STATE_CHANGE: HRESULT = 0x8000_000Du32 as i32;
const E_ILLEGAL_DELEGATE_ASSIGNMENT: HRESULT = 0x8000_0018u32 as i32;

// DISPATCHERQUEUE_THREAD_TYPE
pub const DQTYPE_THREAD_DEDICATED: i32 = 1;
pub const DQTYPE_THREAD_CURRENT: i32 = 2;

// DISPATCHERQUEUE_THREAD_APARTMENTTYPE
pub const DQTAT_COM_NONE: i32 = 0;
pub const DQTAT_COM_ASTA: i32 = 1;
pub const DQTAT_COM_STA: i32 = 2;

// AsyncStatus
const ASYNC_STATUS_STARTED: u32 = 0;
const ASYNC_STATUS_COMPLETED: u32 = 1;
const ASYNC_STATUS_CANCELED: u32 = 2;
const ASYNC_STATUS_ERROR: u32 = 3;
const ASYNC_STATUS_CLOSED: u32 = 4;

pub const IID_IAsyncInfo: Guid = guid("00000036-0000-0000-c000-000000000046");
pub const IID_IAsyncAction: Guid = guid("5a648006-843a-4da9-865b-9d26e5dfad7b");
pub const IID_IDispatcherQueue: Guid = guid("603e88e4-a338-4ffe-a457-a5cfb9ceb899");
pub const IID_IDispatcherQueue2: Guid = guid("c822c647-30ef-506e-bd1e-a647ae6675ff");
pub const IID_IDispatcherQueueController: Guid = guid("22f34e66-50db-4e36-a98d-61c01b384d20");
pub const IID_IDispatcherQueueControllerStatics: Guid =
    guid("0a6c98e0-5198-49a2-a313-3f70d1f13c27");
pub const IID_IDispatcherQueueStatics: Guid = guid("a96d83d7-9371-4517-9245-d0824ac12c74");
pub const IID_IDispatcherQueueTimer: Guid = guid("5feabb1d-a31c-4727-b1ac-37454649d56a");

const CLASS_CONTROLLER: &str = "Windows.System.DispatcherQueueController";
const CLASS_QUEUE: &str = "Windows.System.DispatcherQueue";
const CLASS_TIMER: &str = "Windows.System.DispatcherQueueTimer";
const CLASS_ASYNC_ACTION: &str = "Windows.Foundation.IAsyncAction";

/// `DispatcherQueueOptions` layout (12 bytes; passed by hidden pointer in Win64 x64 ABI).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct DispatcherQueueOptions {
    pub dw_size: u32,
    pub thread_type: i32,
    pub apartment_type: i32,
}

const _: () = assert!(std::mem::size_of::<DispatcherQueueOptions>() == 12);

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static NEXT_ASYNC_ID: AtomicU32 = AtomicU32::new(1);
static NEXT_TOKEN: AtomicI64 = AtomicI64::new(1);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_IAsyncInfo, "IAsyncInfo");
        name_iid(IID_IAsyncAction, "IAsyncAction");
        name_iid(IID_IDispatcherQueue, "IDispatcherQueue");
        name_iid(IID_IDispatcherQueue2, "IDispatcherQueue2");
        name_iid(IID_IDispatcherQueueController, "IDispatcherQueueController");
        name_iid(
            IID_IDispatcherQueueControllerStatics,
            "IDispatcherQueueControllerStatics",
        );
        name_iid(IID_IDispatcherQueueStatics, "IDispatcherQueueStatics");
        name_iid(IID_IDispatcherQueueTimer, "IDispatcherQueueTimer");
    });
}

unsafe fn write_iids_out(iids: &[Guid], count_out: *mut u32, iids_out: *mut *mut Guid) -> HRESULT {
    if count_out.is_null() || iids_out.is_null() {
        return E_POINTER;
    }
    let bytes = iids.len() * std::mem::size_of::<Guid>();
    let mem = CoTaskMemAlloc(bytes) as *mut Guid;
    if mem.is_null() {
        std::ptr::write_unaligned(count_out, 0);
        std::ptr::write_unaligned(iids_out, std::ptr::null_mut());
        return E_OUTOFMEMORY;
    }
    for (i, g) in iids.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), *g);
    }
    std::ptr::write_unaligned(count_out, iids.len() as u32);
    std::ptr::write_unaligned(iids_out, mem);
    S_OK
}

unsafe fn write_hstring_out(s: &str, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(s) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

// ---------------------------------------------------------------------------
// IAsyncAction + IAsyncInfo (used by ShutdownQueueAsync)
// ---------------------------------------------------------------------------

struct AsyncActionState {
    id: u32,
    status: u32,
    hr: HRESULT,
    handler_set: bool,
    handler: Option<ComPtr>,
}

#[repr(C)]
struct AsyncActionObj {
    action_vtbl: *const usize,
    info_vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<AsyncActionState>,
}

impl AsyncActionObj {
    unsafe fn from_info(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, info_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe fn create_completed_async_action(result_hr: HRESULT) -> *mut c_void {
    register_iid_names();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let status = if result_hr < 0 {
        ASYNC_STATUS_ERROR
    } else {
        ASYNC_STATUS_COMPLETED
    };
    let obj = Box::new(AsyncActionObj {
        action_vtbl: async_action_vtbl(),
        info_vtbl: async_info_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(AsyncActionState {
            id: NEXT_ASYNC_ID.fetch_add(1, Ordering::Relaxed),
            status,
            hr: result_hr,
            handler_set: false,
            handler: None,
        }),
    });
    Box::into_raw(obj) as *mut c_void
}

unsafe extern "win64" fn async_action_qi(
    this: *mut AsyncActionObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IAsyncAction
    {
        async_action_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IAsyncInfo {
        async_action_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).info_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn async_action_add_ref(this: *mut AsyncActionObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn async_action_release(this: *mut AsyncActionObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let handler_to_drop = {
            let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
            st.handler.take()
        };
        drop(handler_to_drop);
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn async_action_get_iids(
    this: *mut AsyncActionObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[IID_IAsyncAction, IID_IAsyncInfo], count_out, iids_out)
}

unsafe extern "win64" fn async_action_get_runtime_class_name(
    this: *mut AsyncActionObj,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_ASYNC_ACTION, class_name)
}

unsafe extern "win64" fn async_action_get_trust_level(
    this: *mut AsyncActionObj,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn async_action_put_completed(
    this: *mut AsyncActionObj,
    handler: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    // Retain outside lock if non-null, then swap under lock; invoke outside lock.
    let mut retained = ComPtr::retain(handler);
    let invoke_now: Option<(ComPtr, u32)>;
    let hr: HRESULT;
    {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.status == ASYNC_STATUS_CLOSED {
            hr = E_ILLEGAL_METHOD_CALL;
            invoke_now = None;
        } else if st.handler_set {
            hr = E_ILLEGAL_DELEGATE_ASSIGNMENT;
            invoke_now = None;
        } else {
            st.handler_set = true;
            if let Some(h) = retained.take() {
                if st.status > ASYNC_STATUS_STARTED {
                    invoke_now = Some((h, st.status));
                } else {
                    st.handler = Some(h);
                    invoke_now = None;
                }
            } else {
                invoke_now = None;
            }
            hr = S_OK;
        }
    }
    // Release unused retained pointer on error path outside lock.
    drop(retained);
    if hr < 0 {
        return hr;
    }
    if let Some((h, status)) = invoke_now {
        // IAsyncActionCompletedHandler::Invoke is vtable slot 3: (this, action, status)
        let _ = com_call_slot(h.as_ptr(), 3, this as u64, status as u64, 0);
        drop(h);
    }
    S_OK
}

unsafe extern "win64" fn async_action_get_completed(
    this: *mut AsyncActionObj,
    out_handler: *mut *mut c_void,
) -> HRESULT {
    if out_handler.is_null() {
        return E_POINTER;
    }
    write_null_out(out_handler);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (hr, ptr_to_addref) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.status == ASYNC_STATUS_CLOSED {
            (E_ILLEGAL_METHOD_CALL, std::ptr::null_mut())
        } else {
            (
                S_OK,
                st.handler
                    .as_ref()
                    .map_or(std::ptr::null_mut(), |h| h.as_ptr()),
            )
        }
    };
    if hr == S_OK && !ptr_to_addref.is_null() {
        com_call_add_ref(ptr_to_addref);
        std::ptr::write_unaligned(out_handler, ptr_to_addref);
    }
    hr
}

unsafe extern "win64" fn async_action_get_results(this: *mut AsyncActionObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.status == ASYNC_STATUS_COMPLETED || st.status == ASYNC_STATUS_ERROR {
        st.hr
    } else {
        E_ILLEGAL_METHOD_CALL
    }
}

unsafe extern "win64" fn async_info_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    async_action_qi(AsyncActionObj::from_info(iface), riid, ppv)
}

unsafe extern "win64" fn async_info_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    async_action_add_ref(AsyncActionObj::from_info(iface))
}

unsafe extern "win64" fn async_info_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    async_action_release(AsyncActionObj::from_info(iface))
}

unsafe extern "win64" fn async_info_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    async_action_get_iids(AsyncActionObj::from_info(iface), count_out, iids_out)
}

unsafe extern "win64" fn async_info_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    async_action_get_runtime_class_name(AsyncActionObj::from_info(iface), class_name)
}

unsafe extern "win64" fn async_info_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    async_action_get_trust_level(AsyncActionObj::from_info(iface), trust_level)
}

unsafe extern "win64" fn async_info_get_id(iface: *mut c_void, id: *mut u32) -> HRESULT {
    if id.is_null() {
        return E_POINTER;
    }
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = AsyncActionObj::from_info(iface);
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(id, st.id);
    if st.status == ASYNC_STATUS_CLOSED {
        E_ILLEGAL_METHOD_CALL
    } else {
        S_OK
    }
}

unsafe extern "win64" fn async_info_get_status(iface: *mut c_void, status: *mut u32) -> HRESULT {
    if status.is_null() {
        return E_POINTER;
    }
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = AsyncActionObj::from_info(iface);
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(status, st.status);
    if st.status == ASYNC_STATUS_CLOSED {
        E_ILLEGAL_METHOD_CALL
    } else {
        S_OK
    }
}

unsafe extern "win64" fn async_info_get_error_code(
    iface: *mut c_void,
    error_code: *mut HRESULT,
) -> HRESULT {
    if error_code.is_null() {
        return E_POINTER;
    }
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = AsyncActionObj::from_info(iface);
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.status == ASYNC_STATUS_CLOSED {
        std::ptr::write_unaligned(error_code, E_ILLEGAL_METHOD_CALL);
        E_ILLEGAL_METHOD_CALL
    } else {
        std::ptr::write_unaligned(error_code, st.hr);
        S_OK
    }
}

unsafe extern "win64" fn async_info_cancel(iface: *mut c_void) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = AsyncActionObj::from_info(iface);
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.status == ASYNC_STATUS_CLOSED {
        E_ILLEGAL_METHOD_CALL
    } else {
        if st.status == ASYNC_STATUS_STARTED {
            st.status = ASYNC_STATUS_CANCELED;
        }
        S_OK
    }
}

unsafe extern "win64" fn async_info_close(iface: *mut c_void) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = AsyncActionObj::from_info(iface);
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.status == ASYNC_STATUS_STARTED {
        E_ILLEGAL_STATE_CHANGE
    } else {
        st.status = ASYNC_STATUS_CLOSED;
        S_OK
    }
}

fn async_action_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            async_action_qi as *const () as usize,
            async_action_add_ref as *const () as usize,
            async_action_release as *const () as usize,
            async_action_get_iids as *const () as usize,
            async_action_get_runtime_class_name as *const () as usize,
            async_action_get_trust_level as *const () as usize,
            async_action_put_completed as *const () as usize,
            async_action_get_completed as *const () as usize,
            async_action_get_results as *const () as usize,
        ]
    })
}

fn async_info_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            async_info_qi as *const () as usize,
            async_info_add_ref as *const () as usize,
            async_info_release as *const () as usize,
            async_info_get_iids as *const () as usize,
            async_info_get_runtime_class_name as *const () as usize,
            async_info_get_trust_level as *const () as usize,
            async_info_get_id as *const () as usize,
            async_info_get_status as *const () as usize,
            async_info_get_error_code as *const () as usize,
            async_info_cancel as *const () as usize,
            async_info_close as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IDispatcherQueueTimer
// ---------------------------------------------------------------------------

struct TimerState {
    interval_100ns: i64,
    is_running: bool,
    is_repeating: bool,
    handlers: Vec<(i64, ComPtr)>,
}

#[repr(C)]
struct DispatcherQueueTimerObj {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<TimerState>,
}

unsafe fn create_dispatcher_queue_timer() -> *mut c_void {
    register_iid_names();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(DispatcherQueueTimerObj {
        vtbl: timer_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(TimerState {
            interval_100ns: 0,
            is_running: false,
            is_repeating: true,
            handlers: Vec::new(),
        }),
    })) as *mut c_void
}

unsafe extern "win64" fn timer_qi(
    this: *mut DispatcherQueueTimerObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IDispatcherQueueTimer
    {
        timer_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn timer_add_ref(this: *mut DispatcherQueueTimerObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn timer_release(this: *mut DispatcherQueueTimerObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let handlers = {
            let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut st.handlers)
        };
        drop(handlers);
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn timer_get_iids(
    this: *mut DispatcherQueueTimerObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[IID_IDispatcherQueueTimer], count_out, iids_out)
}

unsafe extern "win64" fn timer_get_runtime_class_name(
    this: *mut DispatcherQueueTimerObj,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_TIMER, class_name)
}

unsafe extern "win64" fn timer_get_trust_level(
    this: *mut DispatcherQueueTimerObj,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn timer_get_interval(
    this: *mut DispatcherQueueTimerObj,
    value: *mut i64,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(value, st.interval_100ns);
    S_OK
}

unsafe extern "win64" fn timer_put_interval(
    this: *mut DispatcherQueueTimerObj,
    value: i64,
) -> HRESULT {
    if this.is_null() || value < 0 {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.interval_100ns = value;
    S_OK
}

unsafe extern "win64" fn timer_get_is_running(
    this: *mut DispatcherQueueTimerObj,
    value: *mut u8,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(value, st.is_running as u8);
    S_OK
}

unsafe extern "win64" fn timer_get_is_repeating(
    this: *mut DispatcherQueueTimerObj,
    value: *mut u8,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(value, st.is_repeating as u8);
    S_OK
}

unsafe extern "win64" fn timer_put_is_repeating(
    this: *mut DispatcherQueueTimerObj,
    value: u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.is_repeating = value != 0;
    S_OK
}

unsafe extern "win64" fn timer_start(this: *mut DispatcherQueueTimerObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.is_running = true;
    S_OK
}

unsafe extern "win64" fn timer_stop(this: *mut DispatcherQueueTimerObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.is_running = false;
    S_OK
}

unsafe extern "win64" fn timer_add_tick(
    this: *mut DispatcherQueueTimerObj,
    handler: *mut c_void,
    token_out: *mut i64,
) -> HRESULT {
    if token_out.is_null() {
        return E_POINTER;
    }
    if this.is_null() || handler.is_null() {
        return E_INVALIDARG;
    }
    let Some(retained) = ComPtr::retain(handler) else {
        return E_INVALIDARG;
    };
    let tok = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.handlers.push((tok, retained));
    }
    std::ptr::write_unaligned(token_out, tok);
    S_OK
}

unsafe extern "win64" fn timer_remove_tick(
    this: *mut DispatcherQueueTimerObj,
    token: i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.handlers
            .iter()
            .position(|(t, _)| *t == token)
            .map(|idx| st.handlers.remove(idx).1)
    };
    drop(removed);
    S_OK
}

fn timer_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            timer_qi as *const () as usize,
            timer_add_ref as *const () as usize,
            timer_release as *const () as usize,
            timer_get_iids as *const () as usize,
            timer_get_runtime_class_name as *const () as usize,
            timer_get_trust_level as *const () as usize,
            timer_get_interval as *const () as usize,
            timer_put_interval as *const () as usize,
            timer_get_is_running as *const () as usize,
            timer_get_is_repeating as *const () as usize,
            timer_put_is_repeating as *const () as usize,
            timer_start as *const () as usize,
            timer_stop as *const () as usize,
            timer_add_tick as *const () as usize,
            timer_remove_tick as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Shared DispatcherQueue core + IDispatcherQueue / IDispatcherQueue2
// ---------------------------------------------------------------------------

struct QueuedTask {
    priority: i32,
    callback: ComPtr,
}

struct QueueState {
    owner_thread: Option<ThreadId>,
    wake_enabled: bool,
    shutting_down: bool,
    tasks: VecDeque<QueuedTask>,
    shutdown_starting: Vec<(i64, ComPtr)>,
    shutdown_completed: Vec<(i64, ComPtr)>,
    worker: Option<JoinHandle<()>>,
}

struct QueueCore {
    mu: Mutex<QueueState>,
    cv: Condvar,
    owner_queue: Option<std::sync::Weak<crate::user32::message::Queue>>,
    wake_id: u64,
}

impl QueueCore {
    fn new(owner_thread: Option<ThreadId>) -> Arc<Self> {
        Arc::new(Self {
            owner_queue: owner_thread.map(|_| Arc::downgrade(&crate::user32::message::current_queue())),
            wake_id: crate::wait_trace::next_object_id(),
            mu: Mutex::new(QueueState {
                owner_thread,
                wake_enabled: true,
                shutting_down: false,
                tasks: VecDeque::new(),
                shutdown_starting: Vec::new(),
                shutdown_completed: Vec::new(),
                worker: None,
            }),
            cv: Condvar::new(),
        })
    }

    fn start_dedicated_worker(self: &Arc<Self>) {
        let core = Arc::clone(self);
        let handle = thread::Builder::new()
            .name("dispatcher-queue".to_string())
            .spawn(move || {
                {
                    let mut st = core.mu.lock().unwrap_or_else(|e| e.into_inner());
                    st.owner_thread = Some(thread::current().id());
                    core.cv.notify_all();
                }
                loop {
                    let task = {
                        let mut st = core.mu.lock().unwrap_or_else(|e| e.into_inner());
                        while st.tasks.is_empty() && !st.shutting_down {
                            st = core.cv.wait(st).unwrap_or_else(|e| e.into_inner());
                        }
                        if let Some(t) = st.tasks.pop_front() {
                            Some(t)
                        } else if st.shutting_down {
                            None
                        } else {
                            continue;
                        }
                    };
                    match task {
                        Some(t) => {
                            // DispatcherQueueHandler::Invoke is slot 3: HRESULT Invoke(this)
                            unsafe {
                                let _ = com_call_slot(t.callback.as_ptr(), 3, 0, 0, 0);
                            }
                            drop(t);
                        }
                        None => break,
                    }
                }
            });
        if let Ok(h) = handle {
            let mut st = self.mu.lock().unwrap_or_else(|e| e.into_inner());
            st.worker = Some(h);
            while st.owner_thread.is_none() {
                st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    fn port(&self) -> Option<Arc<crate::kernel32::file::IoCompletionPort>> {
        self.owner_queue.as_ref()?.upgrade()?.dispatcher_port.get().cloned()
    }

    fn enqueue(&self, priority: i32, callback: ComPtr) -> bool {
        let mut st = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutting_down {
            drop(st);
            drop(callback);
            return false;
        }
        // Higher priority inserts ahead of lower-priority items while keeping FIFO within priority.
        let pos = st
            .tasks
            .iter()
            .position(|t| t.priority < priority)
            .unwrap_or(st.tasks.len());
        st.tasks.insert(pos, QueuedTask { priority, callback });
        if st.wake_enabled {
            if let Some(port) = self.port() {
                port.wake_dispatcher(self.wake_id);
            }
        }
        self.cv.notify_one();
        true
    }

    fn shutdown(&self, queue_iface: *mut c_void) {
        let (starting_handlers, worker, owner_tid) = {
            let mut st = self.mu.lock().unwrap_or_else(|e| e.into_inner());
            if st.shutting_down {
                return;
            }
            st.shutting_down = true;
            if let Some(port) = self.port() {
                port.remove_dispatcher_wake(self.wake_id);
            }
            let starting = std::mem::take(&mut st.shutdown_starting);
            let worker = st.worker.take();
            let tid = st.owner_thread;
            self.cv.notify_all();
            (starting, worker, tid)
        };

        for (_, h) in starting_handlers {
            // TypedEventHandler::Invoke is slot 3: (this, sender, args)
            unsafe {
                let _ = com_call_slot(h.as_ptr(), 3, queue_iface as u64, 0, 0);
            }
            drop(h);
        }

        if let Some(handle) = worker {
            if owner_tid != Some(thread::current().id()) {
                let _ = handle.join();
            }
        } else {
            // Current-thread queue: drain remaining queued callbacks now before completing shutdown.
            loop {
                let next = {
                    let mut st = self.mu.lock().unwrap_or_else(|e| e.into_inner());
                    st.tasks.pop_front()
                };
                match next {
                    Some(t) => {
                        unsafe {
                            let _ = com_call_slot(t.callback.as_ptr(), 3, 0, 0, 0);
                        }
                        drop(t);
                    }
                    None => break,
                }
            }
        }

        let (completed_handlers, leftover_starting) = {
            let mut st = self.mu.lock().unwrap_or_else(|e| e.into_inner());
            let completed = std::mem::take(&mut st.shutdown_completed);
            let ls = std::mem::take(&mut st.shutdown_starting);
            (completed, ls)
        };

        for (_, h) in completed_handlers {
            unsafe {
                let _ = com_call_slot(h.as_ptr(), 3, queue_iface as u64, 0, 0);
            }
            drop(h);
        }
        drop(leftover_starting);
    }
}

#[repr(C)]
struct DispatcherQueueObj {
    queue_vtbl: *const usize,
    queue2_vtbl: *const usize,
    refs: AtomicU32,
    core: Arc<QueueCore>,
}

impl DispatcherQueueObj {
    unsafe fn from_queue2(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, queue2_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe fn create_dispatcher_queue_obj(core: Arc<QueueCore>) -> *mut DispatcherQueueObj {
    register_iid_names();
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(DispatcherQueueObj {
        queue_vtbl: dispatcher_queue_vtbl(),
        queue2_vtbl: dispatcher_queue2_vtbl(),
        refs: AtomicU32::new(1),
        core,
    }))
}

thread_local! {
    static THREAD_DISPATCHER_QUEUE: RefCell<Option<ComPtr>> = const { RefCell::new(None) };
}

pub(crate) enum CompletionAction {
    Attach,
    Cancel,
    Rearm,
    Remove,
    Drain,
}

/// Only current-thread DispatcherQueues participate. Do not hold a TLS borrow,
/// the dispatcher lock or the IOCP lock across an application callback.
pub(crate) fn dispatcher_completion(action: CompletionAction) -> bool {
    use CompletionAction::*;
    let core = THREAD_DISPATCHER_QUEUE.with(|slot| {
        let queue = slot.borrow();
        let ptr = queue.as_ref()?.as_ptr().cast::<DispatcherQueueObj>();
        // TLS retains an object constructed by create_dispatcher_queue_obj.
        Some(unsafe { Arc::clone(&(*ptr).core) })
    });
    let Some(core) = core else { return false };
    let Some(port) = core.port() else { return false };
    let mut st = core.mu.lock().unwrap();
    if st.shutting_down || st.owner_thread != Some(thread::current().id()) {
        return false;
    }
    match action {
        Attach | Rearm => {
            if matches!(action, Rearm) {
                st.wake_enabled = true;
            }
            if st.wake_enabled && !st.tasks.is_empty() {
                port.wake_dispatcher(core.wake_id);
            }
        }
        Cancel => {
            st.wake_enabled = false;
            port.remove_dispatcher_wake(core.wake_id);
        }
        Remove => return port.remove_dispatcher_wake(core.wake_id),
        Drain => {
            port.remove_dispatcher_wake(core.wake_id);
            // Process a snapshot. Reentrant enqueues signal the next batch.
            let batch = std::mem::take(&mut st.tasks);
            drop(st);
            for task in batch {
                unsafe { com_call_slot(task.callback.as_ptr(), 3, 0, 0, 0); }
            }
        }
    }
    true
}

unsafe extern "win64" fn queue_qi(
    this: *mut DispatcherQueueObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IDispatcherQueue
    {
        queue_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IDispatcherQueue2 {
        queue_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).queue2_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn queue_add_ref(this: *mut DispatcherQueueObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn queue_release(this: *mut DispatcherQueueObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn queue_get_iids(
    this: *mut DispatcherQueueObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[IID_IDispatcherQueue, IID_IDispatcherQueue2], count_out, iids_out)
}

unsafe extern "win64" fn queue_get_runtime_class_name(
    this: *mut DispatcherQueueObj,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_QUEUE, class_name)
}

unsafe extern "win64" fn queue_get_trust_level(
    this: *mut DispatcherQueueObj,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn queue_create_timer(
    this: *mut DispatcherQueueObj,
    result: *mut *mut c_void,
) -> HRESULT {
    if result.is_null() {
        return E_POINTER;
    }
    write_null_out(result);
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(result, create_dispatcher_queue_timer());
    S_OK
}

unsafe extern "win64" fn queue_try_enqueue(
    this: *mut DispatcherQueueObj,
    callback: *mut c_void,
    result: *mut u8,
) -> HRESULT {
    queue_try_enqueue_with_priority(this, 0, callback, result)
}

unsafe extern "win64" fn queue_try_enqueue_with_priority(
    this: *mut DispatcherQueueObj,
    priority: i32,
    callback: *mut c_void,
    result: *mut u8,
) -> HRESULT {
    if result.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(result, 0);
    if this.is_null() || callback.is_null() {
        return E_INVALIDARG;
    }
    let Some(retained) = ComPtr::retain(callback) else {
        return E_INVALIDARG;
    };
    let queued = (*this).core.enqueue(priority, retained);
    std::ptr::write_unaligned(result, queued as u8);
    S_OK
}

unsafe extern "win64" fn queue_add_shutdown_starting(
    this: *mut DispatcherQueueObj,
    handler: *mut c_void,
    token_out: *mut i64,
) -> HRESULT {
    if token_out.is_null() {
        return E_POINTER;
    }
    if this.is_null() || handler.is_null() {
        return E_INVALIDARG;
    }
    let Some(retained) = ComPtr::retain(handler) else {
        return E_INVALIDARG;
    };
    let tok = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    {
        let core = &(*this).core;
        let mut st = core.mu.lock().unwrap_or_else(|e| e.into_inner());
        st.shutdown_starting.push((tok, retained));
    }
    std::ptr::write_unaligned(token_out, tok);
    S_OK
}

unsafe extern "win64" fn queue_remove_shutdown_starting(
    this: *mut DispatcherQueueObj,
    token: i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let core = &(*this).core;
        let mut st = core.mu.lock().unwrap_or_else(|e| e.into_inner());
        st.shutdown_starting
            .iter()
            .position(|(t, _)| *t == token)
            .map(|idx| st.shutdown_starting.remove(idx).1)
    };
    drop(removed);
    S_OK
}

unsafe extern "win64" fn queue_add_shutdown_completed(
    this: *mut DispatcherQueueObj,
    handler: *mut c_void,
    token_out: *mut i64,
) -> HRESULT {
    if token_out.is_null() {
        return E_POINTER;
    }
    if this.is_null() || handler.is_null() {
        return E_INVALIDARG;
    }
    let Some(retained) = ComPtr::retain(handler) else {
        return E_INVALIDARG;
    };
    let tok = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    {
        let core = &(*this).core;
        let mut st = core.mu.lock().unwrap_or_else(|e| e.into_inner());
        st.shutdown_completed.push((tok, retained));
    }
    std::ptr::write_unaligned(token_out, tok);
    S_OK
}

unsafe extern "win64" fn queue_remove_shutdown_completed(
    this: *mut DispatcherQueueObj,
    token: i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let core = &(*this).core;
        let mut st = core.mu.lock().unwrap_or_else(|e| e.into_inner());
        st.shutdown_completed
            .iter()
            .position(|(t, _)| *t == token)
            .map(|idx| st.shutdown_completed.remove(idx).1)
    };
    drop(removed);
    S_OK
}

unsafe extern "win64" fn queue2_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    queue_qi(DispatcherQueueObj::from_queue2(iface), riid, ppv)
}

unsafe extern "win64" fn queue2_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    queue_add_ref(DispatcherQueueObj::from_queue2(iface))
}

unsafe extern "win64" fn queue2_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    queue_release(DispatcherQueueObj::from_queue2(iface))
}

unsafe extern "win64" fn queue2_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    queue_get_iids(DispatcherQueueObj::from_queue2(iface), count_out, iids_out)
}

unsafe extern "win64" fn queue2_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    queue_get_runtime_class_name(DispatcherQueueObj::from_queue2(iface), class_name)
}

unsafe extern "win64" fn queue2_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    queue_get_trust_level(DispatcherQueueObj::from_queue2(iface), trust_level)
}

unsafe extern "win64" fn queue2_get_has_thread_access(
    iface: *mut c_void,
    value: *mut u8,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = DispatcherQueueObj::from_queue2(iface);
    let has_access = {
        let core = &(*this).core;
        let st = core.mu.lock().unwrap_or_else(|e| e.into_inner());
        st.owner_thread == Some(thread::current().id())
    };
    std::ptr::write_unaligned(value, has_access as u8);
    S_OK
}

fn dispatcher_queue_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            queue_qi as *const () as usize,
            queue_add_ref as *const () as usize,
            queue_release as *const () as usize,
            queue_get_iids as *const () as usize,
            queue_get_runtime_class_name as *const () as usize,
            queue_get_trust_level as *const () as usize,
            queue_create_timer as *const () as usize,
            queue_try_enqueue as *const () as usize,
            queue_try_enqueue_with_priority as *const () as usize,
            queue_add_shutdown_starting as *const () as usize,
            queue_remove_shutdown_starting as *const () as usize,
            queue_add_shutdown_completed as *const () as usize,
            queue_remove_shutdown_completed as *const () as usize,
        ]
    })
}

fn dispatcher_queue2_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            queue2_qi as *const () as usize,
            queue2_add_ref as *const () as usize,
            queue2_release as *const () as usize,
            queue2_get_iids as *const () as usize,
            queue2_get_runtime_class_name as *const () as usize,
            queue2_get_trust_level as *const () as usize,
            queue2_get_has_thread_access as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IDispatcherQueueController
// ---------------------------------------------------------------------------

#[repr(C)]
struct DispatcherQueueControllerObj {
    vtbl: *const usize,
    refs: AtomicU32,
    queue: *mut DispatcherQueueObj,
    bind_current_thread: bool,
}

unsafe fn create_controller_internal(
    thread_type: i32,
    queue_controller: *mut *mut c_void,
) -> HRESULT {
    register_iid_names();
    let (core, bind_current) = if thread_type == DQTYPE_THREAD_DEDICATED {
        let c = QueueCore::new(None);
        c.start_dedicated_worker();
        (c, false)
    } else {
        (QueueCore::new(Some(thread::current().id())), true)
    };
    let queue_obj = create_dispatcher_queue_obj(core);
    if bind_current {
        if let Some(cp) = ComPtr::retain(queue_obj as *mut c_void) {
            THREAD_DISPATCHER_QUEUE.with(|cell| {
                *cell.borrow_mut() = Some(cp);
            });
        }
    }
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let ctrl = Box::into_raw(Box::new(DispatcherQueueControllerObj {
        vtbl: controller_vtbl(),
        refs: AtomicU32::new(1),
        queue: queue_obj,
        bind_current_thread: bind_current,
    }));
    std::ptr::write_unaligned(queue_controller, ctrl as *mut c_void);
    S_OK
}

unsafe extern "win64" fn controller_qi(
    this: *mut DispatcherQueueControllerObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IDispatcherQueueController
    {
        controller_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn controller_add_ref(this: *mut DispatcherQueueControllerObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn controller_release(this: *mut DispatcherQueueControllerObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let queue = (*this).queue;
        let bind_current = (*this).bind_current_thread;
        if !queue.is_null() {
            (*queue).core.shutdown(queue as *mut c_void);
            if bind_current {
                THREAD_DISPATCHER_QUEUE.with(|cell| {
                    let should_clear = cell
                        .borrow()
                        .as_ref()
                        .is_some_and(|p| p.as_ptr() == queue as *mut c_void);
                    if should_clear {
                        *cell.borrow_mut() = None;
                    }
                });
            }
            com_call_release(queue as *mut c_void);
        }
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn controller_get_iids(
    this: *mut DispatcherQueueControllerObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[IID_IDispatcherQueueController], count_out, iids_out)
}

unsafe extern "win64" fn controller_get_runtime_class_name(
    this: *mut DispatcherQueueControllerObj,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_CONTROLLER, class_name)
}

unsafe extern "win64" fn controller_get_trust_level(
    this: *mut DispatcherQueueControllerObj,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn controller_get_dispatcher_queue(
    this: *mut DispatcherQueueControllerObj,
    value: *mut *mut c_void,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    write_null_out(value);
    if this.is_null() || (*this).queue.is_null() {
        return E_INVALIDARG;
    }
    queue_add_ref((*this).queue);
    std::ptr::write_unaligned(value, (*this).queue as *mut c_void);
    S_OK
}

unsafe extern "win64" fn controller_shutdown_queue_async(
    this: *mut DispatcherQueueControllerObj,
    operation: *mut *mut c_void,
) -> HRESULT {
    if operation.is_null() {
        return E_POINTER;
    }
    write_null_out(operation);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let queue = (*this).queue;
    if !queue.is_null() {
        (*queue).core.shutdown(queue as *mut c_void);
        if (*this).bind_current_thread {
            THREAD_DISPATCHER_QUEUE.with(|cell| {
                let should_clear = cell
                    .borrow()
                    .as_ref()
                    .is_some_and(|p| p.as_ptr() == queue as *mut c_void);
                if should_clear {
                    *cell.borrow_mut() = None;
                }
            });
        }
    }
    std::ptr::write_unaligned(operation, create_completed_async_action(S_OK));
    S_OK
}

fn controller_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            controller_qi as *const () as usize,
            controller_add_ref as *const () as usize,
            controller_release as *const () as usize,
            controller_get_iids as *const () as usize,
            controller_get_runtime_class_name as *const () as usize,
            controller_get_trust_level as *const () as usize,
            controller_get_dispatcher_queue as *const () as usize,
            controller_shutdown_queue_async as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Activation Factories (DispatcherQueueController & DispatcherQueue)
// ---------------------------------------------------------------------------

#[repr(C)]
struct ControllerFactory {
    factory_vtbl: *const usize,
    statics_vtbl: *const usize,
    refs: AtomicU32,
}

impl ControllerFactory {
    unsafe fn from_statics(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, statics_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn ctrl_factory_qi(
    this: *mut ControllerFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        ctrl_factory_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IDispatcherQueueControllerStatics {
        ctrl_factory_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).statics_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn ctrl_factory_add_ref(this: *mut ControllerFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn ctrl_factory_release(this: *mut ControllerFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn ctrl_factory_get_iids(
    this: *mut ControllerFactory,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(
        &[IID_IActivationFactory, IID_IDispatcherQueueControllerStatics],
        count_out,
        iids_out,
    )
}

unsafe extern "win64" fn ctrl_factory_get_runtime_class_name(
    this: *mut ControllerFactory,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_CONTROLLER, class_name)
}

unsafe extern "win64" fn ctrl_factory_get_trust_level(
    this: *mut ControllerFactory,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn ctrl_factory_activate_instance(
    _this: *mut ControllerFactory,
    instance: *mut *mut c_void,
) -> HRESULT {
    if instance.is_null() {
        return E_POINTER;
    }
    write_null_out(instance);
    E_NOTIMPL
}

unsafe extern "win64" fn ctrl_statics_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    ctrl_factory_qi(ControllerFactory::from_statics(iface), riid, ppv)
}

unsafe extern "win64" fn ctrl_statics_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    ctrl_factory_add_ref(ControllerFactory::from_statics(iface))
}

unsafe extern "win64" fn ctrl_statics_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    ctrl_factory_release(ControllerFactory::from_statics(iface))
}

unsafe extern "win64" fn ctrl_statics_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    ctrl_factory_get_iids(ControllerFactory::from_statics(iface), count_out, iids_out)
}

unsafe extern "win64" fn ctrl_statics_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    ctrl_factory_get_runtime_class_name(ControllerFactory::from_statics(iface), class_name)
}

unsafe extern "win64" fn ctrl_statics_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    ctrl_factory_get_trust_level(ControllerFactory::from_statics(iface), trust_level)
}

unsafe extern "win64" fn ctrl_statics_create_on_dedicated_thread(
    iface: *mut c_void,
    result: *mut *mut c_void,
) -> HRESULT {
    if result.is_null() {
        return E_POINTER;
    }
    write_null_out(result);
    if iface.is_null() {
        return E_INVALIDARG;
    }
    create_controller_internal(DQTYPE_THREAD_DEDICATED, result)
}

fn ctrl_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ctrl_factory_qi as *const () as usize,
            ctrl_factory_add_ref as *const () as usize,
            ctrl_factory_release as *const () as usize,
            ctrl_factory_get_iids as *const () as usize,
            ctrl_factory_get_runtime_class_name as *const () as usize,
            ctrl_factory_get_trust_level as *const () as usize,
            ctrl_factory_activate_instance as *const () as usize,
        ]
    })
}

fn ctrl_statics_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ctrl_statics_qi as *const () as usize,
            ctrl_statics_add_ref as *const () as usize,
            ctrl_statics_release as *const () as usize,
            ctrl_statics_get_iids as *const () as usize,
            ctrl_statics_get_runtime_class_name as *const () as usize,
            ctrl_statics_get_trust_level as *const () as usize,
            ctrl_statics_create_on_dedicated_thread as *const () as usize,
        ]
    })
}

#[repr(C)]
struct QueueFactory {
    factory_vtbl: *const usize,
    statics_vtbl: *const usize,
    refs: AtomicU32,
}

impl QueueFactory {
    unsafe fn from_statics(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, statics_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn q_factory_qi(
    this: *mut QueueFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        q_factory_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IDispatcherQueueStatics {
        q_factory_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).statics_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn q_factory_add_ref(this: *mut QueueFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn q_factory_release(this: *mut QueueFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn q_factory_get_iids(
    this: *mut QueueFactory,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(
        &[IID_IActivationFactory, IID_IDispatcherQueueStatics],
        count_out,
        iids_out,
    )
}

unsafe extern "win64" fn q_factory_get_runtime_class_name(
    this: *mut QueueFactory,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_QUEUE, class_name)
}

unsafe extern "win64" fn q_factory_get_trust_level(
    this: *mut QueueFactory,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn q_factory_activate_instance(
    _this: *mut QueueFactory,
    instance: *mut *mut c_void,
) -> HRESULT {
    if instance.is_null() {
        return E_POINTER;
    }
    write_null_out(instance);
    E_NOTIMPL
}

unsafe extern "win64" fn q_statics_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    q_factory_qi(QueueFactory::from_statics(iface), riid, ppv)
}

unsafe extern "win64" fn q_statics_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    q_factory_add_ref(QueueFactory::from_statics(iface))
}

unsafe extern "win64" fn q_statics_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    q_factory_release(QueueFactory::from_statics(iface))
}

unsafe extern "win64" fn q_statics_get_iids(
    iface: *mut c_void,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    q_factory_get_iids(QueueFactory::from_statics(iface), count_out, iids_out)
}

unsafe extern "win64" fn q_statics_get_runtime_class_name(
    iface: *mut c_void,
    class_name: *mut usize,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    q_factory_get_runtime_class_name(QueueFactory::from_statics(iface), class_name)
}

unsafe extern "win64" fn q_statics_get_trust_level(
    iface: *mut c_void,
    trust_level: *mut i32,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    q_factory_get_trust_level(QueueFactory::from_statics(iface), trust_level)
}

unsafe extern "win64" fn q_statics_get_for_current_thread(
    iface: *mut c_void,
    result: *mut *mut c_void,
) -> HRESULT {
    if result.is_null() {
        return E_POINTER;
    }
    write_null_out(result);
    if iface.is_null() {
        return E_INVALIDARG;
    }
    GetDispatcherQueueForCurrentThread(result)
}

fn q_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            q_factory_qi as *const () as usize,
            q_factory_add_ref as *const () as usize,
            q_factory_release as *const () as usize,
            q_factory_get_iids as *const () as usize,
            q_factory_get_runtime_class_name as *const () as usize,
            q_factory_get_trust_level as *const () as usize,
            q_factory_activate_instance as *const () as usize,
        ]
    })
}

fn q_statics_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            q_statics_qi as *const () as usize,
            q_statics_add_ref as *const () as usize,
            q_statics_release as *const () as usize,
            q_statics_get_iids as *const () as usize,
            q_statics_get_runtime_class_name as *const () as usize,
            q_statics_get_trust_level as *const () as usize,
            q_statics_get_for_current_thread as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported coremessaging.dll entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateDispatcherQueueController(
    options: *const DispatcherQueueOptions,
    queue_controller: *mut *mut c_void,
) -> HRESULT {
    if queue_controller.is_null() {
        return E_POINTER;
    }
    write_null_out(queue_controller);
    if options.is_null() {
        return E_INVALIDARG;
    }
    let opts = std::ptr::read_unaligned(options);
    if opts.dw_size as usize != std::mem::size_of::<DispatcherQueueOptions>() {
        return E_INVALIDARG;
    }
    if opts.thread_type != DQTYPE_THREAD_DEDICATED && opts.thread_type != DQTYPE_THREAD_CURRENT {
        return E_INVALIDARG;
    }
    if opts.apartment_type != DQTAT_COM_NONE
        && opts.apartment_type != DQTAT_COM_ASTA
        && opts.apartment_type != DQTAT_COM_STA
    {
        return E_INVALIDARG;
    }
    create_controller_internal(opts.thread_type, queue_controller)
}

pub unsafe extern "win64" fn CreateDispatcherQueueForCurrentThread(
    queue_out: *mut *mut c_void,
) -> HRESULT {
    if queue_out.is_null() {
        return E_POINTER;
    }
    write_null_out(queue_out);
    let existing = THREAD_DISPATCHER_QUEUE.with(|cell| cell.borrow().clone());
    if let Some(cp) = existing {
        std::ptr::write_unaligned(queue_out, cp.into_raw());
        return S_OK;
    }
    let core = QueueCore::new(Some(thread::current().id()));
    let queue_obj = create_dispatcher_queue_obj(core);
    if let Some(cp) = ComPtr::retain(queue_obj as *mut c_void) {
        THREAD_DISPATCHER_QUEUE.with(|cell| {
            *cell.borrow_mut() = Some(cp);
        });
    }
    std::ptr::write_unaligned(queue_out, queue_obj as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn GetDispatcherQueueForCurrentThread(
    queue_out: *mut *mut c_void,
) -> HRESULT {
    if queue_out.is_null() {
        return E_POINTER;
    }
    write_null_out(queue_out);
    let existing = THREAD_DISPATCHER_QUEUE.with(|cell| cell.borrow().clone());
    if let Some(cp) = existing {
        std::ptr::write_unaligned(queue_out, cp.into_raw());
    }
    S_OK
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    register_iid_names();
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let name = hstring_to_rust(class_id);
    if name == CLASS_CONTROLLER {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = Box::into_raw(Box::new(ControllerFactory {
            factory_vtbl: ctrl_factory_vtbl(),
            statics_vtbl: ctrl_statics_vtbl(),
            refs: AtomicU32::new(1),
        }));
        std::ptr::write_unaligned(factory, obj as *mut c_void);
        return S_OK;
    }
    if name == CLASS_QUEUE {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = Box::into_raw(Box::new(QueueFactory {
            factory_vtbl: q_factory_vtbl(),
            statics_vtbl: q_statics_vtbl(),
            refs: AtomicU32::new(1),
        }));
        std::ptr::write_unaligned(factory, obj as *mut c_void);
        return S_OK;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn CoreUICallComputeMaximumMessageSize() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn CoreUICallCreateConversationHost() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn CoreUICallCreateEndpointHost() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn CoreUICallCreateEndpointHostWithSendPriority() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn CoreUICallGetAddressOfParameterInBuffer() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn CoreUICallReceive() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn CoreUICallSend() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn CoreUICallSendVaList() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn CoreUIConfigureTestHost() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn CoreUIConfigureUserIntegration() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn CoreUICreate() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn CoreUICreateAnonymousStream() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn CoreUICreateEx() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn CoreUIInitializeTestService() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn CoreUIOpenExisting() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn CoreUIRouteToTestRegistrar() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn CoreUIUninitializeTestService() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn MsgBlobCreateShared() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn MsgBlobCreateStack() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn MsgBufferShare() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn MsgRelease() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn MsgStringCreateShared() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn MsgStringCreateStack() -> HRESULT {
    E_NOTIMPL
}
pub unsafe extern "win64" fn ServiceMain(_argc: u32, _argv: *mut LPWSTR) {}
pub unsafe extern "win64" fn SvchostPushServiceGlobals(_globals: *mut c_void) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};
    use std::sync::atomic::AtomicBool;

    #[repr(C)]
    struct MockHandler {
        vtbl: *const usize,
        refs: AtomicU32,
        invoked: Arc<AtomicBool>,
    }

    unsafe extern "win64" fn mock_qi(
        this: *mut MockHandler,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_IAgileObject {
            mock_add_ref(this);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            write_null_out(ppv);
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_add_ref(this: *mut MockHandler) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn mock_release(this: *mut MockHandler) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }

    unsafe extern "win64" fn mock_invoke(this: *mut MockHandler) -> HRESULT {
        (*this).invoked.store(true, Ordering::Release);
        S_OK
    }

    fn mock_handler_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mock_qi as *const () as usize,
                mock_add_ref as *const () as usize,
                mock_release as *const () as usize,
                mock_invoke as *const () as usize,
            ]
        })
    }

    #[test]
    fn create_dispatcher_queue_controller_validation_and_dedicated_thread() {
        unsafe {
            let mut ctrl: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CreateDispatcherQueueController(std::ptr::null(), std::ptr::null_mut()),
                E_POINTER
            );
            assert_eq!(
                CreateDispatcherQueueController(std::ptr::null(), &mut ctrl),
                E_INVALIDARG
            );

            let bad_size = DispatcherQueueOptions {
                dw_size: 4,
                thread_type: DQTYPE_THREAD_DEDICATED,
                apartment_type: DQTAT_COM_NONE,
            };
            assert_eq!(
                CreateDispatcherQueueController(&bad_size, &mut ctrl),
                E_INVALIDARG
            );

            let bad_type = DispatcherQueueOptions {
                dw_size: 12,
                thread_type: 99,
                apartment_type: DQTAT_COM_NONE,
            };
            assert_eq!(
                CreateDispatcherQueueController(&bad_type, &mut ctrl),
                E_INVALIDARG
            );

            let ok_opts = DispatcherQueueOptions {
                dw_size: 12,
                thread_type: DQTYPE_THREAD_DEDICATED,
                apartment_type: DQTAT_COM_STA,
            };
            assert_eq!(CreateDispatcherQueueController(&ok_opts, &mut ctrl), S_OK);
            assert!(!ctrl.is_null());

            // Fetch IDispatcherQueue (slot 6)
            let mut queue: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(ctrl, 6, &mut queue as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert!(!queue.is_null());

            // QI IDispatcherQueue2 and check HasThreadAccess == false on caller thread
            let mut queue2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(queue, &IID_IDispatcherQueue2, &mut queue2), S_OK);
            let mut has_access: u8 = 1;
            assert_eq!(
                com_call_slot(queue2, 6, &mut has_access as *mut u8 as u64, 0, 0),
                S_OK
            );
            assert_eq!(has_access, 0);
            com_call_release(queue2);

            // Enqueue a callback onto the dedicated thread (TryEnqueue = slot 7)
            let ran = Arc::new(AtomicBool::new(false));
            let handler = Box::into_raw(Box::new(MockHandler {
                vtbl: mock_handler_vtbl(),
                refs: AtomicU32::new(1),
                invoked: Arc::clone(&ran),
            })) as *mut c_void;
            let mut queued: u8 = 0;
            assert_eq!(
                com_call_slot(queue, 7, handler as u64, &mut queued as *mut u8 as u64, 0),
                S_OK
            );
            assert_eq!(queued, 1);
            com_call_release(handler);

            // Register ShutdownStarting (slot 9) & ShutdownCompleted (slot 11) handlers
            let start_ran = Arc::new(AtomicBool::new(false));
            let start_h = Box::into_raw(Box::new(MockHandler {
                vtbl: mock_handler_vtbl(),
                refs: AtomicU32::new(1),
                invoked: Arc::clone(&start_ran),
            })) as *mut c_void;
            let mut start_tok: i64 = 0;
            assert_eq!(
                com_call_slot(
                    queue,
                    9,
                    start_h as u64,
                    &mut start_tok as *mut i64 as u64,
                    0,
                ),
                S_OK
            );
            com_call_release(start_h);

            let comp_ran = Arc::new(AtomicBool::new(false));
            let comp_h = Box::into_raw(Box::new(MockHandler {
                vtbl: mock_handler_vtbl(),
                refs: AtomicU32::new(1),
                invoked: Arc::clone(&comp_ran),
            })) as *mut c_void;
            let mut comp_tok: i64 = 0;
            assert_eq!(
                com_call_slot(
                    queue,
                    11,
                    comp_h as u64,
                    &mut comp_tok as *mut i64 as u64,
                    0,
                ),
                S_OK
            );
            com_call_release(comp_h);

            // ShutdownQueueAsync (slot 7 on controller) waits for worker to drain and returns IAsyncAction
            let mut action: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(ctrl, 7, &mut action as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert!(!action.is_null());
            assert!(ran.load(Ordering::Acquire));
            assert!(start_ran.load(Ordering::Acquire));
            assert!(comp_ran.load(Ordering::Acquire));

            // Verify IAsyncInfo status == Completed (1) and GetResults == S_OK
            let mut async_info: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(action, &IID_IAsyncInfo, &mut async_info), S_OK);
            let mut status: u32 = 99;
            assert_eq!(
                com_call_slot(async_info, 7, &mut status as *mut u32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(status, ASYNC_STATUS_COMPLETED);
            assert_eq!(com_call_slot(action, 8, 0, 0, 0), S_OK);

            // Close and verify subsequent GetResults fails with E_ILLEGAL_METHOD_CALL
            assert_eq!(com_call_slot(async_info, 10, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(action, 8, 0, 0, 0), E_ILLEGAL_METHOD_CALL);

            com_call_release(async_info);
            com_call_release(action);
            com_call_release(queue);
            com_call_release(ctrl);
        }
    }

    #[test]
    fn activation_factory_and_current_thread_queue() {
        unsafe {
            let cname = rust_to_hstring(CLASS_CONTROLLER).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cname, &mut factory), S_OK);
            WindowsDeleteString(cname);

            let mut statics: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(factory, &IID_IDispatcherQueueControllerStatics, &mut statics),
                S_OK
            );

            let mut ctrl: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(statics, 6, &mut ctrl as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert!(!ctrl.is_null());
            com_call_release(ctrl);
            com_call_release(statics);
            com_call_release(factory);

            // Current-thread dispatcher queue via CreateDispatcherQueueController
            let cur_opts = DispatcherQueueOptions {
                dw_size: 12,
                thread_type: DQTYPE_THREAD_CURRENT,
                apartment_type: DQTAT_COM_NONE,
            };
            let mut cur_ctrl: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CreateDispatcherQueueController(&cur_opts, &mut cur_ctrl),
                S_OK
            );
            let mut cur_q: *mut c_void = std::ptr::null_mut();
            assert_eq!(GetDispatcherQueueForCurrentThread(&mut cur_q), S_OK);
            assert!(!cur_q.is_null());

            use crate::misc::win32u::*;
            let port = NtUserInitThreadCoreMessagingIocp(std::ptr::null_mut());
            let other = NtUserGetQueueIocp();
            let io = crate::handles::get_as::<crate::kernel32::file::IoCompletionPort>(other).unwrap();
            assert!(crate::handles::close(port));
            assert!(std::thread::spawn(|| NtUserGetQueueIocp().is_null()).join().unwrap());
            let ran = Arc::new(AtomicBool::new(false));
            let handler = Box::into_raw(Box::new(MockHandler {
                vtbl: mock_handler_vtbl(),
                refs: AtomicU32::new(1),
                invoked: Arc::clone(&ran),
            })) as *mut c_void;
            let mut queued = 0u8;
            assert_eq!(com_call_slot(cur_q, 7, handler as u64, &mut queued as *mut u8 as u64, 0), S_OK);
            com_call_release(handler);
            assert_eq!(queued, 1);
            assert_eq!(io.depth(), 1);
            assert_eq!(NtUserCancelQueueEventCompletionPacket(), 1);
            assert_eq!(io.depth(), 0);
            assert_eq!(NtUserReassociateQueueEventCompletionPacket(), 1);
            assert_eq!(io.depth(), 1);
            assert_eq!(NtUserRemoveQueueCompletion(), 1);
            assert_eq!(NtUserRemoveQueueCompletion(), 0);
            assert!(!ran.load(Ordering::Acquire));
            assert_eq!(NtUserDrainThreadCoreMessagingCompletions(), 1);
            assert!(ran.load(Ordering::Acquire));
            assert!(crate::handles::close(other));

            // CreateTimer (slot 6)
            let mut timer: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cur_q, 6, &mut timer as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            assert!(!timer.is_null());
            assert_eq!(com_call_slot(timer, 7, 10_000_000, 0, 0), S_OK); // put_Interval = 1s
            let mut interval: i64 = 0;
            assert_eq!(
                com_call_slot(timer, 6, &mut interval as *mut i64 as u64, 0, 0),
                S_OK
            );
            assert_eq!(interval, 10_000_000);
            com_call_release(timer);

            com_call_release(cur_q);
            com_call_release(cur_ctrl);
        }
    }

    #[test]
    fn exports_present_in_coremessaging_table() {
        for name in [
            "CreateDispatcherQueueController",
            "CreateDispatcherQueueForCurrentThread",
            "GetDispatcherQueueForCurrentThread",
            "DllGetActivationFactory",
            "DllGetClassObject",
            "DllCanUnloadNow",
        ] {
            assert!(
                crate::lookup("coremessaging.dll", name).is_some(),
                "missing coremessaging.dll export {name}"
            );
        }
    }
}
