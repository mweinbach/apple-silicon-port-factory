// Ported from Wine 11.23 dlls/windows.devices.enumeration/ (LGPL-2.1-or-later)
//! Shared WinRT COM runtime helpers (`IInspectable`, `IAsyncInfo`, `IAsyncOperation<T>`,
//! `IAsyncAction`, `IVectorView<T>`, `IVector<T>`, `IIterable<T>`, `IIterator<T>`,
//! `IMapView<HSTRING, IInspectable*>`, `IReference<u8>`, and `EventTokenTable`).
//!
//! All COM interface callbacks (`AddRef`/`Release`/`Invoke`) are strictly invoked
//! outside any `Mutex` guard, and all guest pointer accesses use `read_unaligned` /
//! `write_unaligned`.

use crate::com::{
    com_call_add_ref, com_call_release, guid, read_guid, register_vtable_once, write_null_out,
    Guid, IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{
    hstring_to_rust, rust_to_hstring, WindowsDeleteString, WindowsDuplicateString,
};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::*;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Standard WinRT HRESULTs, AsyncStatus, and Common IIDs
// ---------------------------------------------------------------------------

pub(crate) const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
pub(crate) const E_BOUNDS: HRESULT = 0x8000_000Bu32 as i32;
#[allow(dead_code)]
pub(crate) const E_CHANGED_STATE: HRESULT = 0x8000_000Cu32 as i32;
pub(crate) const E_ILLEGAL_STATE_CHANGE: HRESULT = 0x8000_000Du32 as i32;
pub(crate) const E_ILLEGAL_METHOD_CALL: HRESULT = 0x8000_000Eu32 as i32;
pub(crate) const E_ILLEGAL_DELEGATE_ASSIGNMENT: HRESULT = 0x8000_0018u32 as i32;

pub(crate) const ASYNC_STATUS_STARTED: i32 = 0;
pub(crate) const ASYNC_STATUS_COMPLETED: i32 = 1;
pub(crate) const ASYNC_STATUS_CANCELED: i32 = 2;
pub(crate) const ASYNC_STATUS_ERROR: i32 = 3;

pub(crate) const IID_IAsyncInfo: Guid = guid("00000036-0000-0000-c000-000000000046");
pub(crate) const IID_IClosable: Guid = guid("30d5a829-7fa4-4026-83bb-d75bae4ea99e");
pub(crate) const IID_IStringable: Guid = guid("96369f54-8eb6-48f0-abce-c1b211e627c3");
pub(crate) const IID_IAsyncAction: Guid = guid("5a648006-843a-4da9-865b-9d26e5dfad7b");
pub(crate) const IID_IVectorView_HSTRING: Guid = guid("2f13c006-a03a-5f69-b090-75a43e33423e");
pub(crate) const IID_IVector_HSTRING: Guid = guid("98b9acc1-4b56-532e-ac73-03d5291cca90");
pub(crate) const IID_IIterable_HSTRING: Guid = guid("e2fcc7c1-3bfc-5a0b-b2b0-72e769d1cb7e");
pub(crate) const IID_IIterator_HSTRING: Guid = guid("8c304ebb-6615-50a4-8829-879ecd443236");
pub(crate) const IID_IMapView_HSTRING_IInspectable: Guid =
    guid("bb78502a-f79d-54fa-92c9-90c5039fdf7e");
pub(crate) const IID_IKeyValuePair_HSTRING_IInspectable: Guid =
    guid("09335560-6c6b-5a26-9348-97b781132b20");
pub(crate) const IID_IIterable_KVP_HSTRING_IInspectable: Guid =
    guid("fe2f3d47-5d47-5499-8374-430c7cda0204");
pub(crate) const IID_IIterator_KVP_HSTRING_IInspectable: Guid =
    guid("5db5fa32-707c-5849-a06b-91c8eb9d10e8");
pub(crate) const IID_IReference_u8: Guid = guid("e5198cc8-2873-55f5-b0a1-84ff9e4aad62");

static NEXT_ASYNC_ID: AtomicU32 = AtomicU32::new(1);
static NEXT_EVENT_TOKEN: AtomicI64 = AtomicI64::new(1);

// ---------------------------------------------------------------------------
// Unaligned HSTRING / IInspectable helpers
// ---------------------------------------------------------------------------

pub(crate) unsafe fn write_hstring_out(s: &str, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(s) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => {
            std::ptr::write_unaligned(out, 0);
            hr
        }
    }
}

pub(crate) unsafe fn write_iids_out(
    iids: &[Guid],
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if count_out.is_null() || iids_out.is_null() {
        return E_POINTER;
    }
    if iids.is_empty() {
        std::ptr::write_unaligned(count_out, 0);
        std::ptr::write_unaligned(iids_out, std::ptr::null_mut());
        return S_OK;
    }
    let bytes = iids.len() * std::mem::size_of::<Guid>();
    let mem = CoTaskMemAlloc(bytes) as *mut Guid;
    if mem.is_null() {
        std::ptr::write_unaligned(count_out, 0);
        std::ptr::write_unaligned(iids_out, std::ptr::null_mut());
        return E_OUTOFMEMORY;
    }
    for (i, &g) in iids.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), g);
    }
    std::ptr::write_unaligned(count_out, iids.len() as u32);
    std::ptr::write_unaligned(iids_out, mem);
    S_OK
}

pub(crate) unsafe fn write_trust_level(out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0); // BaseTrust
    S_OK
}

pub(crate) fn format_guid_upper(g: &Guid) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7]
    )
}

/// Invoke a WinRT delegate's `Invoke(arg1, arg2)` method (vtable slot 3 — delegates inherit `IUnknown`).
pub(crate) unsafe fn invoke_delegate_2(handler: *mut c_void, arg1: u64, arg2: u64) -> HRESULT {
    if handler.is_null() {
        return S_OK;
    }
    let vtbl = std::ptr::read_unaligned(handler as *const *const usize);
    if vtbl.is_null() {
        return E_POINTER;
    }
    let invoke = std::ptr::read_unaligned(vtbl.add(3));
    if invoke == 0 {
        return E_NOTIMPL;
    }
    crate::call_guest8(invoke, handler as u64, arg1, arg2, 0, 0, 0, 0, 0) as HRESULT
}

// ---------------------------------------------------------------------------
// Thread-safe WinRT EventRegistrationToken table (lock-safe COM lifetimes)
// ---------------------------------------------------------------------------

#[derive(Default)]
pub(crate) struct EventTokenTable {
    handlers: Mutex<BTreeMap<i64, usize>>,
}

impl EventTokenTable {
    pub(crate) fn new() -> Self {
        Self { handlers: Mutex::new(BTreeMap::new()) }
    }

    pub(crate) unsafe fn add(&self, handler: *mut c_void, token_out: *mut i64) -> HRESULT {
        if token_out.is_null() {
            return E_POINTER;
        }
        std::ptr::write_unaligned(token_out, 0);
        if handler.is_null() {
            return E_INVALIDARG;
        }
        com_call_add_ref(handler);
        let tok = NEXT_EVENT_TOKEN.fetch_add(1, Ordering::Relaxed);
        self.handlers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(tok, handler as usize);
        std::ptr::write_unaligned(token_out, tok);
        S_OK
    }

    pub(crate) unsafe fn remove(&self, token: i64) -> HRESULT {
        let removed = self
            .handlers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&token);
        if let Some(ptr) = removed {
            if ptr != 0 {
                com_call_release(ptr as *mut c_void);
            }
        }
        S_OK
    }

    /// Snapshot all registered handlers (with incremented refcount) so caller can invoke
    /// them strictly outside the lock and release them afterward.
    #[allow(dead_code)]
    pub(crate) unsafe fn snapshot_addref(&self) -> Vec<*mut c_void> {
        let raw: Vec<usize> = self
            .handlers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .copied()
            .collect();
        let mut out = Vec::with_capacity(raw.len());
        for addr in raw {
            if addr != 0 {
                let p = addr as *mut c_void;
                com_call_add_ref(p);
                out.push(p);
            }
        }
        out
    }
}

impl Drop for EventTokenTable {
    fn drop(&mut self) {
        let ptrs: Vec<usize> = {
            let mut g = self.handlers.lock().unwrap_or_else(|e| e.into_inner());
            g.values().copied().collect::<Vec<_>>().tap_clear(&mut g)
        };
        for addr in ptrs {
            if addr != 0 {
                unsafe { com_call_release(addr as *mut c_void) };
            }
        }
    }
}

trait TapClear {
    fn tap_clear(self, map: &mut BTreeMap<i64, usize>) -> Self;
}
impl TapClear for Vec<usize> {
    fn tap_clear(self, map: &mut BTreeMap<i64, usize>) -> Self {
        map.clear();
        self
    }
}

// ---------------------------------------------------------------------------
// Generic Completed `IAsyncOperation<*mut c_void>` (COM object result)
// ---------------------------------------------------------------------------

struct AsyncObjState {
    status: i32,
    error_code: HRESULT,
    closed: bool,
    handler_set: bool,
    handler: usize,
    result: usize,
}

#[repr(C)]
struct AsyncObjOp {
    vtbl_op: *const usize,
    vtbl_info: *const usize,
    refs: AtomicU32,
    id: u32,
    op_iid: Guid,
    class_name: &'static str,
    state: Mutex<AsyncObjState>,
}

static ASYNC_OBJ_OP_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static ASYNC_OBJ_INFO_VTBL: OnceLock<[usize; 11]> = OnceLock::new();

