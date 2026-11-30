// Ported from Wine 11.23 dlls/msctfp/ (LGPL-2.1-or-later)
//! `msctfp.dll`: Text Services Framework (TSF) COM Proxy/Stub Factory
//! (`CLSID_PSFactoryBuffer`, `IPSFactoryBuffer`, `GetProxyDllInfo`).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory,
};
use crate::types::{BOOL, E_INVALIDARG, E_NOTIMPL, E_POINTER, HRESULT, S_FALSE, S_OK};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// Wine 11.23 dlls/msctfp/msctfp.idl (ITfMSAAControl / PSFactoryBuffer CLSID)
pub const CLSID_PSFactoryBuffer: Guid = guid("b5f8fb3b-393f-4f7c-84cb-504924c2705a");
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
// IClassFactory (5 slots: IUnknown + CreateInstance + LockServer)
// ---------------------------------------------------------------------------

struct MsctfpClassFactory;

impl Drop for MsctfpClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PClassFac = *mut ComObj<MsctfpClassFactory>;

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
    if riid.is_null() {
        return E_INVALIDARG;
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
            com_add_ref::<MsctfpClassFactory> as *const () as usize,
            com_release::<MsctfpClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports (Wine 11.23 msctfp.spec)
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
    let fac = ComObj::new(class_factory_vtbl(), MsctfpClassFactory);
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

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot_raw};
    use crate::types::E_NOINTERFACE;

    #[test]
    fn exports_present_in_msctfp_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "msctfp.dll")
            .expect("msctfp.dll registered");
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
            "GetProxyDllInfo",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == sym),
                "missing export {sym}"
            );
        }
    }

    #[test]
    fn proxy_dll_info_and_factory_lifecycle() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);

            // Unaligned out pointers for GetProxyDllInfo.
            let mut raw = [0u8; 32];
            let p_list = raw.as_mut_ptr().add(1) as *mut *const *const c_void;
            let p_clsid = raw.as_mut_ptr().add(17) as *mut *const Guid;
            GetProxyDllInfo(p_list, p_clsid);
            let list = std::ptr::read_unaligned(p_list);
            let clsid_ptr = std::ptr::read_unaligned(p_clsid);
            assert!(!list.is_null());
            assert_eq!(*clsid_ptr, CLSID_PSFactoryBuffer);

            // Direct IPSFactoryBuffer request via DllGetClassObject.
            let mut psf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_PSFactoryBuffer, &IID_IPSFactoryBuffer, &mut psf),
                S_OK
            );
            assert!(!psf.is_null());
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            let mut proxy = 0x1usize as *mut c_void;
            let mut pv = 0x1usize as *mut c_void;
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

            let mut stub_out = 0x1usize as *mut c_void;
            assert_eq!(
                com_call_slot_raw(
                    psf,
                    4,
                    &[
                        &IID_IPSFactoryBuffer as *const Guid as u64,
                        0,
                        &mut stub_out as *mut _ as u64,
                    ]
                ),
                Some(E_NOTIMPL as u32 as u64)
            );
            assert!(stub_out.is_null());

            com_call_release(psf);
            assert_eq!(DllCanUnloadNow(), S_OK);

            // IClassFactory -> CreateInstance -> IPSFactoryBuffer + LockServer.
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_PSFactoryBuffer, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert_eq!(com_call_slot_raw(cf, 4, &[1]), Some(S_OK as u32 as u64));

            let mut inst: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    cf,
                    3,
                    &[
                        0,
                        &IID_IPSFactoryBuffer as *const Guid as u64,
                        &mut inst as *mut _ as u64,
                    ]
                ),
                Some(S_OK as u32 as u64)
            );
            assert!(!inst.is_null());

            // Aggregation rejected.
            let mut agg: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                com_call_slot_raw(
                    cf,
                    3,
                    &[
                        0x1000,
                        &IID_IPSFactoryBuffer as *const Guid as u64,
                        &mut agg as *mut _ as u64,
                    ]
                ),
                Some(CLASS_E_NOAGGREGATION as u32 as u64)
            );
            assert!(agg.is_null());

            // Unsupported IID on IClassFactory returns E_NOINTERFACE.
            let mut bad: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                com_call_slot_raw(
                    cf,
                    0,
                    &[
                        &IID_IPSFactoryBuffer as *const Guid as u64,
                        &mut bad as *mut _ as u64,
                    ]
                ),
                Some(E_NOINTERFACE as u32 as u64)
            );
            assert!(bad.is_null());

            com_call_release(inst);
            assert_eq!(DllCanUnloadNow(), S_FALSE);
            assert_eq!(com_call_slot_raw(cf, 4, &[0]), Some(S_OK as u32 as u64));
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);

            // Unknown CLSID.
            let mut unk: *mut c_void = 0x1usize as *mut c_void;
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, &mut unk),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(unk.is_null());

            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);
        }
    }
}
