// Ported from Wine 11.23 dlls/ieproxy/ (LGPL-2.1-or-later)
//! `ieproxy.dll`: Internet Explorer COM Proxy/Stub Factory (`CLSID_PSFactoryBuffer`,
//! `IPSFactoryBuffer`, `GetProxyDllInfo`).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory,
};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[(3, "GetProxyDllInfo")];

// Wine 11.23 dlls/ieproxy/ieproxy_ieautomation.idl & ieproxy_perhist.idl
pub const CLSID_PSFactoryBuffer: Guid = guid("a4a1a128-768f-41e0-bf75-e4fddd701cba");
pub const IID_IPSFactoryBuffer: Guid = guid("d5f569d0-593b-101a-b569-08002b2dbf7a");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// Empty NULL-terminated ProxyFileInfo* list for GetProxyDllInfo.
static PROXY_FILE_LIST: [usize; 1] = [0];

// ---------------------------------------------------------------------------
// IPSFactoryBuffer (5 slots: IUnknown + CreateProxy + CreateStub)
// ---------------------------------------------------------------------------

struct PsFactoryInner;

impl Drop for PsFactoryInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PPsFac = *mut ComObj<PsFactoryInner>;

unsafe extern "win64" fn ps_qi(this: PPsFac, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IPSFactoryBuffer])
}

unsafe extern "win64" fn ps_create_proxy(
    _this: PPsFac,
    _outer: *mut c_void,
    _riid: *const Guid,
    pp_proxy: *mut *mut c_void,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_proxy);
    write_null_out(ppv);
    E_NOTIMPL
}

unsafe extern "win64" fn ps_create_stub(
    _this: PPsFac,
    _riid: *const Guid,
    _server: *mut c_void,
    pp_stub: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_stub);
    E_NOTIMPL
}

fn ps_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ps_qi as *const () as usize,
            com_add_ref::<PsFactoryInner> as *const () as usize,
            com_release::<PsFactoryInner> as *const () as usize,
            ps_create_proxy as *const () as usize,
            ps_create_stub as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory
// ---------------------------------------------------------------------------

struct IeProxyClassFactory;

impl Drop for IeProxyClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PClassFac = *mut ComObj<IeProxyClassFactory>;

unsafe extern "win64" fn cf_qi(this: PClassFac, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: PClassFac,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(ps_factory_vtbl(), PsFactoryInner);
    let hr = ps_qi(obj, riid, ppv);
    ComObj::release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(_this: PClassFac, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn class_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<IeProxyClassFactory> as *const () as usize,
            com_release::<IeProxyClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// DLL Exports (Wine 11.23 ieproxy.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetProxyDllInfo(
    pp_proxy_file_list: *mut *const *const c_void,
    p_clsid: *mut *const Guid,
) {
    if !pp_proxy_file_list.is_null() {
        std::ptr::write_unaligned(
            pp_proxy_file_list,
            PROXY_FILE_LIST.as_ptr() as *const *const c_void,
        );
    }
    if !p_clsid.is_null() {
        std::ptr::write_unaligned(p_clsid, &CLSID_PSFactoryBuffer as *const Guid);
    }
}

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
        return E_INVALIDARG;
    };
    if clsid != CLSID_PSFactoryBuffer {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IPSFactoryBuffer {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = ComObj::new(ps_factory_vtbl(), PsFactoryInner);
        std::ptr::write_unaligned(ppv, obj as *mut c_void);
        return S_OK;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let fac = ComObj::new(class_factory_vtbl(), IeProxyClassFactory);
    let hr = cf_qi(fac, riid, ppv);
    ComObj::release(fac);
    hr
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
    use crate::com::{com_call_release, com_call_slot_raw};

    #[test]
    fn exports_and_ordinals_present_in_ieproxy_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "ieproxy.dll").expect("ieproxy.dll registered");
        for sym in [
            "GetProxyDllInfo",
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
        assert!(dll.ordinals.contains(&(3, "GetProxyDllInfo")));
    }

    #[test]
    fn proxy_dll_info_and_psfactory_buffer() {
        unsafe {
            let mut list: *const *const c_void = std::ptr::null();
            let mut clsid: *const Guid = std::ptr::null();
            GetProxyDllInfo(&mut list, &mut clsid);
            assert!(!list.is_null());
            assert_eq!(*clsid, CLSID_PSFactoryBuffer);

            let mut psf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_PSFactoryBuffer, &IID_IPSFactoryBuffer, &mut psf),
                S_OK
            );
            assert!(!psf.is_null());
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            let mut proxy: *mut c_void = std::ptr::null_mut();
            let mut pv: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    psf,
                    3,
                    &[
                        0,
                        &IID_IPSFactoryBuffer as *const Guid as u64,
                        &mut proxy as *mut _ as u64,
                        &mut pv as *mut _ as u64,
                    ]
                ),
                Some(E_NOTIMPL as u32 as u64)
            );
            assert!(proxy.is_null() && pv.is_null());

            com_call_release(psf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn class_factory_does_not_advertise_psfactory_buffer() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_PSFactoryBuffer, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut bad: *mut c_void = 0x1 as *mut c_void;
            assert_eq!(
                com_call_slot_raw(
                    cf,
                    0,
                    &[&IID_IPSFactoryBuffer as *const Guid as u64, &mut bad as *mut _ as u64]
                ),
                Some(E_NOINTERFACE as u32 as u64)
            );
            assert!(bad.is_null());
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