impl AsyncObjOp {
    unsafe fn from_info(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_info);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn async_obj_qi(
    this: *mut AsyncObjOp,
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
        || iid == (*this).op_iid
    {
        async_obj_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IAsyncInfo {
        async_obj_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_info) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn async_obj_add_ref(this: *mut AsyncObjOp) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn async_obj_release(this: *mut AsyncObjOp) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let (h, r) = {
            let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
            let h = st.handler;
            let r = st.result;
            st.handler = 0;
            st.result = 0;
            (h, r)
        };
        if h != 0 {
            com_call_release(h as *mut c_void);
        }
        if r != 0 {
            com_call_release(r as *mut c_void);
        }
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn async_obj_get_iids(
    this: *mut AsyncObjOp,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[(*this).op_iid, IID_IAsyncInfo], count, iids)
}

unsafe extern "win64" fn async_obj_get_rcn(this: *mut AsyncObjOp, out: *mut usize) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out((*this).class_name, out)
}

unsafe extern "win64" fn async_obj_get_trust(_this: *mut AsyncObjOp, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}

unsafe extern "win64" fn async_obj_put_completed(
    this: *mut AsyncObjOp,
    handler: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !handler.is_null() {
        com_call_add_ref(handler);
    }
    let status_to_invoke = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closed {
            drop(st);
            if !handler.is_null() {
                com_call_release(handler);
            }
            return E_ILLEGAL_METHOD_CALL;
        }
        if st.handler_set {
            drop(st);
            if !handler.is_null() {
                com_call_release(handler);
            }
            return E_ILLEGAL_DELEGATE_ASSIGNMENT;
        }
        st.handler_set = true;
        st.handler = handler as usize;
        if st.status != ASYNC_STATUS_STARTED && !handler.is_null() {
            Some(st.status)
        } else {
            None
        }
    };
    if let Some(status) = status_to_invoke {
        // Keep `this` and `handler` alive across callback without holding lock.
        async_obj_add_ref(this);
        com_call_add_ref(handler);
        let _ = invoke_delegate_2(handler, this as u64, status as u64);
        com_call_release(handler);
        async_obj_release(this);
    }
    S_OK
}

unsafe extern "win64" fn async_obj_get_completed(
    this: *mut AsyncObjOp,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let h = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closed {
            return E_ILLEGAL_METHOD_CALL;
        }
        st.handler
    };
    if h != 0 {
        com_call_add_ref(h as *mut c_void);
        std::ptr::write_unaligned(out, h as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn async_obj_get_results(
    this: *mut AsyncObjOp,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (status, err, res) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closed {
            return E_ILLEGAL_METHOD_CALL;
        }
        (st.status, st.error_code, st.result)
    };
    match status {
        ASYNC_STATUS_COMPLETED => {
            if res != 0 {
                com_call_add_ref(res as *mut c_void);
                std::ptr::write_unaligned(out, res as *mut c_void);
            }
            S_OK
        }
        ASYNC_STATUS_ERROR => err,
        _ => E_ILLEGAL_METHOD_CALL,
    }
}

unsafe extern "win64" fn async_obj_info_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    async_obj_qi(AsyncObjOp::from_info(p), riid, ppv)
}
unsafe extern "win64" fn async_obj_info_add_ref(p: *mut c_void) -> u32 {
    async_obj_add_ref(AsyncObjOp::from_info(p))
}
unsafe extern "win64" fn async_obj_info_release(p: *mut c_void) -> u32 {
    async_obj_release(AsyncObjOp::from_info(p))
}
unsafe extern "win64" fn async_obj_info_get_iids(
    p: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    async_obj_get_iids(AsyncObjOp::from_info(p), count, iids)
}
unsafe extern "win64" fn async_obj_info_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    async_obj_get_rcn(AsyncObjOp::from_info(p), out)
}
unsafe extern "win64" fn async_obj_info_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    async_obj_get_trust(AsyncObjOp::from_info(p), out)
}
unsafe extern "win64" fn async_obj_info_get_id(p: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = AsyncObjOp::from_info(p);
    let closed = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).closed;
    if closed {
        return E_ILLEGAL_METHOD_CALL;
    }
    std::ptr::write_unaligned(out, (*obj).id);
    S_OK
}
unsafe extern "win64" fn async_obj_info_get_status(p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = AsyncObjOp::from_info(p);
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.closed {
        return E_ILLEGAL_METHOD_CALL;
    }
    std::ptr::write_unaligned(out, st.status);
    S_OK
}
unsafe extern "win64" fn async_obj_info_get_error(p: *mut c_void, out: *mut HRESULT) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = AsyncObjOp::from_info(p);
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.closed {
        return E_ILLEGAL_METHOD_CALL;
    }
    std::ptr::write_unaligned(out, st.error_code);
    S_OK
}
unsafe extern "win64" fn async_obj_info_cancel(p: *mut c_void) -> HRESULT {
    let obj = AsyncObjOp::from_info(p);
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.closed {
        return E_ILLEGAL_METHOD_CALL;
    }
    if st.status == ASYNC_STATUS_STARTED {
        st.status = ASYNC_STATUS_CANCELED;
    }
    S_OK
}
unsafe extern "win64" fn async_obj_info_close(p: *mut c_void) -> HRESULT {
    let obj = AsyncObjOp::from_info(p);
    let (h, r) = {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        st.closed = true;
        let h = st.handler;
        let r = st.result;
        st.handler = 0;
        st.result = 0;
        (h, r)
    };
    if h != 0 {
        com_call_release(h as *mut c_void);
    }
    if r != 0 {
        com_call_release(r as *mut c_void);
    }
    S_OK
}

fn async_obj_op_vtbl() -> *const usize {
    register_vtable_once(&ASYNC_OBJ_OP_VTBL, || {
        [
            async_obj_qi as *const () as usize,
            async_obj_add_ref as *const () as usize,
            async_obj_release as *const () as usize,
            async_obj_get_iids as *const () as usize,
            async_obj_get_rcn as *const () as usize,
            async_obj_get_trust as *const () as usize,
            async_obj_put_completed as *const () as usize,
            async_obj_get_completed as *const () as usize,
            async_obj_get_results as *const () as usize,
        ]
    })
}

fn async_obj_info_vtbl() -> *const usize {
    register_vtable_once(&ASYNC_OBJ_INFO_VTBL, || {
        [
            async_obj_info_qi as *const () as usize,
            async_obj_info_add_ref as *const () as usize,
            async_obj_info_release as *const () as usize,
            async_obj_info_get_iids as *const () as usize,
            async_obj_info_get_rcn as *const () as usize,
            async_obj_info_get_trust as *const () as usize,
            async_obj_info_get_id as *const () as usize,
            async_obj_info_get_status as *const () as usize,
            async_obj_info_get_error as *const () as usize,
            async_obj_info_cancel as *const () as usize,
            async_obj_info_close as *const () as usize,
        ]
    })
}

/// Create a completed `IAsyncOperation<T*>` taking ownership of `result` (caller's ref transferred).
pub(crate) fn create_completed_async_obj(
    op_iid: Guid,
    class_name: &'static str,
    result: *mut c_void,
) -> *mut c_void {
    let obj = Box::into_raw(Box::new(AsyncObjOp {
        vtbl_op: async_obj_op_vtbl(),
        vtbl_info: async_obj_info_vtbl(),
        refs: AtomicU32::new(1),
        id: NEXT_ASYNC_ID.fetch_add(1, Ordering::Relaxed),
        op_iid,
        class_name,
        state: Mutex::new(AsyncObjState {
            status: ASYNC_STATUS_COMPLETED,
            error_code: S_OK,
            closed: false,
            handler_set: false,
            handler: 0,
            result: result as usize,
        }),
    }));
    obj as *mut c_void
}

/// Create an errored `IAsyncOperation<T*>` with `status = AsyncStatus::Error` and `error_code = hr`.
#[allow(dead_code)]
pub(crate) fn create_error_async_obj(
    op_iid: Guid,
    class_name: &'static str,
    hr: HRESULT,
) -> *mut c_void {
    let obj = Box::into_raw(Box::new(AsyncObjOp {
        vtbl_op: async_obj_op_vtbl(),
        vtbl_info: async_obj_info_vtbl(),
        refs: AtomicU32::new(1),
        id: NEXT_ASYNC_ID.fetch_add(1, Ordering::Relaxed),
        op_iid,
        class_name,
        state: Mutex::new(AsyncObjState {
            status: ASYNC_STATUS_ERROR,
            error_code: hr,
            closed: false,
            handler_set: false,
            handler: 0,
            result: 0,
        }),
    }));
    obj as *mut c_void
}

// ---------------------------------------------------------------------------
// Generic Completed `IAsyncOperation<u32>` (enum / bool / scalar result)
// ---------------------------------------------------------------------------

struct AsyncU32State {
    status: i32,
    error_code: HRESULT,
    closed: bool,
    handler_set: bool,
    handler: usize,
    value: u32,
    is_bool: bool,
}

#[repr(C)]
struct AsyncU32Op {
    vtbl_op: *const usize,
    vtbl_info: *const usize,
    refs: AtomicU32,
    id: u32,
    op_iid: Guid,
    class_name: &'static str,
    state: Mutex<AsyncU32State>,
}

static ASYNC_U32_OP_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static ASYNC_U32_INFO_VTBL: OnceLock<[usize; 11]> = OnceLock::new();

