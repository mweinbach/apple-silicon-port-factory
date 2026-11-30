// Ported from Wine 11.23 dlls/dsquery/ (LGPL-2.1-or-later)
//! `dsquery.dll`: Active Directory Find / Common Query COM server exposing
//! `CLSID_CommonQuery` (`ICommonQuery`) and `dsquery.spec` ordinal exports.

use std::ffi::c_void;
use std::sync::OnceLock;

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory,
};
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOTIMPL, E_POINTER, HRESULT, HWND, LPCSTR, LPCWSTR, LPVOID,
    S_FALSE, S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[
    (256, "OpenSavedDsQuery"),
    (257, "OpenSavedDsQueryW"),
    (258, "OpenQueryWindow"),
    (512, "DsQueryOrd512"),
    (513, "DsQueryOrd513"),
    (514, "DsQueryOrd514"),
    (515, "DsQueryOrd515"),
    (516, "DsQueryOrd516"),
    (517, "DsQueryOrd517"),
    (518, "DsQueryOrd518"),
    (519, "DsQueryOrd519"),
    (520, "DsQueryOrd520"),
    (521, "DsQueryOrd521"),
];

// ---------------------------------------------------------------------------
// GUIDs & exact Windows x64 structures (cmnquery.idl)
// ---------------------------------------------------------------------------

pub const CLSID_COMMON_QUERY: Guid = guid("83bc5ec0-6f2a-11d0-a1c4-00aa00c16e65");
pub const IID_ICOMMON_QUERY: Guid = guid("ab50dec0-6f1d-11d0-a1c4-00aa00c16e65");
pub const IID_IPERSIST_QUERY: Guid = guid("1a3114b8-a62e-11d0-a6c5-00a0c906af45");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct OpenQueryWindowParams {
    pub cb_struct: DWORD,
    pub dw_flags: DWORD,
    pub clsid_handler: Guid,
    pub p_handler_parameters: LPVOID,
    pub clsid_default_form: Guid,
    pub p_persist_query: LPVOID,
    pub p_form_parameters: LPVOID,
}
const _: () = assert!(std::mem::size_of::<OpenQueryWindowParams>() == 64);

// ---------------------------------------------------------------------------
// ICommonQuery COM implementation
// ---------------------------------------------------------------------------

struct CommonQueryInner;

unsafe extern "win64" fn cq_qi(
    this: *mut ComObj<CommonQueryInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if riid.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    qi_helper(this, riid, ppv, &[IID_ICOMMON_QUERY])
}

unsafe extern "win64" fn cq_open_query_window(
    _this: *mut ComObj<CommonQueryInner>,
    _parent: HWND,
    query_window: *const OpenQueryWindowParams,
    data_object: *mut *mut c_void,
) -> HRESULT {
    if !data_object.is_null() {
        write_null_out(data_object);
    }
    if query_window.is_null() {
        return E_INVALIDARG;
    }
    let params = std::ptr::read_unaligned(query_window);
    if params.cb_struct < std::mem::size_of::<OpenQueryWindowParams>() as DWORD {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

fn cq_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cq_qi as *const () as usize,
            com_add_ref::<CommonQueryInner> as *const () as usize,
            com_release::<CommonQueryInner> as *const () as usize,
            cq_open_query_window as *const () as usize,
        ]
    })
}

unsafe fn create_common_query(riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = ComObj::new(cq_vtbl(), CommonQueryInner);
    let hr = cq_qi(obj, riid, out);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// IClassFactory + standard COM DLL exports
// ---------------------------------------------------------------------------

struct DsQueryFactory;

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<DsQueryFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if riid.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: *mut ComObj<DsQueryFactory>,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if riid.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    create_common_query(riid, ppv)
}

