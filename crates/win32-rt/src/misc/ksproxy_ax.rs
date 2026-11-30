// Ported from Wine 11.23 dlls/ksproxy.ax/ and include/ks.h (LGPL-2.1-or-later)

//! `ksproxy.ax`: WDM Streaming ActiveMovie Proxy filter and Kernel Streaming helper DLL.
//!
//! Exports `DllCanUnloadNow`, `DllGetClassObject`, `DllRegisterServer`,
//! `DllUnregisterServer`, `KsGetMediaType`, `KsGetMediaTypeCount`,
//! `KsGetMultiplePinFactoryItems`, `KsOpenDefaultDevice`,
//! `KsResolveRequiredAttributes`, and `KsSynchronousDeviceControl`.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, guid, read_guid,
    register_vtable_once, write_guid, write_null_out, ComObj, Guid, IID_IClassFactory,
    IID_IPersist, IID_IUnknown,
};
use crate::misc::quartz::abi::{
    alloc_cotask_wide, encode_fixed_wide, AmMediaType, FilterInfo, CLASS_E_CLASSNOTAVAILABLE,
    CLASS_E_NOAGGREGATION, IID_IBaseFilter, IID_IMediaFilter, MAX_FILTER_NAME, VFW_E_NOT_FOUND,
};
use crate::misc::quartz::filters::create_enum_pins;
use crate::strings::from_wide;
use crate::types::err::{ERROR_FILE_NOT_FOUND, ERROR_NOT_SUPPORTED};
use crate::types::{
    BOOL, DWORD, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, HANDLE,
    HRESULT, INVALID_HANDLE_VALUE, LPCWSTR, LPWSTR, S_FALSE, S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// WDM KS Proxy CLSIDs, IIDs, Constants & Structures (ks.h / ksproxy.h)
// ============================================================================

pub const CLSID_Proxy: Guid = guid("17cca71b-ecd7-11d0-b908-00a0c9223196");
pub const CLSID_KsClockForwarder: Guid = guid("877e4351-6fea-11d0-b863-00aa00a216a1");
pub const CLSID_KsQualityForwarder: Guid = guid("e05592e4-c0b5-11d0-a439-00a0c9223196");

pub const IID_IKsObject: Guid = guid("423c13a2-2070-11d0-9ef7-00aa00a216a1");
pub const IID_IKsPropertySet: Guid = guid("31efac30-515c-11d0-a9aa-00aa0061be93");

const E_HANDLE: HRESULT = 0x8007_0006u32 as HRESULT;
const HRESULT_ERROR_NOT_SUPPORTED: HRESULT = (0x8007_0000u32 | ERROR_NOT_SUPPORTED) as HRESULT;
const HRESULT_ERROR_FILE_NOT_FOUND: HRESULT = (0x8007_0000u32 | ERROR_FILE_NOT_FOUND) as HRESULT;

pub const KSDATARANGE_ATTRIBUTES: u32 = 1 << 1;
pub const KSDATARANGE_REQUIRED_ATTRIBUTES: u32 = 1 << 2;
pub const KSATTRIBUTE_REQUIRED: u32 = 0x0000_0001;

const STATE_STOPPED: u32 = 0;
const STATE_PAUSED: u32 = 1;
const STATE_RUNNING: u32 = 2;

/// `KSDATAFORMAT` / `KSDATARANGE` (`ks.h`, 64 bytes on Win64).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct KsDataRange {
    pub format_size: u32,
    pub flags: u32,
    pub sample_size: u32,
    pub reserved: u32,
    pub major_format: Guid,
    pub sub_format: Guid,
    pub specifier: Guid,
}
const _: () = assert!(std::mem::size_of::<KsDataRange>() == 64);

/// `KSMULTIPLE_ITEM` (`ks.h`, 8 bytes).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct KsMultipleItem {
    pub size: u32,
    pub count: u32,
}
const _: () = assert!(std::mem::size_of::<KsMultipleItem>() == 8);

/// `KSATTRIBUTE` (`ks.h`, 24 bytes).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct KsAttribute {
    pub size: u32,
    pub flags: u32,
    pub attribute: Guid,
}
const _: () = assert!(std::mem::size_of::<KsAttribute>() == 24);

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