impl AsyncU32Op {
    unsafe fn from_info(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_info);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn async_u32_qi(
    this: *mut AsyncU32Op,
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
        || iid == (*this).op_iid
    {
        async_u32_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IAsyncInfo {
        async_u32_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_info) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn async_u32_add_ref(this: *mut AsyncU32Op) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn async_u32_release(this: *mut AsyncU32Op) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let h = {
            let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
            let h = st.handler;
            st.handler = 0;
            h
        };
        if h != 0 {
            com_call_release(h as *mut c_void);
        }
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn async_u32_get_iids(
    this: *mut AsyncU32Op,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[(*this).op_iid, IID_IAsyncInfo], count, iids)
}

unsafe extern "win64" fn async_u32_get_rcn(this: *mut AsyncU32Op, out: *mut usize) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out((*this).class_name, out)
}

unsafe extern "win64" fn async_u32_get_trust(_this: *mut AsyncU32Op, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}

unsafe extern "win64" fn async_u32_put_completed(
    this: *mut AsyncU32Op,
    handler: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !handler.is_null() {
        com_call_add_ref(handler);
    }
    let status_to_invoke = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closed {
            drop(st);
            if !handler.is_null() {
                com_call_release(handler);
            }
            return E_ILLEGAL_METHOD_CALL;
        }
        if st.handler_set {
            drop(st);
            if !handler.is_null() {
                com_call_release(handler);
            }
            return E_ILLEGAL_DELEGATE_ASSIGNMENT;
        }
        st.handler_set = true;
        st.handler = handler as usize;
        if st.status != ASYNC_STATUS_STARTED && !handler.is_null() {
            Some(st.status)
        } else {
            None
        }
    };
    if let Some(status) = status_to_invoke {
        async_u32_add_ref(this);
        com_call_add_ref(handler);
        let _ = invoke_delegate_2(handler, this as u64, status as u64);
        com_call_release(handler);
        async_u32_release(this);
    }
    S_OK
}

unsafe extern "win64" fn async_u32_get_completed(
    this: *mut AsyncU32Op,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let h = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closed {
            return E_ILLEGAL_METHOD_CALL;
        }
        st.handler
    };
    if h != 0 {
        com_call_add_ref(h as *mut c_void);
        std::ptr::write_unaligned(out, h as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn async_u32_get_results(
    this: *mut AsyncU32Op,
    out: *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (status, err, value, is_bool) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closed {
            return E_ILLEGAL_METHOD_CALL;
        }
        (st.status, st.error_code, st.value, st.is_bool)
    };
    match status {
        ASYNC_STATUS_COMPLETED => {
            if is_bool {
                std::ptr::write_unaligned(out as *mut u8, (value != 0) as u8);
            } else {
                std::ptr::write_unaligned(out as *mut u32, value);
            }
            S_OK
        }
        ASYNC_STATUS_ERROR => err,
        _ => E_ILLEGAL_METHOD_CALL,
    }
}

unsafe extern "win64" fn async_u32_info_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    async_u32_qi(AsyncU32Op::from_info(p), riid, ppv)
}
unsafe extern "win64" fn async_u32_info_add_ref(p: *mut c_void) -> u32 {
    async_u32_add_ref(AsyncU32Op::from_info(p))
}
unsafe extern "win64" fn async_u32_info_release(p: *mut c_void) -> u32 {
    async_u32_release(AsyncU32Op::from_info(p))
}
unsafe extern "win64" fn async_u32_info_get_iids(
    p: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    async_u32_get_iids(AsyncU32Op::from_info(p), count, iids)
}
unsafe extern "win64" fn async_u32_info_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    async_u32_get_rcn(AsyncU32Op::from_info(p), out)
}
unsafe extern "win64" fn async_u32_info_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    async_u32_get_trust(AsyncU32Op::from_info(p), out)
}
unsafe extern "win64" fn async_u32_info_get_id(p: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = AsyncU32Op::from_info(p);
    let closed = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).closed;
    if closed {
        return E_ILLEGAL_METHOD_CALL;
    }
    std::ptr::write_unaligned(out, (*obj).id);
    S_OK
}
unsafe extern "win64" fn async_u32_info_get_status(p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = AsyncU32Op::from_info(p);
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.closed {
        return E_ILLEGAL_METHOD_CALL;
    }
    std::ptr::write_unaligned(out, st.status);
    S_OK
}
unsafe extern "win64" fn async_u32_info_get_error(p: *mut c_void, out: *mut HRESULT) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = AsyncU32Op::from_info(p);
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.closed {
        return E_ILLEGAL_METHOD_CALL;
    }
    std::ptr::write_unaligned(out, st.error_code);
    S_OK
}
unsafe extern "win64" fn async_u32_info_cancel(p: *mut c_void) -> HRESULT {
    let obj = AsyncU32Op::from_info(p);
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.closed {
        return E_ILLEGAL_METHOD_CALL;
    }
    if st.status == ASYNC_STATUS_STARTED {
        st.status = ASYNC_STATUS_CANCELED;
    }
    S_OK
}
unsafe extern "win64" fn async_u32_info_close(p: *mut c_void) -> HRESULT {
    let obj = AsyncU32Op::from_info(p);
    let h = {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        st.closed = true;
        let h = st.handler;
        st.handler = 0;
        h
    };
    if h != 0 {
        com_call_release(h as *mut c_void);
    }
    S_OK
}

fn async_u32_op_vtbl() -> *const usize {
    register_vtable_once(&ASYNC_U32_OP_VTBL, || {
        [
            async_u32_qi as *const () as usize,
            async_u32_add_ref as *const () as usize,
            async_u32_release as *const () as usize,
            async_u32_get_iids as *const () as usize,
            async_u32_get_rcn as *const () as usize,
            async_u32_get_trust as *const () as usize,
            async_u32_put_completed as *const () as usize,
            async_u32_get_completed as *const () as usize,
            async_u32_get_results as *const () as usize,
        ]
    })
}

fn async_u32_info_vtbl() -> *const usize {
    register_vtable_once(&ASYNC_U32_INFO_VTBL, || {
        [
            async_u32_info_qi as *const () as usize,
            async_u32_info_add_ref as *const () as usize,
            async_u32_info_release as *const () as usize,
            async_u32_info_get_iids as *const () as usize,
            async_u32_info_get_rcn as *const () as usize,
            async_u32_info_get_trust as *const () as usize,
            async_u32_info_get_id as *const () as usize,
            async_u32_info_get_status as *const () as usize,
            async_u32_info_get_error as *const () as usize,
            async_u32_info_cancel as *const () as usize,
            async_u32_info_close as *const () as usize,
        ]
    })
}

/// Create a completed `IAsyncOperation<Enum32>` (32-bit enum/u32/i32 result).
pub(crate) fn create_completed_async_u32(
    op_iid: Guid,
    class_name: &'static str,
    value: u32,
) -> *mut c_void {
    let obj = Box::into_raw(Box::new(AsyncU32Op {
        vtbl_op: async_u32_op_vtbl(),
        vtbl_info: async_u32_info_vtbl(),
        refs: AtomicU32::new(1),
        id: NEXT_ASYNC_ID.fetch_add(1, Ordering::Relaxed),
        op_iid,
        class_name,
        state: Mutex::new(AsyncU32State {
            status: ASYNC_STATUS_COMPLETED,
            error_code: S_OK,
            closed: false,
            handler_set: false,
            handler: 0,
            value,
            is_bool: false,
        }),
    }));
    obj as *mut c_void
}

/// Create a completed `IAsyncOperation<boolean>` (1-byte boolean result).
#[allow(dead_code)]
pub(crate) fn create_completed_async_bool(
    op_iid: Guid,
    class_name: &'static str,
    value: bool,
) -> *mut c_void {
    let obj = Box::into_raw(Box::new(AsyncU32Op {
        vtbl_op: async_u32_op_vtbl(),
        vtbl_info: async_u32_info_vtbl(),
        refs: AtomicU32::new(1),
        id: NEXT_ASYNC_ID.fetch_add(1, Ordering::Relaxed),
        op_iid,
        class_name,
        state: Mutex::new(AsyncU32State {
            status: ASYNC_STATUS_COMPLETED,
            error_code: S_OK,
            closed: false,
            handler_set: false,
            handler: 0,
            value: value as u32,
            is_bool: true,
        }),
    }));
    obj as *mut c_void
}

// ---------------------------------------------------------------------------
// Generic Completed `IAsyncAction` + `IAsyncInfo`
// ---------------------------------------------------------------------------

struct AsyncActionState {
    status: i32,
    error_code: HRESULT,
    closed: bool,
    handler_set: bool,
    handler: usize,
}

#[repr(C)]
struct AsyncActionObj {
    vtbl_act: *const usize,
    vtbl_info: *const usize,
    refs: AtomicU32,
    id: u32,
    state: Mutex<AsyncActionState>,
}

static ASYNC_ACTION_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static ASYNC_ACTION_INFO_VTBL: OnceLock<[usize; 11]> = OnceLock::new();

impl AsyncActionObj {
    unsafe fn from_info(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_info);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn async_act_qi(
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
        async_act_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IAsyncInfo {
        async_act_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_info) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn async_act_add_ref(this: *mut AsyncActionObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn async_act_release(this: *mut AsyncActionObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let h = {
            let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
            let h = st.handler;
            st.handler = 0;
            h
        };
        if h != 0 {
            com_call_release(h as *mut c_void);
        }
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn async_act_get_iids(
    _this: *mut AsyncActionObj,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IAsyncAction, IID_IAsyncInfo], count, iids)
}
unsafe extern "win64" fn async_act_get_rcn(_this: *mut AsyncActionObj, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Foundation.IAsyncAction", out)
}
unsafe extern "win64" fn async_act_get_trust(_this: *mut AsyncActionObj, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn async_act_put_completed(
    this: *mut AsyncActionObj,
    handler: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !handler.is_null() {
        com_call_add_ref(handler);
    }
    let status_to_invoke = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closed {
            drop(st);
            if !handler.is_null() {
                com_call_release(handler);
            }
            return E_ILLEGAL_METHOD_CALL;
        }
        if st.handler_set {
            drop(st);
            if !handler.is_null() {
                com_call_release(handler);
            }
            return E_ILLEGAL_DELEGATE_ASSIGNMENT;
        }
        st.handler_set = true;
        st.handler = handler as usize;
        if st.status != ASYNC_STATUS_STARTED && !handler.is_null() {
            Some(st.status)
        } else {
            None
        }
    };
    if let Some(status) = status_to_invoke {
        async_act_add_ref(this);
        com_call_add_ref(handler);
        let _ = invoke_delegate_2(handler, this as u64, status as u64);
        com_call_release(handler);
        async_act_release(this);
    }
    S_OK
}
unsafe extern "win64" fn async_act_get_completed(
    this: *mut AsyncActionObj,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let h = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closed {
            return E_ILLEGAL_METHOD_CALL;
        }
        st.handler
    };
    if h != 0 {
        com_call_add_ref(h as *mut c_void);
        std::ptr::write_unaligned(out, h as *mut c_void);
    }
    S_OK
}
unsafe extern "win64" fn async_act_get_results(this: *mut AsyncActionObj) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.closed {
        return E_ILLEGAL_METHOD_CALL;
    }
    match st.status {
        ASYNC_STATUS_COMPLETED => S_OK,
        ASYNC_STATUS_ERROR => st.error_code,
        _ => E_ILLEGAL_METHOD_CALL,
    }
}

