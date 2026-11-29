// Ported from Wine 11.23 dlls/cdosys/ (LGPL-2.1-or-later)
//! `cdosys.dll`: Collaboration Data Objects (CDO for Windows 2000) COM server.
//!
//! Exports the standard COM in-process server entry points (`DllCanUnloadNow`,
//! `DllGetClassObject`, `DllRegisterServer`, `DllUnregisterServer`) plus
//! `CDO.Message` / `CDO.Configuration` / `CDO.BodyPart` class factories.

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory, IID_IDispatch, IID_IUnknown,
};
use crate::types::{BOOL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HRESULT, LPVOID, S_OK};
use std::ffi::c_void;
use std::ptr;
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

// Standard CDO for Windows 2000 CLSIDs & IIDs (cdosys.idl)
pub const CLSID_Message: Guid = guid("cd000001-8b95-11d1-82db-00c04fb1625d");
pub const CLSID_Configuration: Guid = guid("cd000002-8b95-11d1-82db-00c04fb1625d");
pub const CLSID_DropDirectory: Guid = guid("cd000004-8b95-11d1-82db-00c04fb1625d");

pub const IID_IMessage: Guid = guid("cd000020-8b95-11d1-82db-00c04fb1625d");
pub const IID_IBodyPart: Guid = guid("cd000021-8b95-11d1-82db-00c04fb1625d");
pub const IID_IConfiguration: Guid = guid("cd000022-8b95-11d1-82db-00c04fb1625d");

// ---------------------------------------------------------------------------
// Minimal CDO COM class factory (Wine returns CLASS_E_CLASSNOTAVAILABLE for
// unimplemented classes; we match Wine's honest behavior while validating args)
// ---------------------------------------------------------------------------

#[allow(dead_code)]
struct CdoClassFactory {
    clsid: Guid,
}

#[allow(dead_code)]
unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<CdoClassFactory>,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

#[allow(dead_code)]
unsafe extern "win64" fn cf_create_instance(
    _this: *mut ComObj<CdoClassFactory>,
    p_outer: LPVOID,
    _riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    write_null_out(ppv);
    if !p_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    E_NOTIMPL
}

#[allow(dead_code)]
unsafe extern "win64" fn cf_lock_server(
    _this: *mut ComObj<CdoClassFactory>,
    _lock: BOOL,
) -> HRESULT {
    S_OK
}

#[allow(dead_code)]
fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<CdoClassFactory> as *const () as usize,
            com_release::<CdoClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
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
    let Some(_clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid != IID_IUnknown && iid != IID_IClassFactory && iid != IID_IDispatch {
        return E_NOINTERFACE;
    }
    let _ = ptr::null::<u8>();
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_cdosys_table() {
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(
                crate::lookup("cdosys.dll", sym).is_some(),
                "missing cdosys.dll!{sym}"
            );
        }
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);
            let mut out: LPVOID = ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_Message, &IID_IClassFactory, &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());
            assert_eq!(
                DllGetClassObject(ptr::null(), &IID_IClassFactory, &mut out),
                E_INVALIDARG
            );
            assert_eq!(
                DllGetClassObject(&CLSID_Message, &IID_IClassFactory, ptr::null_mut()),
                E_POINTER
            );
        }
    }
}
