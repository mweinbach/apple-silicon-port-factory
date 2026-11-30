// Ported from Wine 11.23 dlls/windows.perception.stub/ (LGPL-2.1-or-later)
//! windows.perception.stub.dll: WinRT `Windows.Perception.Spatial.SpatialAnchorExporter`,
//! `Windows.Perception.Spatial.Surfaces.SpatialSurfaceObserver`, and
//! `Windows.Graphics.Holographic.HolographicSpace`, with completed
//! `IAsyncOperation<SpatialPerceptionAccessStatus>` (`DeniedBySystem = 3`).

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_release, guid,
    qi_helper, read_guid, register_vtable_once, write_null_out, ComObj, Guid,
    IID_IActivationFactory, IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const E_ILLEGAL_METHOD_CALL: HRESULT = 0x8000_000Eu32 as i32;
const E_ILLEGAL_DELEGATE_ASSIGNMENT: HRESULT = 0x8000_0018u32 as i32;

const RC_ANCHOR_EXPORTER: &str = "Windows.Perception.Spatial.SpatialAnchorExporter";
const RC_SURFACE_OBSERVER: &str = "Windows.Perception.Spatial.Surfaces.SpatialSurfaceObserver";
const RC_HOLOGRAPHIC_SPACE: &str = "Windows.Graphics.Holographic.HolographicSpace";

// Exact WinRT IIDs from Wine 11.23 IDLs
const IID_IAsyncInfo: Guid = guid("00000036-0000-0000-c000-000000000046");
const IID_IAsyncOperation_AccessStatus: Guid = guid("b425d126-1069-563f-a863-44a30a8f071d");

pub(crate) const IID_ISpatialAnchorExporterStatics: Guid =
    guid("ed2507b8-2475-439c-85ff-7fed341fdc88");
pub(crate) const IID_ISpatialAnchorExporter: Guid = guid("9a2a4338-24fb-4269-89c5-88304aeef20f");
pub(crate) const IID_ISpatialSurfaceObserverStatics: Guid =
    guid("165951ed-2108-4168-9175-87e027bc9285");
pub(crate) const IID_ISpatialSurfaceObserverStatics2: Guid =
    guid("0f534261-c55d-4e6b-a895-a19de69a42e3");
pub(crate) const IID_IHolographicSpaceStatics2: Guid =
    guid("0e777088-75fc-48af-8758-0652f6f07c59");
pub(crate) const IID_IHolographicSpaceStatics3: Guid =
    guid("3b00de3d-b1a3-4dfe-8e79-fec5909e6df8");
pub(crate) const IID_IHolographicSpaceInterop: Guid =
    guid("5c4ee536-6a98-4b86-a170-587013d6fd4b");
pub(crate) const IID_IHolographicSpace: Guid = guid("4380dba6-5e78-434f-807c-3433d1efe8b7");

const ASYNC_STATUS_COMPLETED: i32 = 1;
const ASYNC_STATUS_CLOSED: i32 = 4;
const SPATIAL_ACCESS_DENIED_BY_SYSTEM: i32 = 3;

#[repr(C)]
#[derive(Clone, Copy)]
struct HolographicAdapterId {
    low_part: u32,
    high_part: i32,
}

unsafe fn write_iids(out_count: *mut u32, out_iids: *mut *mut Guid, list: &[Guid]) -> HRESULT {
    if out_count.is_null() || out_iids.is_null() {
        return E_INVALIDARG;
    }
    let bytes = list.len() * std::mem::size_of::<Guid>();
    let buf = if bytes == 0 {
        std::ptr::null_mut()
    } else {
        let p = CoTaskMemAlloc(bytes);
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::copy_nonoverlapping(list.as_ptr() as *const u8, p as *mut u8, bytes);
        p as *mut Guid
    };
    std::ptr::write_unaligned(out_count, list.len() as u32);
    std::ptr::write_unaligned(out_iids, buf);
    S_OK
}