unsafe extern "win64" fn async_act_info_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    async_act_qi(AsyncActionObj::from_info(p), riid, ppv)
}
unsafe extern "win64" fn async_act_info_add_ref(p: *mut c_void) -> u32 {
    async_act_add_ref(AsyncActionObj::from_info(p))
}
unsafe extern "win64" fn async_act_info_release(p: *mut c_void) -> u32 {
    async_act_release(AsyncActionObj::from_info(p))
}
unsafe extern "win64" fn async_act_info_get_iids(
    p: *mut c_void,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    async_act_get_iids(AsyncActionObj::from_info(p), c, i)
}
unsafe extern "win64" fn async_act_info_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    async_act_get_rcn(AsyncActionObj::from_info(p), out)
}
unsafe extern "win64" fn async_act_info_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    async_act_get_trust(AsyncActionObj::from_info(p), out)
}
unsafe extern "win64" fn async_act_info_get_id(p: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = AsyncActionObj::from_info(p);
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.closed {
        return E_ILLEGAL_METHOD_CALL;
    }
    std::ptr::write_unaligned(out, (*obj).id);
    S_OK
}
unsafe extern "win64" fn async_act_info_get_status(p: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = AsyncActionObj::from_info(p);
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.closed {
        return E_ILLEGAL_METHOD_CALL;
    }
    std::ptr::write_unaligned(out, st.status);
    S_OK
}
unsafe extern "win64" fn async_act_info_get_error(p: *mut c_void, out: *mut HRESULT) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = AsyncActionObj::from_info(p);
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.closed {
        return E_ILLEGAL_METHOD_CALL;
    }
    std::ptr::write_unaligned(out, st.error_code);
    S_OK
}
unsafe extern "win64" fn async_act_info_cancel(p: *mut c_void) -> HRESULT {
    let obj = AsyncActionObj::from_info(p);
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.closed {
        return E_ILLEGAL_METHOD_CALL;
    }
    if st.status == ASYNC_STATUS_STARTED {
        st.status = ASYNC_STATUS_CANCELED;
    }
    S_OK
}
unsafe extern "win64" fn async_act_info_close(p: *mut c_void) -> HRESULT {
    let obj = AsyncActionObj::from_info(p);
    let h = {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        st.closed = true;
        let h = st.handler;
        st.handler = 0;
        h
    };
    if h != 0 {
        com_call_release(h as *mut c_void);
    }
    S_OK
}

fn async_act_vtbl() -> *const usize {
    register_vtable_once(&ASYNC_ACTION_VTBL, || {
        [
            async_act_qi as *const () as usize,
            async_act_add_ref as *const () as usize,
            async_act_release as *const () as usize,
            async_act_get_iids as *const () as usize,
            async_act_get_rcn as *const () as usize,
            async_act_get_trust as *const () as usize,
            async_act_put_completed as *const () as usize,
            async_act_get_completed as *const () as usize,
            async_act_get_results as *const () as usize,
        ]
    })
}

fn async_act_info_vtbl() -> *const usize {
    register_vtable_once(&ASYNC_ACTION_INFO_VTBL, || {
        [
            async_act_info_qi as *const () as usize,
            async_act_info_add_ref as *const () as usize,
            async_act_info_release as *const () as usize,
            async_act_info_get_iids as *const () as usize,
            async_act_info_get_rcn as *const () as usize,
            async_act_info_get_trust as *const () as usize,
            async_act_info_get_id as *const () as usize,
            async_act_info_get_status as *const () as usize,
            async_act_info_get_error as *const () as usize,
            async_act_info_cancel as *const () as usize,
            async_act_info_close as *const () as usize,
        ]
    })
}

