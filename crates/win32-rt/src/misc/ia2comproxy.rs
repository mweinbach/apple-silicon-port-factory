// Ported from Wine 11.23 dlls/ia2comproxy/ (LGPL-2.1-or-later)
//! `ia2comproxy.dll`: IAccessible2 COM Proxy/Stub Factory (`CLSID_PSFactoryBuffer`,
//! `IPSFactoryBuffer`).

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
pub static ORDINALS: &[(u16, &str)] = &[];

// Wine 11.23 dlls/ia2comproxy/ia2_classes.idl (IAccessibleHyperLink PSFactoryBuffer)
pub const CLSID_PSFactoryBuffer: Guid = guid("01c20f2b-3dd2-400f-949f-ad00bdab1d41");
pub const IID_IPSFactoryBuffer: Guid = guid("d5f569d0-593b-101a-b569-08002b2dbf7a");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ---------------------------------------------------------------------------
// IPSFactoryBuffer (5 slots)
// ---------------------------------------------------------------------------

struct Ia2PsFactoryInner;

impl Drop for Ia2PsFactoryInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PPsFac = *mut ComObj<Ia2PsFactoryInner>;

unsafe extern "win64" fn ps_qi(
    this: PPsFac,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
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
            com_add_ref::<Ia2PsFactoryInner> as *const () as usize,
            com_release::<Ia2PsFactoryInner> as *const () as usize,
            ps_create_proxy as *const () as usize,
            ps_create_stub as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory
// ---------------------------------------------------------------------------

struct Ia2ClassFactory;

impl Drop for Ia2ClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PClassFac = *mut ComObj<Ia2ClassFactory>;

unsafe extern "win64" fn cf_qi(
    this: PClassFac,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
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
    let obj = ComObj::new(ps_factory_vtbl(), Ia2PsFactoryInner);
    let hr = ps_qi(obj, riid, ppv);
    ComObj::release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(_this: PClassFac, flock: BOOL) -> HRESULT {
    if flock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

fn class_factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<Ia2ClassFactory> as *const () as usize,
            com_release::<Ia2ClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported DLL Entry Points
// ---------------------------------------------------------------------------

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
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(class_factory_vtbl(), Ia2ClassFactory);
    let hr = cf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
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
    use crate::com::{com_call_release, com_call_slot};

    #[test]
    fn ia2comproxy_factory_and_lifecycle() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_PSFactoryBuffer, &IID_IClassFactory, &mut cf), S_OK);
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            let mut ps: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IPSFactoryBuffer as *const Guid as u64, &mut ps as *mut _ as u64),
                S_OK
            );
            assert!(!ps.is_null());

            com_call_release(ps);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            let bogus = guid("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee");
            assert_eq!(
                DllGetClassObject(&bogus, &IID_IClassFactory, &mut cf),
                CLASS_E_CLASSNOTAVAILABLE
            );
        }
    }
}