unsafe extern "win64" fn cf_lock_server(_this: *mut ComObj<DsQueryFactory>, _lock: BOOL) -> HRESULT {
    S_OK
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<DsQueryFactory> as *const () as usize,
            com_release::<DsQueryFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if rclsid.is_null() || riid.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_COMMON_QUERY {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let factory = ComObj::new(cf_vtbl(), DsQueryFactory);
    let hr = cf_qi(factory, riid, out);
    ComObj::release(factory);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllInstall(_install: BOOL, _cmdline: LPCWSTR) -> HRESULT {
    S_OK
}

// ---------------------------------------------------------------------------
// Ordinal exports from dsquery.spec (256-258, 512-521)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn OpenSavedDsQuery(_hwnd: HWND, _hinst: LPVOID, _cmd: LPCSTR, _show: i32) {}
pub unsafe extern "win64" fn OpenSavedDsQueryW(_hwnd: HWND, _hinst: LPVOID, _cmd: LPCWSTR, _show: i32) {}

pub unsafe extern "win64" fn OpenQueryWindow(
    hwnd: HWND,
    query_window: *const OpenQueryWindowParams,
    data_object: *mut *mut c_void,
) -> HRESULT {
    let mut cq_raw: *mut c_void = std::ptr::null_mut();
    let hr = create_common_query(&IID_ICOMMON_QUERY, &mut cq_raw);
    if hr != S_OK {
        return hr;
    }
    let cq = cq_raw as *mut ComObj<CommonQueryInner>;
    let res = cq_open_query_window(cq, hwnd, query_window, data_object);
    ComObj::release(cq);
    res
}

pub unsafe extern "win64" fn DsQueryOrd512() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn DsQueryOrd513() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn DsQueryOrd514() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn DsQueryOrd515() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn DsQueryOrd516() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn DsQueryOrd517() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn DsQueryOrd518() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn DsQueryOrd519() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn DsQueryOrd520() -> HRESULT { E_NOTIMPL }
pub unsafe extern "win64" fn DsQueryOrd521() -> HRESULT { E_NOTIMPL }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::E_NOINTERFACE;

    #[test]
    fn common_query_factory_and_open_window() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_COMMON_QUERY, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert!(!cf.is_null());

            let cf_obj = cf as *mut ComObj<DsQueryFactory>;
            // Reject aggregation.
            let mut cq_raw: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    cf_obj,
                    0x1000usize as *mut c_void,
                    &IID_ICOMMON_QUERY,
                    &mut cq_raw,
                ),
                CLASS_E_NOAGGREGATION
            );

            assert_eq!(
                cf_create_instance(cf_obj, std::ptr::null_mut(), &IID_ICOMMON_QUERY, &mut cq_raw),
                S_OK
            );
            ComObj::release(cf_obj);

            let cq = cq_raw as *mut ComObj<CommonQueryInner>;
            // Unknown IID -> E_NOINTERFACE.
            let mut bad: *mut c_void = std::ptr::null_mut();
            let bogus = guid("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee");
            assert_eq!(cq_qi(cq, &bogus, &mut bad), E_NOINTERFACE);
            assert!(bad.is_null());

            // OpenQueryWindow validates struct size and returns E_NOTIMPL honestly.
            let mut dobj: *mut c_void = 0xDEADusize as *mut c_void;
            assert_eq!(
                cq_open_query_window(cq, std::ptr::null_mut(), std::ptr::null(), &mut dobj),
                E_INVALIDARG
            );
            assert!(dobj.is_null());

            let params = OpenQueryWindowParams {
                cb_struct: std::mem::size_of::<OpenQueryWindowParams>() as DWORD,
                dw_flags: 0,
                clsid_handler: Guid::ZERO,
                p_handler_parameters: std::ptr::null_mut(),
                clsid_default_form: Guid::ZERO,
                p_persist_query: std::ptr::null_mut(),
                p_form_parameters: std::ptr::null_mut(),
            };
            assert_eq!(
                cq_open_query_window(cq, std::ptr::null_mut(), &params, &mut dobj),
                E_NOTIMPL
            );
            ComObj::release(cq);

            // Unknown CLSID -> CLASS_E_CLASSNOTAVAILABLE.
            assert_eq!(
                DllGetClassObject(&bogus, &IID_IClassFactory, &mut cf),
                CLASS_E_CLASSNOTAVAILABLE
            );
        }
    }
}