#[inline]
fn is_invalid_handle(h: HANDLE) -> bool {
    h.is_null() || h == INVALID_HANDLE_VALUE
}

// ============================================================================
// Lock-Safe COM Pointer Holder
// ============================================================================

struct OwnedCom(usize);

impl OwnedCom {
    unsafe fn retain(p: *mut c_void) -> Option<Arc<Self>> {
        if p.is_null() {
            None
        } else {
            com_call_add_ref(p);
            Some(Arc::new(Self(p as usize)))
        }
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for OwnedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { com_call_release(self.0 as *mut c_void) };
        }
    }
}

// ============================================================================
// KS Proxy COM Filter (`IBaseFilter` + `IKsObject` + `IKsPropertySet`)
// ============================================================================

struct KsProxyState {
    clsid: Guid,
    filter_state: u32,
    name: String,
    graph: usize,
    sync_source: Option<Arc<OwnedCom>>,
}

#[repr(C)]
struct KsProxyObj {
    vtbl_filter: *const usize,
    vtbl_ks_obj: *const usize,
    vtbl_ks_prop: *const usize,
    refs: AtomicU32,
    state: Mutex<KsProxyState>,
}

fn filter_vtbl() -> *const usize {
    static V: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            flt_qi as *const () as usize,
            flt_add_ref as *const () as usize,
            flt_release as *const () as usize,
            flt_get_class_id as *const () as usize,
            flt_stop as *const () as usize,
            flt_pause as *const () as usize,
            flt_run as *const () as usize,
            flt_get_state as *const () as usize,
            flt_set_sync_source as *const () as usize,
            flt_get_sync_source as *const () as usize,
            flt_enum_pins as *const () as usize,
            flt_find_pin as *const () as usize,
            flt_query_filter_info as *const () as usize,
            flt_join_filter_graph as *const () as usize,
            flt_query_vendor_info as *const () as usize,
        ]
    })
}

fn ks_obj_vtbl() -> *const usize {
    static V: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            kso_qi as *const () as usize,
            kso_add_ref as *const () as usize,
            kso_release as *const () as usize,
            kso_get_object_handle as *const () as usize,
        ]
    })
}

fn ks_prop_vtbl() -> *const usize {
    static V: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            ksp_qi as *const () as usize,
            ksp_add_ref as *const () as usize,
            ksp_release as *const () as usize,
            ksp_set as *const () as usize,
            ksp_get as *const () as usize,
            ksp_query_supported as *const () as usize,
        ]
    })
}

#[inline]
unsafe fn obj_from_filter(this: usize) -> *mut KsProxyObj {
    this as *mut KsProxyObj
}

#[inline]
unsafe fn obj_from_kso(this: usize) -> *mut KsProxyObj {
    let off = std::mem::offset_of!(KsProxyObj, vtbl_ks_obj);
    if this <= off {
        ptr::null_mut()
    } else {
        (this - off) as *mut KsProxyObj
    }
}

#[inline]
unsafe fn obj_from_ksp(this: usize) -> *mut KsProxyObj {
    let off = std::mem::offset_of!(KsProxyObj, vtbl_ks_prop);
    if this <= off {
        ptr::null_mut()
    } else {
        (this - off) as *mut KsProxyObj
    }
}