unsafe fn write_hstring(out: *mut usize, text: &str) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(text) {
        Ok(hs) => {
            std::ptr::write_unaligned(out, hs);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn write_trust_level(out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

struct EventRegistry {
    next_token: AtomicI64,
    handlers: Mutex<HashMap<i64, usize>>,
}

impl EventRegistry {
    fn new() -> Self {
        Self { next_token: AtomicI64::new(1), handlers: Mutex::new(HashMap::new()) }
    }
    unsafe fn add(&self, handler: *mut c_void, out_token: *mut i64) -> HRESULT {
        if out_token.is_null() {
            return E_POINTER;
        }
        if handler.is_null() {
            return E_INVALIDARG;
        }
        com_call_add_ref(handler);
        let tok = self.next_token.fetch_add(1, Ordering::Relaxed);
        {
            let mut guard = self.handlers.lock().unwrap();
            guard.insert(tok, handler as usize);
        }
        std::ptr::write_unaligned(out_token, tok);
        S_OK
    }
    unsafe fn remove(&self, token: i64) -> HRESULT {
        let removed = {
            let mut guard = self.handlers.lock().unwrap();
            guard.remove(&token)
        };
        if let Some(p) = removed {
            if p != 0 {
                com_call_release(p as *mut c_void);
            }
        }
        S_OK
    }
}

impl Drop for EventRegistry {
    fn drop(&mut self) {
        let mut to_release = Vec::new();
        if let Ok(mut guard) = self.handlers.lock() {
            for (_, v) in guard.drain() {
                if v != 0 {
                    to_release.push(v as *mut c_void);
                }
            }
        }
        for p in to_release {
            unsafe { com_call_release(p) };
        }
    }
}

// ============================================================================
// Completed IAsyncOperation<SpatialPerceptionAccessStatus> + IAsyncInfo
// ============================================================================

struct AsyncAccessState {
    status: i32,
    result: i32,
    handler_set: bool,
    handler: usize,
}

#[repr(C)]
struct AsyncAccessObj {
    vtbl_op: *const usize,
    vtbl_info: *const usize,
    refcount: AtomicU32,
    id: u32,
    state: Mutex<AsyncAccessState>,
}

static NEXT_ASYNC_ID: AtomicU32 = AtomicU32::new(1);
static ASYNC_OP_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static ASYNC_INFO_VTBL: OnceLock<[usize; 11]> = OnceLock::new();

impl Drop for AsyncAccessObj {
    fn drop(&mut self) {
        let handler = {
            let mut st = self.state.lock().unwrap();
            let h = st.handler;
            st.handler = 0;
            h
        };
        if handler != 0 {
            unsafe { com_call_release(handler as *mut c_void) };
        }
    }
}

impl AsyncAccessObj {
    unsafe fn from_slot(this: *mut c_void, slot: usize) -> *mut Self {
        (this as *mut u8).sub(slot * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IAsyncOperation_AccessStatus
        {
            std::ptr::addr_of_mut!((*this).vtbl_op) as *mut c_void
        } else if iid == IID_IAsyncInfo {
            std::ptr::addr_of_mut!((*this).vtbl_info) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
    unsafe fn release_impl(this: *mut Self) -> u32 {
        let prev = (*this).refcount.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }
}

unsafe extern "win64" fn ao_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AsyncAccessObj::qi_impl(AsyncAccessObj::from_slot(this, 0), riid, ppv)
}
unsafe extern "win64" fn ao_ar(this: *mut c_void) -> u32 {
    (*AsyncAccessObj::from_slot(this, 0)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn ao_rel(this: *mut c_void) -> u32 {
    AsyncAccessObj::release_impl(AsyncAccessObj::from_slot(this, 0))
}
unsafe extern "win64" fn ao_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IAsyncOperation_AccessStatus, IID_IAsyncInfo])
}
unsafe extern "win64" fn ao_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(
        out,
        "Windows.Foundation.IAsyncOperation`1<Windows.Perception.Spatial.SpatialPerceptionAccessStatus>",
    )
}
unsafe extern "win64" fn ao_trust(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn ao_put_completed(this: *mut c_void, handler: *mut c_void) -> HRESULT {
    let obj = AsyncAccessObj::from_slot(this, 0);
    let status = {
        let mut st = (*obj).state.lock().unwrap();
        if st.status == ASYNC_STATUS_CLOSED {
            return E_ILLEGAL_METHOD_CALL;
        }
        if st.handler_set {
            return E_ILLEGAL_DELEGATE_ASSIGNMENT;
        }
        st.handler_set = true;
        st.status
    };
    if !handler.is_null() {
        // Invoke IAsyncOperationCompletedHandler::Invoke (slot 3) outside any mutex
        com_call_add_ref(handler);
        let op_iface = std::ptr::addr_of_mut!((*obj).vtbl_op) as *mut c_void;
        let _ = com_call_slot(handler, 3, op_iface as u64, status as u32 as u64, 0);
        com_call_release(handler);
    }
    S_OK
}
unsafe extern "win64" fn ao_get_completed(
    this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let obj = &*AsyncAccessObj::from_slot(this, 0);
    let st = obj.state.lock().unwrap();
    if st.status == ASYNC_STATUS_CLOSED {
        return E_ILLEGAL_METHOD_CALL;
    }
    S_OK
}
unsafe extern "win64" fn ao_get_results(this: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = &*AsyncAccessObj::from_slot(this, 0);
    let st = obj.state.lock().unwrap();
    if st.status == ASYNC_STATUS_CLOSED {
        return E_ILLEGAL_METHOD_CALL;
    }
    std::ptr::write_unaligned(out, st.result);
    S_OK
}

unsafe extern "win64" fn ai_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AsyncAccessObj::qi_impl(AsyncAccessObj::from_slot(this, 1), riid, ppv)
}
unsafe extern "win64" fn ai_ar(this: *mut c_void) -> u32 {
    (*AsyncAccessObj::from_slot(this, 1)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn ai_rel(this: *mut c_void) -> u32 {
    AsyncAccessObj::release_impl(AsyncAccessObj::from_slot(this, 1))
}
unsafe extern "win64" fn ai_get_id(this: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = &*AsyncAccessObj::from_slot(this, 1);
    let st = obj.state.lock().unwrap();
    if st.status == ASYNC_STATUS_CLOSED {
        return E_ILLEGAL_METHOD_CALL;
    }
    std::ptr::write_unaligned(out, obj.id);
    S_OK
}
unsafe extern "win64" fn ai_get_status(this: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = &*AsyncAccessObj::from_slot(this, 1);
    let st = obj.state.lock().unwrap();
    if st.status == ASYNC_STATUS_CLOSED {
        return E_ILLEGAL_METHOD_CALL;
    }
    std::ptr::write_unaligned(out, st.status);
    S_OK
}
unsafe extern "win64" fn ai_get_error_code(this: *mut c_void, out: *mut HRESULT) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = &*AsyncAccessObj::from_slot(this, 1);
    let st = obj.state.lock().unwrap();
    if st.status == ASYNC_STATUS_CLOSED {
        return E_ILLEGAL_METHOD_CALL;
    }
    std::ptr::write_unaligned(out, S_OK);
    S_OK
}
unsafe extern "win64" fn ai_cancel(this: *mut c_void) -> HRESULT {
    let obj = &*AsyncAccessObj::from_slot(this, 1);
    let st = obj.state.lock().unwrap();
    if st.status == ASYNC_STATUS_CLOSED {
        return E_ILLEGAL_METHOD_CALL;
    }
    S_OK
}
unsafe extern "win64" fn ai_close(this: *mut c_void) -> HRESULT {
    let obj = &*AsyncAccessObj::from_slot(this, 1);
    let mut st = obj.state.lock().unwrap();
    st.status = ASYNC_STATUS_CLOSED;
    S_OK
}

unsafe fn create_access_denied_async() -> *mut c_void {
    let v_op = register_vtable_once(&ASYNC_OP_VTBL, || {
        [
            ao_qi as *const () as usize,
            ao_ar as *const () as usize,
            ao_rel as *const () as usize,
            ao_iids as *const () as usize,
            ao_name as *const () as usize,
            ao_trust as *const () as usize,
            ao_put_completed as *const () as usize,
            ao_get_completed as *const () as usize,
            ao_get_results as *const () as usize,
        ]
    });
    let v_info = register_vtable_once(&ASYNC_INFO_VTBL, || {
        [
            ai_qi as *const () as usize,
            ai_ar as *const () as usize,
            ai_rel as *const () as usize,
            ao_iids as *const () as usize,
            ao_name as *const () as usize,
            ao_trust as *const () as usize,
            ai_get_id as *const () as usize,
            ai_get_status as *const () as usize,
            ai_get_error_code as *const () as usize,
            ai_cancel as *const () as usize,
            ai_close as *const () as usize,
        ]
    });
    Box::into_raw(Box::new(AsyncAccessObj {
        vtbl_op: v_op,
        vtbl_info: v_info,
        refcount: AtomicU32::new(1),
        id: NEXT_ASYNC_ID.fetch_add(1, Ordering::Relaxed),
        state: Mutex::new(AsyncAccessState {
            status: ASYNC_STATUS_COMPLETED,
            result: SPATIAL_ACCESS_DENIED_BY_SYSTEM,
            handler_set: false,
            handler: 0,
        }),
    })) as *mut c_void
}

// ============================================================================
// SpatialAnchorExporter
// ============================================================================

struct AnchorExporterData;
static ANCHOR_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

unsafe extern "win64" fn ae_qi(
    this: *mut ComObj<AnchorExporterData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_ISpatialAnchorExporter])
}
unsafe extern "win64" fn ae_iids(
    _this: *mut ComObj<AnchorExporterData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_ISpatialAnchorExporter])
}
unsafe extern "win64" fn ae_name(
    _this: *mut ComObj<AnchorExporterData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, RC_ANCHOR_EXPORTER)
}
unsafe extern "win64" fn ae_trust(_this: *mut ComObj<AnchorExporterData>, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn ae_get_sufficiency_async(
    _this: *mut ComObj<AnchorExporterData>,
    _anchor: *mut c_void,
    _purpose: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn ae_try_export_async(
    _this: *mut ComObj<AnchorExporterData>,
    _anchor: *mut c_void,
    _purpose: i32,
    _stream: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}

unsafe fn create_anchor_exporter() -> *mut c_void {
    let vtbl = register_vtable_once(&ANCHOR_VTBL, || {
        [
            ae_qi as *const () as usize,
            com_add_ref::<AnchorExporterData> as *const () as usize,
            com_release::<AnchorExporterData> as *const () as usize,
            ae_iids as *const () as usize,
            ae_name as *const () as usize,
            ae_trust as *const () as usize,
            ae_get_sufficiency_async as *const () as usize,
            ae_try_export_async as *const () as usize,
        ]
    });
    ComObj::new(vtbl, AnchorExporterData) as *mut c_void
}

#[repr(C)]
struct AnchorFactoryObj {
    vtbl_fac: *const usize,
    vtbl_stat: *const usize,
    refcount: AtomicU32,
}

static AEF_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static AEF_STAT_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static AEF_SINGLETON: OnceLock<usize> = OnceLock::new();

impl AnchorFactoryObj {
    unsafe fn from_slot(this: *mut c_void, slot: usize) -> *mut Self {
        (this as *mut u8).sub(slot * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IActivationFactory
        {
            std::ptr::addr_of_mut!((*this).vtbl_fac) as *mut c_void
        } else if iid == IID_ISpatialAnchorExporterStatics {
            std::ptr::addr_of_mut!((*this).vtbl_stat) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

unsafe extern "win64" fn aef_fac_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AnchorFactoryObj::qi_impl(AnchorFactoryObj::from_slot(this, 0), riid, ppv)
}
unsafe extern "win64" fn aef_fac_ar(this: *mut c_void) -> u32 {
    (*AnchorFactoryObj::from_slot(this, 0)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn aef_fac_rel(this: *mut c_void) -> u32 {
    (*AnchorFactoryObj::from_slot(this, 0))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn aef_stat_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    AnchorFactoryObj::qi_impl(AnchorFactoryObj::from_slot(this, 1), riid, ppv)
}
unsafe extern "win64" fn aef_stat_ar(this: *mut c_void) -> u32 {
    (*AnchorFactoryObj::from_slot(this, 1)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn aef_stat_rel(this: *mut c_void) -> u32 {
    (*AnchorFactoryObj::from_slot(this, 1))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn aef_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IActivationFactory, IID_ISpatialAnchorExporterStatics])
}
unsafe extern "win64" fn aef_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_ANCHOR_EXPORTER)
}
unsafe extern "win64" fn aef_trust(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn aef_activate(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn aef_get_default(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_anchor_exporter());
    S_OK
}
unsafe extern "win64" fn aef_request_access_async(
    _this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_access_denied_async());
    S_OK
}

fn anchor_factory() -> *mut c_void {
    *AEF_SINGLETON.get_or_init(|| {
        let vf = register_vtable_once(&AEF_FAC_VTBL, || {
            [
                aef_fac_qi as *const () as usize,
                aef_fac_ar as *const () as usize,
                aef_fac_rel as *const () as usize,
                aef_iids as *const () as usize,
                aef_name as *const () as usize,
                aef_trust as *const () as usize,
                aef_activate as *const () as usize,
            ]
        });
        let vs = register_vtable_once(&AEF_STAT_VTBL, || {
            [
                aef_stat_qi as *const () as usize,
                aef_stat_ar as *const () as usize,
                aef_stat_rel as *const () as usize,
                aef_iids as *const () as usize,
                aef_name as *const () as usize,
                aef_trust as *const () as usize,
                aef_get_default as *const () as usize,
                aef_request_access_async as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(AnchorFactoryObj {
            vtbl_fac: vf,
            vtbl_stat: vs,
            refcount: AtomicU32::new(1),
        })) as usize
    }) as *mut c_void
}

// ============================================================================
// SpatialSurfaceObserver Factory
// ============================================================================

#[repr(C)]
struct ObserverFactoryObj {
    vtbl_fac: *const usize,
    vtbl_s1: *const usize,
    vtbl_s2: *const usize,
    refcount: AtomicU32,
}

static OBS_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static OBS_S1_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static OBS_S2_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static OBS_SINGLETON: OnceLock<usize> = OnceLock::new();

impl ObserverFactoryObj {
    unsafe fn from_slot(this: *mut c_void, slot: usize) -> *mut Self {
        (this as *mut u8).sub(slot * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IActivationFactory
        {
            std::ptr::addr_of_mut!((*this).vtbl_fac) as *mut c_void
        } else if iid == IID_ISpatialSurfaceObserverStatics {
            std::ptr::addr_of_mut!((*this).vtbl_s1) as *mut c_void
        } else if iid == IID_ISpatialSurfaceObserverStatics2 {
            std::ptr::addr_of_mut!((*this).vtbl_s2) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

macro_rules! obs_iunk {
    ($slot:expr, $qi:ident, $ar:ident, $rel:ident) => {
        unsafe extern "win64" fn $qi(
            this: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            ObserverFactoryObj::qi_impl(ObserverFactoryObj::from_slot(this, $slot), riid, ppv)
        }
        unsafe extern "win64" fn $ar(this: *mut c_void) -> u32 {
            (*ObserverFactoryObj::from_slot(this, $slot)).refcount.fetch_add(1, Ordering::Relaxed)
                + 1
        }
        unsafe extern "win64" fn $rel(this: *mut c_void) -> u32 {
            (*ObserverFactoryObj::from_slot(this, $slot))
                .refcount
                .fetch_sub(1, Ordering::AcqRel)
                .saturating_sub(1)
                .max(1)
        }
    };
}
obs_iunk!(0, obs_fac_qi, obs_fac_ar, obs_fac_rel);
obs_iunk!(1, obs_s1_qi, obs_s1_ar, obs_s1_rel);
obs_iunk!(2, obs_s2_qi, obs_s2_ar, obs_s2_rel);

unsafe extern "win64" fn obs_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(
        count,
        iids,
        &[
            IID_IActivationFactory,
            IID_ISpatialSurfaceObserverStatics,
            IID_ISpatialSurfaceObserverStatics2,
        ],
    )
}
unsafe extern "win64" fn obs_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_SURFACE_OBSERVER)
}
unsafe extern "win64" fn obs_trust(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn obs_activate(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn obs_is_supported(_this: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

fn observer_factory() -> *mut c_void {
    *OBS_SINGLETON.get_or_init(|| {
        let vf = register_vtable_once(&OBS_FAC_VTBL, || {
            [
                obs_fac_qi as *const () as usize,
                obs_fac_ar as *const () as usize,
                obs_fac_rel as *const () as usize,
                obs_iids as *const () as usize,
                obs_name as *const () as usize,
                obs_trust as *const () as usize,
                obs_activate as *const () as usize,
            ]
        });
        let vs1 = register_vtable_once(&OBS_S1_VTBL, || {
            [
                obs_s1_qi as *const () as usize,
                obs_s1_ar as *const () as usize,
                obs_s1_rel as *const () as usize,
                obs_iids as *const () as usize,
                obs_name as *const () as usize,
                obs_trust as *const () as usize,
                aef_request_access_async as *const () as usize,
            ]
        });
        let vs2 = register_vtable_once(&OBS_S2_VTBL, || {
            [
                obs_s2_qi as *const () as usize,
                obs_s2_ar as *const () as usize,
                obs_s2_rel as *const () as usize,
                obs_iids as *const () as usize,
                obs_name as *const () as usize,
                obs_trust as *const () as usize,
                obs_is_supported as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(ObserverFactoryObj {
            vtbl_fac: vf,
            vtbl_s1: vs1,
            vtbl_s2: vs2,
            refcount: AtomicU32::new(1),
        })) as usize
    }) as *mut c_void
}

// ============================================================================
// HolographicSpace (IHolographicSpace + Statics2 + Statics3 + Interop)
// ============================================================================

struct HoloSpaceData {
    events: EventRegistry,
}

static HOLO_SPACE_VTBL: OnceLock<[usize; 13]> = OnceLock::new();

unsafe extern "win64" fn hs_qi(
    this: *mut ComObj<HoloSpaceData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_IHolographicSpace])
}
unsafe extern "win64" fn hs_iids(
    _this: *mut ComObj<HoloSpaceData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IHolographicSpace])
}
unsafe extern "win64" fn hs_name(_this: *mut ComObj<HoloSpaceData>, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_HOLOGRAPHIC_SPACE)
}
unsafe extern "win64" fn hs_trust(_this: *mut ComObj<HoloSpaceData>, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn hs_get_primary_adapter_id(
    _this: *mut ComObj<HoloSpaceData>,
    out: *mut HolographicAdapterId,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, HolographicAdapterId { low_part: 0, high_part: 0 });
    S_OK
}
unsafe extern "win64" fn hs_set_d3d11_device(
    _this: *mut ComObj<HoloSpaceData>,
    _dev: *mut c_void,
) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn hs_add_event(
    this: *mut ComObj<HoloSpaceData>,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    ComObj::inner(this).events.add(handler, token)
}
unsafe extern "win64" fn hs_remove_event(
    this: *mut ComObj<HoloSpaceData>,
    token: i64,
) -> HRESULT {
    ComObj::inner(this).events.remove(token)
}
unsafe extern "win64" fn hs_create_next_frame(
    _this: *mut ComObj<HoloSpaceData>,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}

unsafe fn create_holographic_space() -> *mut c_void {
    let vtbl = register_vtable_once(&HOLO_SPACE_VTBL, || {
        [
            hs_qi as *const () as usize,
            com_add_ref::<HoloSpaceData> as *const () as usize,
            com_release::<HoloSpaceData> as *const () as usize,
            hs_iids as *const () as usize,
            hs_name as *const () as usize,
            hs_trust as *const () as usize,
            hs_get_primary_adapter_id as *const () as usize,
            hs_set_d3d11_device as *const () as usize,
            hs_add_event as *const () as usize,
            hs_remove_event as *const () as usize,
            hs_add_event as *const () as usize,
            hs_remove_event as *const () as usize,
            hs_create_next_frame as *const () as usize,
        ]
    });
    ComObj::new(vtbl, HoloSpaceData { events: EventRegistry::new() }) as *mut c_void
}

#[repr(C)]
struct HoloFactoryObj {
    vtbl_fac: *const usize,
    vtbl_s2: *const usize,
    vtbl_s3: *const usize,
    vtbl_interop: *const usize,
    refcount: AtomicU32,
    events: EventRegistry,
}

static HF_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static HF_S2_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
static HF_S3_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static HF_INT_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static HF_SINGLETON: OnceLock<usize> = OnceLock::new();

impl HoloFactoryObj {
    unsafe fn from_slot(this: *mut c_void, slot: usize) -> *mut Self {
        (this as *mut u8).sub(slot * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IActivationFactory
        {
            std::ptr::addr_of_mut!((*this).vtbl_fac) as *mut c_void
        } else if iid == IID_IHolographicSpaceStatics2 {
            std::ptr::addr_of_mut!((*this).vtbl_s2) as *mut c_void
        } else if iid == IID_IHolographicSpaceStatics3 {
            std::ptr::addr_of_mut!((*this).vtbl_s3) as *mut c_void
        } else if iid == IID_IHolographicSpaceInterop {
            std::ptr::addr_of_mut!((*this).vtbl_interop) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

macro_rules! hf_iunk {
    ($slot:expr, $qi:ident, $ar:ident, $rel:ident) => {
        unsafe extern "win64" fn $qi(
            this: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            HoloFactoryObj::qi_impl(HoloFactoryObj::from_slot(this, $slot), riid, ppv)
        }
        unsafe extern "win64" fn $ar(this: *mut c_void) -> u32 {
            (*HoloFactoryObj::from_slot(this, $slot)).refcount.fetch_add(1, Ordering::Relaxed) + 1
        }
        unsafe extern "win64" fn $rel(this: *mut c_void) -> u32 {
            (*HoloFactoryObj::from_slot(this, $slot))
                .refcount
                .fetch_sub(1, Ordering::AcqRel)
                .saturating_sub(1)
                .max(1)
        }
    };
}
hf_iunk!(0, hf_fac_qi, hf_fac_ar, hf_fac_rel);
hf_iunk!(1, hf_s2_qi, hf_s2_ar, hf_s2_rel);
hf_iunk!(2, hf_s3_qi, hf_s3_ar, hf_s3_rel);
hf_iunk!(3, hf_int_qi, hf_int_ar, hf_int_rel);

unsafe extern "win64" fn hf_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(
        count,
        iids,
        &[
            IID_IActivationFactory,
            IID_IHolographicSpaceStatics2,
            IID_IHolographicSpaceStatics3,
            IID_IHolographicSpaceInterop,
        ],
    )
}
unsafe extern "win64" fn hf_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_HOLOGRAPHIC_SPACE)
}
unsafe extern "win64" fn hf_trust(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn hf_activate(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn hf_bool_false(_this: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn hf_s2_add_avail_changed(
    this: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    (*HoloFactoryObj::from_slot(this, 1)).events.add(handler, token)
}
unsafe extern "win64" fn hf_s2_remove_avail_changed(this: *mut c_void, token: i64) -> HRESULT {
    (*HoloFactoryObj::from_slot(this, 1)).events.remove(token)
}
unsafe extern "win64" fn hf_create_for_window(
    _this: *mut c_void,
    _hwnd: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let space = create_holographic_space();
    let hr = com_call_qi(space, &iid, ppv);
    com_call_release(space);
    hr
}

fn holographic_space_factory() -> *mut c_void {
    *HF_SINGLETON.get_or_init(|| {
        let vf = register_vtable_once(&HF_FAC_VTBL, || {
            [
                hf_fac_qi as *const () as usize,
                hf_fac_ar as *const () as usize,
                hf_fac_rel as *const () as usize,
                hf_iids as *const () as usize,
                hf_name as *const () as usize,
                hf_trust as *const () as usize,
                hf_activate as *const () as usize,
            ]
        });
        let vs2 = register_vtable_once(&HF_S2_VTBL, || {
            [
                hf_s2_qi as *const () as usize,
                hf_s2_ar as *const () as usize,
                hf_s2_rel as *const () as usize,
                hf_iids as *const () as usize,
                hf_name as *const () as usize,
                hf_trust as *const () as usize,
                hf_bool_false as *const () as usize,
                hf_bool_false as *const () as usize,
                hf_s2_add_avail_changed as *const () as usize,
                hf_s2_remove_avail_changed as *const () as usize,
            ]
        });
        let vs3 = register_vtable_once(&HF_S3_VTBL, || {
            [
                hf_s3_qi as *const () as usize,
                hf_s3_ar as *const () as usize,
                hf_s3_rel as *const () as usize,
                hf_iids as *const () as usize,
                hf_name as *const () as usize,
                hf_trust as *const () as usize,
                hf_bool_false as *const () as usize,
            ]
        });
        let vi = register_vtable_once(&HF_INT_VTBL, || {
            [
                hf_int_qi as *const () as usize,
                hf_int_ar as *const () as usize,
                hf_int_rel as *const () as usize,
                hf_iids as *const () as usize,
                hf_name as *const () as usize,
                hf_trust as *const () as usize,
                hf_create_for_window as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(HoloFactoryObj {
            vtbl_fac: vf,
            vtbl_s2: vs2,
            vtbl_s3: vs3,
            vtbl_interop: vi,
            refcount: AtomicU32::new(1),
            events: EventRegistry::new(),
        })) as usize
    }) as *mut c_void
}

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> Option<HRESULT> {
    match class_name {
        RC_ANCHOR_EXPORTER => Some(com_call_qi(anchor_factory(), riid, ppv)),
        RC_SURFACE_OBSERVER => Some(com_call_qi(observer_factory(), riid, ppv)),
        RC_HOLOGRAPHIC_SPACE => Some(com_call_qi(holographic_space_factory(), riid, ppv)),
        _ => None,
    }
}

// ============================================================================
// DLL Exports (matching Wine 11.23 windows.perception.stub.spec)
// ============================================================================

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let name = hstring_to_rust(activatable_class_id);
    try_get_activation_factory(&name, &IID_IActivationFactory, factory)
        .unwrap_or(CLASS_E_CLASSNOTAVAILABLE)
}

pub unsafe extern "win64" fn DllGetActivationFactoryPerceptionStub(
    activatable_class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    DllGetActivationFactory(activatable_class_id, factory)
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const u8,
    _riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn GetProxyDllInfo(
    pp_proxy_info: *mut *mut c_void,
    pp_clsid: *mut *mut c_void,
) {
    write_null_out(pp_proxy_info);
    write_null_out(pp_clsid);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::combase::WindowsDeleteString;

    #[test]
    fn perception_observer_and_anchor_access_denied() {
        unsafe {
            let cls = rust_to_hstring(RC_SURFACE_OBSERVER).unwrap();
            let mut fac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactoryPerceptionStub(cls, &mut fac), S_OK);
            WindowsDeleteString(cls);

            let mut s2 = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_ISpatialSurfaceObserverStatics2, &mut s2), S_OK);
            let mut supported = 1u8;
            assert_eq!(com_call_slot(s2, 6, &mut supported as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(supported, 0);

            let mut s1 = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_ISpatialSurfaceObserverStatics, &mut s1), S_OK);
            let mut op = std::ptr::null_mut();
            assert_eq!(com_call_slot(s1, 6, &mut op as *mut _ as u64, 0, 0), S_OK);

            let mut info = std::ptr::null_mut();
            assert_eq!(com_call_qi(op, &IID_IAsyncInfo, &mut info), S_OK);
            let mut status = 0i32;
            assert_eq!(com_call_slot(info, 7, &mut status as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(status, ASYNC_STATUS_COMPLETED);

            let mut access = 0i32;
            assert_eq!(com_call_slot(op, 8, &mut access as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(access, SPATIAL_ACCESS_DENIED_BY_SYSTEM);

            com_call_release(info);
            com_call_release(op);
            com_call_release(s1);
            com_call_release(s2);
            com_call_release(fac);
        }
    }

    #[test]
    fn holographic_space_unsupported_and_interop() {
        unsafe {
            let cls = rust_to_hstring(RC_HOLOGRAPHIC_SPACE).unwrap();
            let mut fac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            WindowsDeleteString(cls);

            let mut s2 = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IHolographicSpaceStatics2, &mut s2), S_OK);
            let mut v = 1u8;
            assert_eq!(com_call_slot(s2, 6, &mut v as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(v, 0);

            let mut interop = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IHolographicSpaceInterop, &mut interop), S_OK);
            let mut space: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    interop,
                    6,
                    0x1000,
                    &IID_IHolographicSpace as *const Guid as u64,
                    &mut space as *mut _ as u64,
                ),
                S_OK
            );
            assert!(!space.is_null());

            com_call_release(space);
            com_call_release(interop);
            com_call_release(s2);
            com_call_release(fac);
        }
    }

    #[test]
    fn exports_present_in_windows_perception_stub_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "windows_perception_stub.dll")
            .expect("windows_perception_stub.dll missing");
        for sym in [
            "DllCanUnloadNow",
            "DllGetActivationFactory",
            "DllGetActivationFactoryPerceptionStub",
            "DllGetClassObject",
            "GetProxyDllInfo",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }
}