#[allow(dead_code)]
pub(crate) fn create_completed_async_action(error: HRESULT) -> *mut c_void {
    let (status, error_code) = if error < 0 {
        (ASYNC_STATUS_ERROR, error)
    } else {
        (ASYNC_STATUS_COMPLETED, S_OK)
    };
    Box::into_raw(Box::new(AsyncActionObj {
        vtbl_act: async_act_vtbl(),
        vtbl_info: async_act_info_vtbl(),
        refs: AtomicU32::new(1),
        id: NEXT_ASYNC_ID.fetch_add(1, Ordering::Relaxed),
        state: Mutex::new(AsyncActionState {
            status,
            error_code,
            closed: false,
            handler_set: false,
            handler: 0,
        }),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// Generic `IVectorView<T*>` + `IIterable<T*>` + `IIterator<T*>` (COM object elements)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub(crate) struct VectorIids {
    pub view: Guid,
    pub iterable: Guid,
    pub iterator: Guid,
    pub class_name: &'static str,
}

#[repr(C)]
struct ObjVectorView {
    vtbl_view: *const usize,
    vtbl_iter: *const usize,
    refs: AtomicU32,
    iids: VectorIids,
    items: Vec<usize>,
}

#[repr(C)]
struct ObjVectorIterator {
    vtbl: *const usize,
    refs: AtomicU32,
    iterator_iid: Guid,
    view: *mut ObjVectorView,
    index: AtomicU32,
}

static OBJ_VEC_VIEW_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
static OBJ_VEC_ITERABLE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static OBJ_VEC_ITERATOR_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

impl ObjVectorView {
    unsafe fn from_iterable(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_iter);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn obj_vv_qi(
    this: *mut ObjVectorView,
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
        || iid == (*this).iids.view
    {
        obj_vv_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == (*this).iids.iterable {
        obj_vv_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_iter) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn obj_vv_add_ref(this: *mut ObjVectorView) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn obj_vv_release(this: *mut ObjVectorView) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let boxed = Box::from_raw(this);
        for addr in &boxed.items {
            if *addr != 0 {
                com_call_release(*addr as *mut c_void);
            }
        }
        drop(boxed);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn obj_vv_get_iids(
    this: *mut ObjVectorView,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[(*this).iids.view, (*this).iids.iterable], count, iids)
}

unsafe extern "win64" fn obj_vv_get_rcn(this: *mut ObjVectorView, out: *mut usize) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out((*this).iids.class_name, out)
}

unsafe extern "win64" fn obj_vv_get_trust(_this: *mut ObjVectorView, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}

unsafe extern "win64" fn obj_vv_get_at(
    this: *mut ObjVectorView,
    index: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(&addr) = (&(*this).items).get(index as usize) else {
        return E_BOUNDS;
    };
    if addr != 0 {
        com_call_add_ref(addr as *mut c_void);
        std::ptr::write_unaligned(out, addr as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn obj_vv_get_size(this: *mut ObjVectorView, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, (*this).items.len() as u32);
    S_OK
}

unsafe extern "win64" fn obj_vv_index_of(
    this: *mut ObjVectorView,
    elem: *mut c_void,
    index_out: *mut u32,
    found_out: *mut u8,
) -> HRESULT {
    if index_out.is_null() || found_out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(index_out, 0);
    std::ptr::write_unaligned(found_out, 0);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if let Some(pos) = (*this).items.iter().position(|&a| a == elem as usize) {
        std::ptr::write_unaligned(index_out, pos as u32);
        std::ptr::write_unaligned(found_out, 1);
    }
    S_OK
}

unsafe extern "win64" fn obj_vv_get_many(
    this: *mut ObjVectorView,
    start_index: u32,
    capacity: u32,
    items_out: *mut *mut c_void,
    actual_out: *mut u32,
) -> HRESULT {
    if actual_out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(actual_out, 0);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let len = (*this).items.len();
    let start = start_index as usize;
    if start >= len || capacity == 0 {
        return S_OK;
    }
    if items_out.is_null() {
        return E_POINTER;
    }
    let count = (len - start).min(capacity as usize);
    for i in 0..count {
        let addr = (&(*this).items)[start + i];
        if addr != 0 {
            com_call_add_ref(addr as *mut c_void);
        }
        std::ptr::write_unaligned(items_out.add(i), addr as *mut c_void);
    }
    std::ptr::write_unaligned(actual_out, count as u32);
    S_OK
}

unsafe extern "win64" fn obj_vi_qi(
    p: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    obj_vv_qi(ObjVectorView::from_iterable(p), riid, ppv)
}
unsafe extern "win64" fn obj_vi_add_ref(p: *mut c_void) -> u32 {
    obj_vv_add_ref(ObjVectorView::from_iterable(p))
}
unsafe extern "win64" fn obj_vi_release(p: *mut c_void) -> u32 {
    obj_vv_release(ObjVectorView::from_iterable(p))
}
unsafe extern "win64" fn obj_vi_get_iids(
    p: *mut c_void,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    obj_vv_get_iids(ObjVectorView::from_iterable(p), c, i)
}
unsafe extern "win64" fn obj_vi_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    obj_vv_get_rcn(ObjVectorView::from_iterable(p), out)
}
unsafe extern "win64" fn obj_vi_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    obj_vv_get_trust(ObjVectorView::from_iterable(p), out)
}
unsafe extern "win64" fn obj_vi_first(p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let view = ObjVectorView::from_iterable(p);
    obj_vv_add_ref(view);
    let iter = Box::into_raw(Box::new(ObjVectorIterator {
        vtbl: obj_vec_iterator_vtbl(),
        refs: AtomicU32::new(1),
        iterator_iid: (*view).iids.iterator,
        view,
        index: AtomicU32::new(0),
    }));
    std::ptr::write_unaligned(out, iter as *mut c_void);
    S_OK
}

unsafe extern "win64" fn obj_it_qi(
    this: *mut ObjVectorIterator,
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
        || iid == (*this).iterator_iid
    {
        obj_it_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn obj_it_add_ref(this: *mut ObjVectorIterator) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn obj_it_release(this: *mut ObjVectorIterator) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let boxed = Box::from_raw(this);
        obj_vv_release(boxed.view);
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn obj_it_get_iids(
    this: *mut ObjVectorIterator,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[(*this).iterator_iid], c, i)
}
unsafe extern "win64" fn obj_it_get_rcn(this: *mut ObjVectorIterator, out: *mut usize) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out("Windows.Foundation.Collections.IIterator", out)
}
unsafe extern "win64" fn obj_it_get_trust(_this: *mut ObjVectorIterator, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn obj_it_current(
    this: *mut ObjVectorIterator,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let idx = (*this).index.load(Ordering::Acquire) as usize;
    let Some(&addr) = (&(*(*this).view).items).get(idx) else {
        return E_BOUNDS;
    };
    if addr != 0 {
        com_call_add_ref(addr as *mut c_void);
        std::ptr::write_unaligned(out, addr as *mut c_void);
    }
    S_OK
}
unsafe extern "win64" fn obj_it_has_current(this: *mut ObjVectorIterator, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let idx = (*this).index.load(Ordering::Acquire) as usize;
    std::ptr::write_unaligned(out, (idx < (*(*this).view).items.len()) as u8);
    S_OK
}
unsafe extern "win64" fn obj_it_move_next(this: *mut ObjVectorIterator, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let len = (*(*this).view).items.len();
    let cur = (*this).index.load(Ordering::Acquire) as usize;
    if cur < len {
        let next = cur + 1;
        (*this).index.store(next as u32, Ordering::Release);
        std::ptr::write_unaligned(out, (next < len) as u8);
    } else {
        std::ptr::write_unaligned(out, 0);
    }
    S_OK
}
unsafe extern "win64" fn obj_it_get_many(
    this: *mut ObjVectorIterator,
    capacity: u32,
    items_out: *mut *mut c_void,
    actual_out: *mut u32,
) -> HRESULT {
    if actual_out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(actual_out, 0);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let len = (*(*this).view).items.len();
    let cur = (*this).index.load(Ordering::Acquire) as usize;
    if cur >= len || capacity == 0 {
        return S_OK;
    }
    if items_out.is_null() {
        return E_POINTER;
    }
    let count = (len - cur).min(capacity as usize);
    for i in 0..count {
        let addr = (&(*(*this).view).items)[cur + i];
        if addr != 0 {
            com_call_add_ref(addr as *mut c_void);
        }
        std::ptr::write_unaligned(items_out.add(i), addr as *mut c_void);
    }
    (*this).index.store((cur + count) as u32, Ordering::Release);
    std::ptr::write_unaligned(actual_out, count as u32);
    S_OK
}

fn obj_vec_view_vtbl() -> *const usize {
    register_vtable_once(&OBJ_VEC_VIEW_VTBL, || {
        [
            obj_vv_qi as *const () as usize,
            obj_vv_add_ref as *const () as usize,
            obj_vv_release as *const () as usize,
            obj_vv_get_iids as *const () as usize,
            obj_vv_get_rcn as *const () as usize,
            obj_vv_get_trust as *const () as usize,
            obj_vv_get_at as *const () as usize,
            obj_vv_get_size as *const () as usize,
            obj_vv_index_of as *const () as usize,
            obj_vv_get_many as *const () as usize,
        ]
    })
}

fn obj_vec_iterable_vtbl() -> *const usize {
    register_vtable_once(&OBJ_VEC_ITERABLE_VTBL, || {
        [
            obj_vi_qi as *const () as usize,
            obj_vi_add_ref as *const () as usize,
            obj_vi_release as *const () as usize,
            obj_vi_get_iids as *const () as usize,
            obj_vi_get_rcn as *const () as usize,
            obj_vi_get_trust as *const () as usize,
            obj_vi_first as *const () as usize,
        ]
    })
}

fn obj_vec_iterator_vtbl() -> *const usize {
    register_vtable_once(&OBJ_VEC_ITERATOR_VTBL, || {
        [
            obj_it_qi as *const () as usize,
            obj_it_add_ref as *const () as usize,
            obj_it_release as *const () as usize,
            obj_it_get_iids as *const () as usize,
            obj_it_get_rcn as *const () as usize,
            obj_it_get_trust as *const () as usize,
            obj_it_current as *const () as usize,
            obj_it_has_current as *const () as usize,
            obj_it_move_next as *const () as usize,
            obj_it_get_many as *const () as usize,
        ]
    })
}

/// Create an `IVectorView<T*>` taking ownership of the caller's COM refs in `items`.
pub(crate) fn create_obj_vector_view(iids: VectorIids, items: Vec<*mut c_void>) -> *mut c_void {
    Box::into_raw(Box::new(ObjVectorView {
        vtbl_view: obj_vec_view_vtbl(),
        vtbl_iter: obj_vec_iterable_vtbl(),
        refs: AtomicU32::new(1),
        iids,
        items: items.into_iter().map(|p| p as usize).collect(),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// Mutable `IVector<HSTRING>` + `IVectorView<HSTRING>` + `IIterable<HSTRING>`
// ---------------------------------------------------------------------------

#[repr(C)]
struct HstringVectorView {
    vtbl_view: *const usize,
    vtbl_iter: *const usize,
    refs: AtomicU32,
    items: Vec<String>,
}

#[repr(C)]
struct HstringIterator {
    vtbl: *const usize,
    refs: AtomicU32,
    items: Vec<String>,
    index: AtomicU32,
}

static HSTR_VIEW_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
static HSTR_ITERABLE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static HSTR_ITERATOR_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

impl HstringVectorView {
    unsafe fn from_iterable(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_iter);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn hstr_vv_qi(
    this: *mut HstringVectorView,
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
        || iid == IID_IVectorView_HSTRING
    {
        hstr_vv_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IIterable_HSTRING {
        hstr_vv_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_iter) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn hstr_vv_add_ref(this: *mut HstringVectorView) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn hstr_vv_release(this: *mut HstringVectorView) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}
unsafe extern "win64" fn hstr_vv_get_iids(
    _this: *mut HstringVectorView,
    c: *mut u32,
    i: *mut *mut Guid,
) -> HRESULT {
    write_iids_out(&[IID_IVectorView_HSTRING, IID_IIterable_HSTRING], c, i)
}
unsafe extern "win64" fn hstr_vv_get_rcn(_this: *mut HstringVectorView, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Foundation.Collections.IVectorView`1<String>", out)
}
unsafe extern "win64" fn hstr_vv_get_trust(_this: *mut HstringVectorView, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn hstr_vv_get_at(
    this: *mut HstringVectorView,
    index: u32,
    out: *mut usize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(s) = (&(*this).items).get(index as usize) else {
        return E_BOUNDS;
    };
    write_hstring_out(s, out)
}
unsafe extern "win64" fn hstr_vv_get_size(this: *mut HstringVectorView, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, (*this).items.len() as u32);
    S_OK
}
unsafe extern "win64" fn hstr_vv_index_of(
    this: *mut HstringVectorView,
    val: usize,
    idx_out: *mut u32,
    found_out: *mut u8,
) -> HRESULT {
    if idx_out.is_null() || found_out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(idx_out, 0);
    std::ptr::write_unaligned(found_out, 0);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let needle = hstring_to_rust(val);
    if let Some(pos) = (*this).items.iter().position(|s| s == &needle) {
        std::ptr::write_unaligned(idx_out, pos as u32);
        std::ptr::write_unaligned(found_out, 1);
    }
    S_OK
}
unsafe extern "win64" fn hstr_vv_get_many(
    this: *mut HstringVectorView,
    start: u32,
    cap: u32,
    out_arr: *mut usize,
    actual: *mut u32,
) -> HRESULT {
    if actual.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(actual, 0);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = start as usize;
    if s >= (*this).items.len() || cap == 0 {
        return S_OK;
    }
    if out_arr.is_null() {
        return E_POINTER;
    }
    let count = ((*this).items.len() - s).min(cap as usize);
    for i in 0..count {
        let hr = write_hstring_out(&(&(*this).items)[s + i], out_arr.add(i));
        if hr < 0 {
            return hr;
        }
    }
    std::ptr::write_unaligned(actual, count as u32);
    S_OK
}

unsafe extern "win64" fn hstr_vi_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    hstr_vv_qi(HstringVectorView::from_iterable(p), riid, ppv)
}
unsafe extern "win64" fn hstr_vi_add_ref(p: *mut c_void) -> u32 {
    hstr_vv_add_ref(HstringVectorView::from_iterable(p))
}
unsafe extern "win64" fn hstr_vi_release(p: *mut c_void) -> u32 {
    hstr_vv_release(HstringVectorView::from_iterable(p))
}
unsafe extern "win64" fn hstr_vi_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    hstr_vv_get_iids(HstringVectorView::from_iterable(p), c, i)
}
unsafe extern "win64" fn hstr_vi_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    hstr_vv_get_rcn(HstringVectorView::from_iterable(p), out)
}
unsafe extern "win64" fn hstr_vi_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    hstr_vv_get_trust(HstringVectorView::from_iterable(p), out)
}
unsafe extern "win64" fn hstr_vi_first(p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let view = HstringVectorView::from_iterable(p);
    let iter = Box::into_raw(Box::new(HstringIterator {
        vtbl: hstr_iterator_vtbl(),
        refs: AtomicU32::new(1),
        items: (*view).items.clone(),
        index: AtomicU32::new(0),
    }));
    std::ptr::write_unaligned(out, iter as *mut c_void);
    S_OK
}

unsafe extern "win64" fn hstr_it_qi(this: *mut HstringIterator, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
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
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IIterator_HSTRING {
        hstr_it_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn hstr_it_add_ref(this: *mut HstringIterator) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn hstr_it_release(this: *mut HstringIterator) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { drop(Box::from_raw(this)); 0 } else { prev - 1 }
}
unsafe extern "win64" fn hstr_it_get_iids(_this: *mut HstringIterator, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IIterator_HSTRING], c, i)
}
unsafe extern "win64" fn hstr_it_get_rcn(_this: *mut HstringIterator, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Foundation.Collections.IIterator`1<String>", out)
}
unsafe extern "win64" fn hstr_it_get_trust(_this: *mut HstringIterator, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn hstr_it_current(this: *mut HstringIterator, out: *mut usize) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 0);
    let idx = (*this).index.load(Ordering::Acquire) as usize;
    let Some(s) = (&(*this).items).get(idx) else { return E_BOUNDS; };
    write_hstring_out(s, out)
}
unsafe extern "win64" fn hstr_it_has_current(this: *mut HstringIterator, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let idx = (*this).index.load(Ordering::Acquire) as usize;
    std::ptr::write_unaligned(out, (idx < (*this).items.len()) as u8);
    S_OK
}
unsafe extern "win64" fn hstr_it_move_next(this: *mut HstringIterator, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let len = (*this).items.len();
    let cur = (*this).index.load(Ordering::Acquire) as usize;
    if cur < len {
        let next = cur + 1;
        (*this).index.store(next as u32, Ordering::Release);
        std::ptr::write_unaligned(out, (next < len) as u8);
    } else {
        std::ptr::write_unaligned(out, 0);
    }
    S_OK
}
unsafe extern "win64" fn hstr_it_get_many(
    this: *mut HstringIterator,
    cap: u32,
    out_arr: *mut usize,
    actual: *mut u32,
) -> HRESULT {
    if actual.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(actual, 0);
    let cur = (*this).index.load(Ordering::Acquire) as usize;
    let len = (*this).items.len();
    if cur >= len || cap == 0 { return S_OK; }
    if out_arr.is_null() { return E_POINTER; }
    let count = (len - cur).min(cap as usize);
    for i in 0..count {
        let hr = write_hstring_out(&(&(*this).items)[cur + i], out_arr.add(i));
        if hr < 0 { return hr; }
    }
    (*this).index.store((cur + count) as u32, Ordering::Release);
    std::ptr::write_unaligned(actual, count as u32);
    S_OK
}

fn hstr_view_vtbl() -> *const usize {
    register_vtable_once(&HSTR_VIEW_VTBL, || {
        [
            hstr_vv_qi as *const () as usize,
            hstr_vv_add_ref as *const () as usize,
            hstr_vv_release as *const () as usize,
            hstr_vv_get_iids as *const () as usize,
            hstr_vv_get_rcn as *const () as usize,
            hstr_vv_get_trust as *const () as usize,
            hstr_vv_get_at as *const () as usize,
            hstr_vv_get_size as *const () as usize,
            hstr_vv_index_of as *const () as usize,
            hstr_vv_get_many as *const () as usize,
        ]
    })
}
fn hstr_iterable_vtbl() -> *const usize {
    register_vtable_once(&HSTR_ITERABLE_VTBL, || {
        [
            hstr_vi_qi as *const () as usize,
            hstr_vi_add_ref as *const () as usize,
            hstr_vi_release as *const () as usize,
            hstr_vi_get_iids as *const () as usize,
            hstr_vi_get_rcn as *const () as usize,
            hstr_vi_get_trust as *const () as usize,
            hstr_vi_first as *const () as usize,
        ]
    })
}
fn hstr_iterator_vtbl() -> *const usize {
    register_vtable_once(&HSTR_ITERATOR_VTBL, || {
        [
            hstr_it_qi as *const () as usize,
            hstr_it_add_ref as *const () as usize,
            hstr_it_release as *const () as usize,
            hstr_it_get_iids as *const () as usize,
            hstr_it_get_rcn as *const () as usize,
            hstr_it_get_trust as *const () as usize,
            hstr_it_current as *const () as usize,
            hstr_it_has_current as *const () as usize,
            hstr_it_move_next as *const () as usize,
            hstr_it_get_many as *const () as usize,
        ]
    })
}

pub(crate) fn create_hstring_vector_view(items: Vec<String>) -> *mut c_void {
    Box::into_raw(Box::new(HstringVectorView {
        vtbl_view: hstr_view_vtbl(),
        vtbl_iter: hstr_iterable_vtbl(),
        refs: AtomicU32::new(1),
        items,
    })) as *mut c_void
}

// Mutable `IVector<HSTRING>`
#[repr(C)]
struct HstringVector {
    vtbl_vec: *const usize,
    vtbl_iter: *const usize,
    refs: AtomicU32,
    items: Mutex<Vec<String>>,
}

static HSTR_VEC_VTBL: OnceLock<[usize; 18]> = OnceLock::new();
static HSTR_VEC_ITER_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

impl HstringVector {
    unsafe fn from_iterable(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_iter);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn hvec_qi(this: *mut HstringVector, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if this.is_null() { return E_INVALIDARG; }
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IVector_HSTRING {
        hvec_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IIterable_HSTRING {
        hvec_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_iter) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn hvec_add_ref(this: *mut HstringVector) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn hvec_release(this: *mut HstringVector) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { drop(Box::from_raw(this)); 0 } else { prev - 1 }
}
unsafe extern "win64" fn hvec_get_iids(_this: *mut HstringVector, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IVector_HSTRING, IID_IIterable_HSTRING], c, i)
}
unsafe extern "win64" fn hvec_get_rcn(_this: *mut HstringVector, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Foundation.Collections.IVector`1<String>", out)
}
unsafe extern "win64" fn hvec_get_trust(_this: *mut HstringVector, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn hvec_get_at(this: *mut HstringVector, idx: u32, out: *mut usize) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 0);
    let g = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = g.get(idx as usize) else { return E_BOUNDS; };
    write_hstring_out(s, out)
}
unsafe extern "win64" fn hvec_get_size(this: *mut HstringVector, out: *mut u32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let n = (*this).items.lock().unwrap_or_else(|e| e.into_inner()).len() as u32;
    std::ptr::write_unaligned(out, n);
    S_OK
}
unsafe extern "win64" fn hvec_get_view(this: *mut HstringVector, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let cloned = (*this).items.lock().unwrap_or_else(|e| e.into_inner()).clone();
    std::ptr::write_unaligned(out, create_hstring_vector_view(cloned));
    S_OK
}
unsafe extern "win64" fn hvec_index_of(
    this: *mut HstringVector,
    val: usize,
    idx_out: *mut u32,
    found_out: *mut u8,
) -> HRESULT {
    if idx_out.is_null() || found_out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(idx_out, 0);
    std::ptr::write_unaligned(found_out, 0);
    let needle = hstring_to_rust(val);
    let g = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(pos) = g.iter().position(|s| s == &needle) {
        std::ptr::write_unaligned(idx_out, pos as u32);
        std::ptr::write_unaligned(found_out, 1);
    }
    S_OK
}
unsafe extern "win64" fn hvec_set_at(this: *mut HstringVector, idx: u32, val: usize) -> HRESULT {
    let s = hstring_to_rust(val);
    let mut g = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
    let Some(slot) = g.get_mut(idx as usize) else { return E_BOUNDS; };
    *slot = s;
    S_OK
}
unsafe extern "win64" fn hvec_insert_at(this: *mut HstringVector, idx: u32, val: usize) -> HRESULT {
    let s = hstring_to_rust(val);
    let mut g = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
    if (idx as usize) > g.len() { return E_BOUNDS; }
    g.insert(idx as usize, s);
    S_OK
}
unsafe extern "win64" fn hvec_remove_at(this: *mut HstringVector, idx: u32) -> HRESULT {
    let mut g = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
    if (idx as usize) >= g.len() { return E_BOUNDS; }
    g.remove(idx as usize);
    S_OK
}
unsafe extern "win64" fn hvec_append(this: *mut HstringVector, val: usize) -> HRESULT {
    let s = hstring_to_rust(val);
    (*this).items.lock().unwrap_or_else(|e| e.into_inner()).push(s);
    S_OK
}
unsafe extern "win64" fn hvec_remove_at_end(this: *mut HstringVector) -> HRESULT {
    let mut g = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
    if g.pop().is_none() { return E_BOUNDS; }
    S_OK
}
unsafe extern "win64" fn hvec_clear(this: *mut HstringVector) -> HRESULT {
    (*this).items.lock().unwrap_or_else(|e| e.into_inner()).clear();
    S_OK
}
unsafe extern "win64" fn hvec_get_many(
    this: *mut HstringVector,
    start: u32,
    cap: u32,
    out_arr: *mut usize,
    actual: *mut u32,
) -> HRESULT {
    if actual.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(actual, 0);
    let g = (*this).items.lock().unwrap_or_else(|e| e.into_inner());
    let s = start as usize;
    if s >= g.len() || cap == 0 { return S_OK; }
    if out_arr.is_null() { return E_POINTER; }
    let count = (g.len() - s).min(cap as usize);
    for i in 0..count {
        let hr = write_hstring_out(&g[s + i], out_arr.add(i));
        if hr < 0 { return hr; }
    }
    std::ptr::write_unaligned(actual, count as u32);
    S_OK
}
unsafe extern "win64" fn hvec_replace_all(this: *mut HstringVector, count: u32, items: *const usize) -> HRESULT {
    if count > 0 && items.is_null() { return E_POINTER; }
    let mut next = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        next.push(hstring_to_rust(std::ptr::read_unaligned(items.add(i))));
    }
    *(*this).items.lock().unwrap_or_else(|e| e.into_inner()) = next;
    S_OK
}
unsafe extern "win64" fn hvec_it_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    hvec_qi(HstringVector::from_iterable(p), riid, ppv)
}
unsafe extern "win64" fn hvec_it_add_ref(p: *mut c_void) -> u32 {
    hvec_add_ref(HstringVector::from_iterable(p))
}
unsafe extern "win64" fn hvec_it_release(p: *mut c_void) -> u32 {
    hvec_release(HstringVector::from_iterable(p))
}
unsafe extern "win64" fn hvec_it_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    hvec_get_iids(HstringVector::from_iterable(p), c, i)
}
unsafe extern "win64" fn hvec_it_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    hvec_get_rcn(HstringVector::from_iterable(p), out)
}
unsafe extern "win64" fn hvec_it_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    hvec_get_trust(HstringVector::from_iterable(p), out)
}
unsafe extern "win64" fn hvec_it_first(p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let vec = HstringVector::from_iterable(p);
    let snap = (*vec).items.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let iter = Box::into_raw(Box::new(HstringIterator {
        vtbl: hstr_iterator_vtbl(),
        refs: AtomicU32::new(1),
        items: snap,
        index: AtomicU32::new(0),
    }));
    std::ptr::write_unaligned(out, iter as *mut c_void);
    S_OK
}

fn hstr_vec_vtbl() -> *const usize {
    register_vtable_once(&HSTR_VEC_VTBL, || {
        [
            hvec_qi as *const () as usize,
            hvec_add_ref as *const () as usize,
            hvec_release as *const () as usize,
            hvec_get_iids as *const () as usize,
            hvec_get_rcn as *const () as usize,
            hvec_get_trust as *const () as usize,
            hvec_get_at as *const () as usize,
            hvec_get_size as *const () as usize,
            hvec_get_view as *const () as usize,
            hvec_index_of as *const () as usize,
            hvec_set_at as *const () as usize,
            hvec_insert_at as *const () as usize,
            hvec_remove_at as *const () as usize,
            hvec_append as *const () as usize,
            hvec_remove_at_end as *const () as usize,
            hvec_clear as *const () as usize,
            hvec_get_many as *const () as usize,
            hvec_replace_all as *const () as usize,
        ]
    })
}
fn hstr_vec_iter_vtbl() -> *const usize {
    register_vtable_once(&HSTR_VEC_ITER_VTBL, || {
        [
            hvec_it_qi as *const () as usize,
            hvec_it_add_ref as *const () as usize,
            hvec_it_release as *const () as usize,
            hvec_it_get_iids as *const () as usize,
            hvec_it_get_rcn as *const () as usize,
            hvec_it_get_trust as *const () as usize,
            hvec_it_first as *const () as usize,
        ]
    })
}

pub(crate) fn create_hstring_vector(items: Vec<String>) -> *mut c_void {
    Box::into_raw(Box::new(HstringVector {
        vtbl_vec: hstr_vec_vtbl(),
        vtbl_iter: hstr_vec_iter_vtbl(),
        refs: AtomicU32::new(1),
        items: Mutex::new(items),
    })) as *mut c_void
}

/// Drain an `IIterable<HSTRING>` (host or guest COM object) into a `Vec<String>`.
pub(crate) unsafe fn collect_iterable_hstrings(iterable: *mut c_void) -> Result<Vec<String>, HRESULT> {
    if iterable.is_null() {
        return Ok(Vec::new());
    }
    let mut iterator: *mut c_void = std::ptr::null_mut();
    let vtbl = std::ptr::read_unaligned(iterable as *const *const usize);
    if vtbl.is_null() {
        return Err(E_POINTER);
    }
    let first_fn = std::ptr::read_unaligned(vtbl.add(6));
    if first_fn == 0 {
        return Err(E_NOTIMPL);
    }
    let hr = crate::call_guest8(
        first_fn,
        iterable as u64,
        (&mut iterator as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 || iterator.is_null() {
        return Err(if hr < 0 { hr } else { E_FAIL });
    }
    let ivtbl = std::ptr::read_unaligned(iterator as *const *const usize);
    let get_current = std::ptr::read_unaligned(ivtbl.add(6));
    let get_has_current = std::ptr::read_unaligned(ivtbl.add(7));
    let move_next = std::ptr::read_unaligned(ivtbl.add(8));
    let mut out = Vec::new();
    for _ in 0..4096 {
        let mut has: u8 = 0;
        let hhr = crate::call_guest8(
            get_has_current,
            iterator as u64,
            (&mut has as *mut u8) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hhr < 0 || has == 0 {
            break;
        }
        let mut hstr: usize = 0;
        let chr = crate::call_guest8(
            get_current,
            iterator as u64,
            (&mut hstr as *mut usize) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if chr >= 0 {
            out.push(hstring_to_rust(hstr));
            let _ = WindowsDeleteString(hstr);
        }
        let mut moved: u8 = 0;
        let mhr = crate::call_guest8(
            move_next,
            iterator as u64,
            (&mut moved as *mut u8) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if mhr < 0 || moved == 0 {
            break;
        }
    }
    com_call_release(iterator);
    Ok(out)
}

// ---------------------------------------------------------------------------
// `IMapView<HSTRING, IInspectable*>` (for `IDeviceInformation::Properties`)
// ---------------------------------------------------------------------------

#[repr(C)]
struct PropMapView {
    vtbl_map: *const usize,
    vtbl_iter: *const usize,
    refs: AtomicU32,
    entries: Vec<(String, usize)>,
}

#[repr(C)]
struct PropKvp {
    vtbl: *const usize,
    refs: AtomicU32,
    key: String,
    val: usize,
}

#[repr(C)]
struct PropMapIter {
    vtbl: *const usize,
    refs: AtomicU32,
    map: *mut PropMapView,
    index: AtomicU32,
}

static PROP_MAP_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
static PROP_MAP_ITERABLE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static PROP_MAP_ITERATOR_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
static PROP_KVP_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

impl PropMapView {
    unsafe fn from_iterable(p: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_iter);
        (p as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn pmap_qi(this: *mut PropMapView, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if this.is_null() { return E_INVALIDARG; }
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IMapView_HSTRING_IInspectable {
        pmap_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IIterable_KVP_HSTRING_IInspectable {
        pmap_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_iter) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn pmap_add_ref(this: *mut PropMapView) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn pmap_release(this: *mut PropMapView) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let boxed = Box::from_raw(this);
        for (_, v) in &boxed.entries {
            if *v != 0 { com_call_release(*v as *mut c_void); }
        }
        drop(boxed);
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn pmap_get_iids(_this: *mut PropMapView, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IMapView_HSTRING_IInspectable, IID_IIterable_KVP_HSTRING_IInspectable], c, i)
}
unsafe extern "win64" fn pmap_get_rcn(_this: *mut PropMapView, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Foundation.Collections.IMapView`2<String, Object>", out)
}
unsafe extern "win64" fn pmap_get_trust(_this: *mut PropMapView, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn pmap_lookup(this: *mut PropMapView, key: usize, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let k = hstring_to_rust(key);
    if let Some((_, v)) = (*this).entries.iter().find(|(ek, _)| ek == &k) {
        if *v != 0 {
            com_call_add_ref(*v as *mut c_void);
            std::ptr::write_unaligned(out, *v as *mut c_void);
        }
        S_OK
    } else {
        E_BOUNDS
    }
}
unsafe extern "win64" fn pmap_size(this: *mut PropMapView, out: *mut u32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).entries.len() as u32);
    S_OK
}
unsafe extern "win64" fn pmap_has_key(this: *mut PropMapView, key: usize, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let k = hstring_to_rust(key);
    let found = (*this).entries.iter().any(|(ek, _)| ek == &k);
    std::ptr::write_unaligned(out, found as u8);
    S_OK
}
unsafe extern "win64" fn pmap_split(
    _this: *mut PropMapView,
    first: *mut *mut c_void,
    second: *mut *mut c_void,
) -> HRESULT {
    write_null_out(first);
    write_null_out(second);
    S_OK
}

unsafe extern "win64" fn pmap_it_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    pmap_qi(PropMapView::from_iterable(p), riid, ppv)
}
unsafe extern "win64" fn pmap_it_add_ref(p: *mut c_void) -> u32 {
    pmap_add_ref(PropMapView::from_iterable(p))
}
unsafe extern "win64" fn pmap_it_release(p: *mut c_void) -> u32 {
    pmap_release(PropMapView::from_iterable(p))
}
unsafe extern "win64" fn pmap_it_get_iids(p: *mut c_void, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    pmap_get_iids(PropMapView::from_iterable(p), c, i)
}
unsafe extern "win64" fn pmap_it_get_rcn(p: *mut c_void, out: *mut usize) -> HRESULT {
    pmap_get_rcn(PropMapView::from_iterable(p), out)
}
unsafe extern "win64" fn pmap_it_get_trust(p: *mut c_void, out: *mut i32) -> HRESULT {
    pmap_get_trust(PropMapView::from_iterable(p), out)
}
unsafe extern "win64" fn pmap_it_first(p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let map = PropMapView::from_iterable(p);
    pmap_add_ref(map);
    let iter = Box::into_raw(Box::new(PropMapIter {
        vtbl: prop_map_iterator_vtbl(),
        refs: AtomicU32::new(1),
        map,
        index: AtomicU32::new(0),
    }));
    std::ptr::write_unaligned(out, iter as *mut c_void);
    S_OK
}

unsafe extern "win64" fn pkvp_qi(this: *mut PropKvp, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IKeyValuePair_HSTRING_IInspectable {
        pkvp_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn pkvp_add_ref(this: *mut PropKvp) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn pkvp_release(this: *mut PropKvp) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let boxed = Box::from_raw(this);
        if boxed.val != 0 { com_call_release(boxed.val as *mut c_void); }
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn pkvp_get_iids(_this: *mut PropKvp, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IKeyValuePair_HSTRING_IInspectable], c, i)
}
unsafe extern "win64" fn pkvp_get_rcn(_this: *mut PropKvp, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Foundation.Collections.IKeyValuePair`2<String, Object>", out)
}
unsafe extern "win64" fn pkvp_get_trust(_this: *mut PropKvp, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn pkvp_get_key(this: *mut PropKvp, out: *mut usize) -> HRESULT {
    write_hstring_out(&(*this).key, out)
}
unsafe extern "win64" fn pkvp_get_val(this: *mut PropKvp, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if (*this).val != 0 {
        com_call_add_ref((*this).val as *mut c_void);
        std::ptr::write_unaligned(out, (*this).val as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn pmi_qi(this: *mut PropMapIter, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IIterator_KVP_HSTRING_IInspectable {
        pmi_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn pmi_add_ref(this: *mut PropMapIter) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn pmi_release(this: *mut PropMapIter) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let boxed = Box::from_raw(this);
        pmap_release(boxed.map);
        0
    } else { prev - 1 }
}
unsafe extern "win64" fn pmi_get_iids(_this: *mut PropMapIter, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IIterator_KVP_HSTRING_IInspectable], c, i)
}
unsafe extern "win64" fn pmi_get_rcn(_this: *mut PropMapIter, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Foundation.Collections.IIterator", out)
}
unsafe extern "win64" fn pmi_get_trust(_this: *mut PropMapIter, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn pmi_current(this: *mut PropMapIter, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    let idx = (*this).index.load(Ordering::Acquire) as usize;
    let Some((k, v)) = (&(*(*this).map).entries).get(idx) else { return E_BOUNDS; };
    if *v != 0 { com_call_add_ref(*v as *mut c_void); }
    let kvp = Box::into_raw(Box::new(PropKvp {
        vtbl: prop_kvp_vtbl(),
        refs: AtomicU32::new(1),
        key: k.clone(),
        val: *v,
    }));
    std::ptr::write_unaligned(out, kvp as *mut c_void);
    S_OK
}
unsafe extern "win64" fn pmi_has_current(this: *mut PropMapIter, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let idx = (*this).index.load(Ordering::Acquire) as usize;
    std::ptr::write_unaligned(out, (idx < (*(*this).map).entries.len()) as u8);
    S_OK
}
unsafe extern "win64" fn pmi_move_next(this: *mut PropMapIter, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    let len = (*(*this).map).entries.len();
    let cur = (*this).index.load(Ordering::Acquire) as usize;
    if cur < len {
        let next = cur + 1;
        (*this).index.store(next as u32, Ordering::Release);
        std::ptr::write_unaligned(out, (next < len) as u8);
    } else {
        std::ptr::write_unaligned(out, 0);
    }
    S_OK
}
unsafe extern "win64" fn pmi_get_many(
    this: *mut PropMapIter,
    cap: u32,
    items_out: *mut *mut c_void,
    actual: *mut u32,
) -> HRESULT {
    if actual.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(actual, 0);
    let len = (*(*this).map).entries.len();
    let cur = (*this).index.load(Ordering::Acquire) as usize;
    if cur >= len || cap == 0 { return S_OK; }
    if items_out.is_null() { return E_POINTER; }
    let count = (len - cur).min(cap as usize);
    for i in 0..count {
        let (k, v) = &(&(*(*this).map).entries)[cur + i];
        if *v != 0 { com_call_add_ref(*v as *mut c_void); }
        let kvp = Box::into_raw(Box::new(PropKvp {
            vtbl: prop_kvp_vtbl(),
            refs: AtomicU32::new(1),
            key: k.clone(),
            val: *v,
        }));
        std::ptr::write_unaligned(items_out.add(i), kvp as *mut c_void);
    }
    (*this).index.store((cur + count) as u32, Ordering::Release);
    std::ptr::write_unaligned(actual, count as u32);
    S_OK
}

fn prop_map_vtbl() -> *const usize {
    register_vtable_once(&PROP_MAP_VTBL, || {
        [
            pmap_qi as *const () as usize,
            pmap_add_ref as *const () as usize,
            pmap_release as *const () as usize,
            pmap_get_iids as *const () as usize,
            pmap_get_rcn as *const () as usize,
            pmap_get_trust as *const () as usize,
            pmap_lookup as *const () as usize,
            pmap_size as *const () as usize,
            pmap_has_key as *const () as usize,
            pmap_split as *const () as usize,
        ]
    })
}
fn prop_map_iterable_vtbl() -> *const usize {
    register_vtable_once(&PROP_MAP_ITERABLE_VTBL, || {
        [
            pmap_it_qi as *const () as usize,
            pmap_it_add_ref as *const () as usize,
            pmap_it_release as *const () as usize,
            pmap_it_get_iids as *const () as usize,
            pmap_it_get_rcn as *const () as usize,
            pmap_it_get_trust as *const () as usize,
            pmap_it_first as *const () as usize,
        ]
    })
}
fn prop_map_iterator_vtbl() -> *const usize {
    register_vtable_once(&PROP_MAP_ITERATOR_VTBL, || {
        [
            pmi_qi as *const () as usize,
            pmi_add_ref as *const () as usize,
            pmi_release as *const () as usize,
            pmi_get_iids as *const () as usize,
            pmi_get_rcn as *const () as usize,
            pmi_get_trust as *const () as usize,
            pmi_current as *const () as usize,
            pmi_has_current as *const () as usize,
            pmi_move_next as *const () as usize,
            pmi_get_many as *const () as usize,
        ]
    })
}
fn prop_kvp_vtbl() -> *const usize {
    register_vtable_once(&PROP_KVP_VTBL, || {
        [
            pkvp_qi as *const () as usize,
            pkvp_add_ref as *const () as usize,
            pkvp_release as *const () as usize,
            pkvp_get_iids as *const () as usize,
            pkvp_get_rcn as *const () as usize,
            pkvp_get_trust as *const () as usize,
            pkvp_get_key as *const () as usize,
            pkvp_get_val as *const () as usize,
        ]
    })
}

pub(crate) fn create_property_map_view(entries: Vec<(String, *mut c_void)>) -> *mut c_void {
    Box::into_raw(Box::new(PropMapView {
        vtbl_map: prop_map_vtbl(),
        vtbl_iter: prop_map_iterable_vtbl(),
        refs: AtomicU32::new(1),
        entries: entries.into_iter().map(|(k, v)| (k, v as usize)).collect(),
    })) as *mut c_void
}

// ---------------------------------------------------------------------------
// `IReference<u8>` (e.g. `IIPInformation::PrefixLength`, `IConnectionProfile2::GetSignalBars`)
// ---------------------------------------------------------------------------

#[repr(C)]
struct ReferenceU8 {
    vtbl: *const usize,
    refs: AtomicU32,
    value: u8,
}

static REF_U8_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

unsafe extern "win64" fn ref_u8_qi(this: *mut ReferenceU8, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IInspectable || iid == IID_IAgileObject || iid == IID_IReference_u8 {
        ref_u8_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else { E_NOINTERFACE }
}
unsafe extern "win64" fn ref_u8_add_ref(this: *mut ReferenceU8) -> u32 {
    if this.is_null() { return 0; }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}
unsafe extern "win64" fn ref_u8_release(this: *mut ReferenceU8) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { drop(Box::from_raw(this)); 0 } else { prev - 1 }
}
unsafe extern "win64" fn ref_u8_get_iids(_this: *mut ReferenceU8, c: *mut u32, i: *mut *mut Guid) -> HRESULT {
    write_iids_out(&[IID_IReference_u8], c, i)
}
unsafe extern "win64" fn ref_u8_get_rcn(_this: *mut ReferenceU8, out: *mut usize) -> HRESULT {
    write_hstring_out("Windows.Foundation.IReference`1<Byte>", out)
}
unsafe extern "win64" fn ref_u8_get_trust(_this: *mut ReferenceU8, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn ref_u8_get_value(this: *mut ReferenceU8, out: *mut u8) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, (*this).value);
    S_OK
}

fn ref_u8_vtbl() -> *const usize {
    register_vtable_once(&REF_U8_VTBL, || {
        [
            ref_u8_qi as *const () as usize,
            ref_u8_add_ref as *const () as usize,
            ref_u8_release as *const () as usize,
            ref_u8_get_iids as *const () as usize,
            ref_u8_get_rcn as *const () as usize,
            ref_u8_get_trust as *const () as usize,
            ref_u8_get_value as *const () as usize,
        ]
    })
}

pub(crate) fn create_reference_u8(value: u8) -> *mut c_void {
    Box::into_raw(Box::new(ReferenceU8 {
        vtbl: ref_u8_vtbl(),
        refs: AtomicU32::new(1),
        value,
    })) as *mut c_void
}

/// Duplicate an existing `HSTRING` into an unaligned output slot.
#[allow(dead_code)]
pub(crate) unsafe fn duplicate_hstring_out(src: usize, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let mut dup: usize = 0;
    let hr = WindowsDuplicateString(src, &mut dup);
    if hr >= 0 {
        std::ptr::write_unaligned(out, dup);
    }
    hr
}