unsafe fn proxy_qi_inner(obj: *mut KsProxyObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if obj.is_null() {
        return E_POINTER;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as usize;
    let target = if iid == IID_IUnknown
        || iid == IID_IPersist
        || iid == IID_IMediaFilter
        || iid == IID_IBaseFilter
    {
        base
    } else if iid == IID_IKsObject {
        base + std::mem::offset_of!(KsProxyObj, vtbl_ks_obj)
    } else if iid == IID_IKsPropertySet {
        base + std::mem::offset_of!(KsProxyObj, vtbl_ks_prop)
    } else {
        return E_NOINTERFACE;
    };
    (*obj).refs.fetch_add(1, Ordering::Relaxed);
    ptr::write_unaligned(ppv, target as *mut c_void);
    S_OK
}

unsafe fn proxy_add_ref(obj: *mut KsProxyObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    (*obj).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe fn proxy_release(obj: *mut KsProxyObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    let prev = (*obj).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let sync = (*obj)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sync_source
            .take();
        drop(sync);
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(obj));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn flt_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    proxy_qi_inner(obj_from_filter(this), riid, ppv)
}
unsafe extern "win64" fn flt_add_ref(this: usize) -> u32 {
    proxy_add_ref(obj_from_filter(this))
}
unsafe extern "win64" fn flt_release(this: usize) -> u32 {
    proxy_release(obj_from_filter(this))
}

unsafe extern "win64" fn kso_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    proxy_qi_inner(obj_from_kso(this), riid, ppv)
}
unsafe extern "win64" fn kso_add_ref(this: usize) -> u32 {
    proxy_add_ref(obj_from_kso(this))
}
unsafe extern "win64" fn kso_release(this: usize) -> u32 {
    proxy_release(obj_from_kso(this))
}
unsafe extern "win64" fn kso_get_object_handle(this: usize) -> HANDLE {
    if obj_from_kso(this).is_null() {
        return INVALID_HANDLE_VALUE;
    }
    INVALID_HANDLE_VALUE
}

unsafe extern "win64" fn ksp_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    proxy_qi_inner(obj_from_ksp(this), riid, ppv)
}
unsafe extern "win64" fn ksp_add_ref(this: usize) -> u32 {
    proxy_add_ref(obj_from_ksp(this))
}
unsafe extern "win64" fn ksp_release(this: usize) -> u32 {
    proxy_release(obj_from_ksp(this))
}
unsafe extern "win64" fn ksp_set(
    this: usize,
    _guid_prop_set: *const Guid,
    _dw_prop_id: DWORD,
    _p_instance_data: *mut c_void,
    _cb_instance_data: DWORD,
    _p_prop_data: *mut c_void,
    _cb_prop_data: DWORD,
) -> HRESULT {
    if obj_from_ksp(this).is_null() {
        return E_POINTER;
    }
    E_NOTIMPL
}
unsafe extern "win64" fn ksp_get(
    this: usize,
    _guid_prop_set: *const Guid,
    _dw_prop_id: DWORD,
    _p_instance_data: *mut c_void,
    _cb_instance_data: DWORD,
    _p_prop_data: *mut c_void,
    _cb_prop_data: DWORD,
    pcb_returned: *mut DWORD,
) -> HRESULT {
    if !pcb_returned.is_null() {
        ptr::write_unaligned(pcb_returned, 0);
    }
    if obj_from_ksp(this).is_null() {
        return E_POINTER;
    }
    E_NOTIMPL
}
unsafe extern "win64" fn ksp_query_supported(
    this: usize,
    _guid_prop_set: *const Guid,
    _dw_prop_id: DWORD,
    p_type_support: *mut DWORD,
) -> HRESULT {
    if p_type_support.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(p_type_support, 0);
    if obj_from_ksp(this).is_null() {
        return E_POINTER;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn flt_get_class_id(this: usize, pclsid: *mut Guid) -> HRESULT {
    let obj = obj_from_filter(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if pclsid.is_null() {
        return E_POINTER;
    }
    let clsid = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).clsid;
    write_guid(pclsid, clsid);
    S_OK
}

unsafe extern "win64" fn flt_stop(this: usize) -> HRESULT {
    let obj = obj_from_filter(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    (*obj)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .filter_state = STATE_STOPPED;
    S_OK
}

unsafe extern "win64" fn flt_pause(this: usize) -> HRESULT {
    let obj = obj_from_filter(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    (*obj)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .filter_state = STATE_PAUSED;
    S_OK
}

unsafe extern "win64" fn flt_run(this: usize, _t_start: i64) -> HRESULT {
    let obj = obj_from_filter(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    (*obj)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .filter_state = STATE_RUNNING;
    S_OK
}

unsafe extern "win64" fn flt_get_state(this: usize, _ms: DWORD, p_state: *mut u32) -> HRESULT {
    let obj = obj_from_filter(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    if p_state.is_null() {
        return E_POINTER;
    }
    let s = (*obj)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .filter_state;
    ptr::write_unaligned(p_state, s);
    S_OK
}

unsafe extern "win64" fn flt_set_sync_source(this: usize, p_clock: *mut c_void) -> HRESULT {
    let obj = obj_from_filter(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    let next = OwnedCom::retain(p_clock);
    let prev = {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.sync_source, next)
    };
    drop(prev);
    S_OK
}

unsafe extern "win64" fn flt_get_sync_source(this: usize, pp_clock: *mut *mut c_void) -> HRESULT {
    if pp_clock.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_clock);
    let obj = obj_from_filter(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    let held = (*obj)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .sync_source
        .clone();
    if let Some(clk) = held {
        let p = clk.as_ptr();
        com_call_add_ref(p);
        ptr::write_unaligned(pp_clock, p);
    }
    S_OK
}

unsafe extern "win64" fn flt_enum_pins(this: usize, pp_enum: *mut *mut c_void) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    if obj_from_filter(this).is_null() {
        return E_INVALIDARG;
    }
    ptr::write_unaligned(pp_enum, create_enum_pins(Vec::new()));
    S_OK
}

unsafe extern "win64" fn flt_find_pin(
    this: usize,
    id: LPCWSTR,
    pp_pin: *mut *mut c_void,
) -> HRESULT {
    if pp_pin.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_pin);
    if obj_from_filter(this).is_null() || id.is_null() {
        return E_INVALIDARG;
    }
    VFW_E_NOT_FOUND
}

unsafe extern "win64" fn flt_query_filter_info(this: usize, p_info: *mut FilterInfo) -> HRESULT {
    if p_info.is_null() {
        return E_POINTER;
    }
    let obj = obj_from_filter(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    let (name, graph) = {
        let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.name.clone(), st.graph)
    };
    if graph != 0 {
        com_call_add_ref(graph as *mut c_void);
    }
    ptr::write_unaligned(
        p_info,
        FilterInfo {
            ach_name: encode_fixed_wide::<MAX_FILTER_NAME>(&name),
            p_graph: graph as *mut c_void,
        },
    );
    S_OK
}

unsafe extern "win64" fn flt_join_filter_graph(
    this: usize,
    p_graph: *mut c_void,
    p_name: LPCWSTR,
) -> HRESULT {
    let obj = obj_from_filter(this);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    let new_name = if p_name.is_null() {
        None
    } else {
        Some(from_wide(p_name))
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.graph = p_graph as usize;
    if let Some(n) = new_name {
        st.name = n;
    }
    S_OK
}

unsafe extern "win64" fn flt_query_vendor_info(this: usize, p_vendor: *mut LPWSTR) -> HRESULT {
    if p_vendor.is_null() {
        return E_POINTER;
    }
    write_null_out(p_vendor as *mut *mut c_void);
    if obj_from_filter(this).is_null() {
        return E_INVALIDARG;
    }
    let s = alloc_cotask_wide("Microsoft Corporation");
    if s.is_null() {
        return E_OUTOFMEMORY;
    }
    ptr::write_unaligned(p_vendor, s);
    S_OK
}

// ============================================================================
// IClassFactory
// ============================================================================

struct KsClassFactory {
    clsid: Guid,
}
type PKsCF = *mut ComObj<KsClassFactory>;

fn cf_vtable() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<KsClassFactory> as *const () as usize,
            cf_release as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn cf_qi(this: PKsCF, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    crate::com::qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_release(this: PKsCF) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn cf_create_instance(
    this: PKsCF,
    outer: *mut c_void,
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
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let clsid = ComObj::inner(this).clsid;
    let name = if clsid == CLSID_KsClockForwarder {
        "KS Clock Forwarder"
    } else if clsid == CLSID_KsQualityForwarder {
        "KS Quality Forwarder"
    } else {
        "WDM Streaming Proxy"
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(KsProxyObj {
        vtbl_filter: filter_vtbl(),
        vtbl_ks_obj: ks_obj_vtbl(),
        vtbl_ks_prop: ks_prop_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(KsProxyState {
            clsid,
            filter_state: STATE_STOPPED,
            name: name.to_string(),
            graph: 0,
            sync_source: None,
        }),
    }));
    let hr = com_call_qi(obj as *mut c_void, &iid, ppv);
    proxy_release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(this: PKsCF, lock: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| {
            Some(c.saturating_sub(1))
        });
    }
    S_OK
}

// ============================================================================
// Public Win64 DLL Exports (ksproxy.ax.spec)
// ============================================================================

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_POINTER;
    };
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if clsid != CLSID_Proxy
        && clsid != CLSID_KsClockForwarder
        && clsid != CLSID_KsQualityForwarder
    {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    if iid != IID_IUnknown && iid != IID_IClassFactory {
        return E_NOINTERFACE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(cf_vtable(), KsClassFactory { clsid });
    ptr::write_unaligned(ppv, cf as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn KsOpenDefaultDevice(
    category: *const Guid,
    _access: DWORD,
    device_handle: *mut HANDLE,
) -> HRESULT {
    if device_handle.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(device_handle, INVALID_HANDLE_VALUE);
    if category.is_null() {
        return E_POINTER;
    }
    // No WDM kernel-mode KS device exists on macOS / iOS.
    HRESULT_ERROR_FILE_NOT_FOUND
}

pub unsafe extern "win64" fn KsSynchronousDeviceControl(
    handle: HANDLE,
    _io_control: DWORD,
    in_buffer: *mut c_void,
    in_length: DWORD,
    out_buffer: *mut c_void,
    out_length: DWORD,
    bytes_returned: *mut DWORD,
) -> HRESULT {
    if !bytes_returned.is_null() {
        ptr::write_unaligned(bytes_returned, 0);
    }
    if is_invalid_handle(handle) {
        return E_HANDLE;
    }
    if (in_length > 0 && in_buffer.is_null()) || (out_length > 0 && out_buffer.is_null()) {
        return E_POINTER;
    }
    HRESULT_ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn KsResolveRequiredAttributes(
    data_range: *mut KsDataRange,
    attributes: *const KsMultipleItem,
) -> HRESULT {
    if data_range.is_null() {
        return E_POINTER;
    }
    let range = ptr::read_unaligned(data_range);
    let has_required = (range.flags & KSDATARANGE_REQUIRED_ATTRIBUTES) != 0;

    if attributes.is_null() {
        return if has_required { E_FAIL } else { S_OK };
    }

    let hdr = ptr::read_unaligned(attributes);
    if (hdr.size as usize) < std::mem::size_of::<KsMultipleItem>() {
        return E_INVALIDARG;
    }

    // Walk KSATTRIBUTE entries following KSMULTIPLE_ITEM (8-byte aligned).
    let base = attributes as *const u8;
    let total = hdr.size as usize;
    let mut off = std::mem::size_of::<KsMultipleItem>();
    for _ in 0..hdr.count {
        if off + std::mem::size_of::<KsAttribute>() > total {
            return E_INVALIDARG;
        }
        let attr = ptr::read_unaligned(base.add(off) as *const KsAttribute);
        let step = (attr.size as usize).max(std::mem::size_of::<KsAttribute>());
        let aligned = (step + 7) & !7;
        if (attr.flags & KSATTRIBUTE_REQUIRED) != 0 && !has_required {
            // Unmatched required attribute in list when range has no attribute list attached.
            return E_FAIL;
        }
        off = off.saturating_add(aligned);
        if off > total {
            break;
        }
    }

    S_OK
}

pub unsafe extern "win64" fn KsGetMultiplePinFactoryItems(
    filter_handle: HANDLE,
    _pin_factory_id: DWORD,
    _property_id: DWORD,
    items: *mut *mut c_void,
) -> HRESULT {
    if items.is_null() {
        return E_POINTER;
    }
    write_null_out(items);
    if is_invalid_handle(filter_handle) {
        return E_HANDLE;
    }
    HRESULT_ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn KsGetMediaTypeCount(
    filter_handle: HANDLE,
    _pin_factory_id: DWORD,
    media_type_count: *mut DWORD,
) -> HRESULT {
    if media_type_count.is_null() {
        return E_POINTER;
    }
    ptr::write_unaligned(media_type_count, 0);
    if is_invalid_handle(filter_handle) {
        return E_HANDLE;
    }
    HRESULT_ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn KsGetMediaType(
    position: i32,
    am_media_type: *mut AmMediaType,
    filter_handle: HANDLE,
    _pin_factory_id: DWORD,
) -> HRESULT {
    if am_media_type.is_null() {
        return E_POINTER;
    }
    if position < 0 {
        return E_INVALIDARG;
    }
    if is_invalid_handle(filter_handle) {
        return E_HANDLE;
    }
    HRESULT_ERROR_NOT_SUPPORTED
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;

    #[test]
    fn class_factory_and_ks_proxy_interfaces() {
        unsafe {
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_Proxy, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert!(!cf.is_null());
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            let mut flt: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_IBaseFilter as *const Guid) as u64,
                    (&mut flt as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            assert!(!flt.is_null());

            // QI for IKsObject and IKsPropertySet
            let mut kso: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(flt, &IID_IKsObject, &mut kso), S_OK);
            assert!(!kso.is_null());
            let mut ksp: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(flt, &IID_IKsPropertySet, &mut ksp), S_OK);
            assert!(!ksp.is_null());

            let mut support = 0xDEADu32;
            assert_eq!(
                com_call_slot(
                    ksp,
                    5,
                    (&CLSID_Proxy as *const Guid) as u64,
                    0,
                    (&mut support as *mut u32) as u64,
                ),
                E_NOTIMPL
            );
            assert_eq!(support, 0);

            com_call_release(ksp);
            com_call_release(kso);
            com_call_release(flt);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn ks_helper_functions_validation_and_attributes() {
        unsafe {
            let mut h: HANDLE = ptr::null_mut();
            assert_eq!(KsOpenDefaultDevice(ptr::null(), 0, &mut h), E_POINTER);
            assert_eq!(h, INVALID_HANDLE_VALUE);
            assert_eq!(
                KsOpenDefaultDevice(&CLSID_Proxy, 0, &mut h),
                HRESULT_ERROR_FILE_NOT_FOUND
            );
            assert_eq!(h, INVALID_HANDLE_VALUE);

            let mut returned = 42u32;
            assert_eq!(
                KsSynchronousDeviceControl(
                    INVALID_HANDLE_VALUE,
                    0,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    0,
                    &mut returned,
                ),
                E_HANDLE
            );
            assert_eq!(returned, 0);

            let fake_h = 0x1000usize as HANDLE;
            assert_eq!(
                KsSynchronousDeviceControl(
                    fake_h,
                    0x2F0003,
                    ptr::null_mut(),
                    16,
                    ptr::null_mut(),
                    0,
                    &mut returned,
                ),
                E_POINTER
            );
            assert_eq!(
                KsSynchronousDeviceControl(
                    fake_h,
                    0x2F0003,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    0,
                    &mut returned,
                ),
                HRESULT_ERROR_NOT_SUPPORTED
            );

            // KsResolveRequiredAttributes
            let mut range = KsDataRange {
                format_size: 64,
                flags: 0,
                ..Default::default()
            };
            assert_eq!(KsResolveRequiredAttributes(ptr::null_mut(), ptr::null()), E_POINTER);
            assert_eq!(KsResolveRequiredAttributes(&mut range, ptr::null()), S_OK);

            range.flags = KSDATARANGE_ATTRIBUTES | KSDATARANGE_REQUIRED_ATTRIBUTES;
            assert_eq!(KsResolveRequiredAttributes(&mut range, ptr::null()), E_FAIL);

            let empty_items = KsMultipleItem { size: 8, count: 0 };
            assert_eq!(KsResolveRequiredAttributes(&mut range, &empty_items), S_OK);

            // KsGetMediaTypeCount / KsGetMediaType / KsGetMultiplePinFactoryItems
            let mut cnt = 99u32;
            assert_eq!(KsGetMediaTypeCount(fake_h, 0, &mut cnt), HRESULT_ERROR_NOT_SUPPORTED);
            assert_eq!(cnt, 0);

            let mut mt = AmMediaType::default();
            assert_eq!(KsGetMediaType(-1, &mut mt, fake_h, 0), E_INVALIDARG);
            assert_eq!(KsGetMediaType(0, &mut mt, fake_h, 0), HRESULT_ERROR_NOT_SUPPORTED);

            let mut items: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                KsGetMultiplePinFactoryItems(fake_h, 0, 0, &mut items),
                HRESULT_ERROR_NOT_SUPPORTED
            );
            assert!(items.is_null());
        }
    }
}
