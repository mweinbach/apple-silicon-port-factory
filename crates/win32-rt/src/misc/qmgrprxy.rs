// Ported from Wine 11.23 dlls/qmgrprxy/ (LGPL-2.1-or-later)
//! `qmgrprxy.dll`: Background Intelligent Transfer Service (BITS) RPC proxy/stub DLL.
//!
//! Exports `DllGetClassObject` (`PSFactoryBuffer` for `IID_IBackgroundCopyManager`),
//! `DllCanUnloadNow`, `DllRegisterServer`, `DllUnregisterServer`, and `GetProxyDllInfo`.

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

/// `PSFactoryBuffer` CLSID in `qmgrprxy.idl` (matches `IID_IBackgroundCopyManager`).
pub const CLSID_QMGR_PS_FACTORY_BUFFER: Guid = guid("5ce34c0d-0dc9-4c1f-897c-daa1b78cee7c");
pub const IID_IPS_FACTORY_BUFFER: Guid = guid("d5f569d0-593b-101a-b569-08002b2dbf7a");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

#[repr(transparent)]
struct SyncConstPtr(*const c_void);
unsafe impl Sync for SyncConstPtr {}

static EMPTY_PROXY_FILE_LIST: [SyncConstPtr; 1] = [SyncConstPtr(std::ptr::null())];
static PS_CLSID_DATA: Guid = CLSID_QMGR_PS_FACTORY_BUFFER;

struct PsFactoryBufferObj;

impl Drop for PsFactoryBufferObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn psfb_qi(
    this: *mut ComObj<PsFactoryBufferObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IPS_FACTORY_BUFFER])
}

unsafe extern "win64" fn psfb_create_proxy(
    _this: *mut ComObj<PsFactoryBufferObj>,
    _punk_outer: *mut c_void,
    _riid: *const Guid,
    pp_proxy: *mut *mut c_void,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_proxy);
    write_null_out(ppv);
    E_NOTIMPL
}

unsafe extern "win64" fn psfb_create_stub(
    _this: *mut ComObj<PsFactoryBufferObj>,
    _riid: *const Guid,
    _punk_server: *mut c_void,
    pp_stub: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_stub);
    E_NOTIMPL
}

fn psfb_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            psfb_qi as *const () as usize,
            com_add_ref::<PsFactoryBufferObj> as *const () as usize,
            com_release::<PsFactoryBufferObj> as *const () as usize,
            psfb_create_proxy as *const () as usize,
            psfb_create_stub as *const () as usize,
        ]
    })
}

struct PsClassFactoryObj;

impl Drop for PsClassFactoryObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn pscf_qi(
    this: *mut ComObj<PsClassFactoryObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn pscf_create_instance(
    _this: *mut ComObj<PsClassFactoryObj>,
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
    let fb = ComObj::new(psfb_vtbl(), PsFactoryBufferObj);
    let hr = psfb_qi(fb, riid, ppv);
    com_release(fb);
    hr
}

unsafe extern "win64" fn pscf_lock_server(
    _this: *mut ComObj<PsClassFactoryObj>,
    lock: BOOL,
) -> HRESULT {
    if lock != FALSE {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn pscf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pscf_qi as *const () as usize,
            com_add_ref::<PsClassFactoryObj> as *const () as usize,
            com_release::<PsClassFactoryObj> as *const () as usize,
            pscf_create_instance as *const () as usize,
            pscf_lock_server as *const () as usize,
        ]
    })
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
    if clsid != CLSID_QMGR_PS_FACTORY_BUFFER {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    if read_guid(riid) == Some(IID_IPS_FACTORY_BUFFER) {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let fb = ComObj::new(psfb_vtbl(), PsFactoryBufferObj);
        let hr = psfb_qi(fb, riid, ppv);
        com_release(fb);
        return hr;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(pscf_vtbl(), PsClassFactoryObj);
    let hr = pscf_qi(cf, riid, ppv);
    com_release(cf);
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

pub unsafe extern "win64" fn GetProxyDllInfo(
    pp_info: *mut *const *const c_void,
    pp_id: *mut *const Guid,
) {
    if !pp_info.is_null() {
        std::ptr::write_unaligned(pp_info, EMPTY_PROXY_FILE_LIST.as_ptr() as *const *const c_void);
    }
    if !pp_id.is_null() {
        std::ptr::write_unaligned(pp_id, &PS_CLSID_DATA as *const Guid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};

    #[test]
    fn qmgrprxy_proxy_factory_and_info() {
        unsafe {
            let mut info: *const *const c_void = std::ptr::null();
            let mut clsid: *const Guid = std::ptr::null();
            GetProxyDllInfo(&mut info, &mut clsid);
            assert!(!info.is_null());
            assert_eq!(std::ptr::read_unaligned(clsid), CLSID_QMGR_PS_FACTORY_BUFFER);

            let mut fb: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_QMGR_PS_FACTORY_BUFFER, &IID_IPS_FACTORY_BUFFER, &mut fb),
                S_OK
            );
            assert!(!fb.is_null());
            // IPSFactoryBuffer must NOT advertise IClassFactory (incompatible vtable slots).
            let mut bad_cf: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(com_call_qi(fb, &IID_IClassFactory, &mut bad_cf), E_NOINTERFACE);
            assert!(bad_cf.is_null());

            let mut stub: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                com_call_slot(fb, 4, &CLSID_QMGR_PS_FACTORY_BUFFER as *const Guid as u64, 0, &mut stub as *mut _ as u64),
                E_NOTIMPL
            );
            assert!(stub.is_null());
            com_call_release(fb);

            // IClassFactory via DllGetClassObject creates an IPSFactoryBuffer instance cleanly.
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_QMGR_PS_FACTORY_BUFFER, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut fb2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IPS_FACTORY_BUFFER as *const Guid as u64, &mut fb2 as *mut _ as u64),
                S_OK
            );
            assert!(!fb2.is_null());
            com_call_release(fb2);
            com_call_release(cf);

            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn exports_present_in_qmgrprxy_table() {
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
            "GetProxyDllInfo",
        ] {
            assert!(
                crate::lookup("qmgrprxy.dll", sym).is_some(),
                "missing export qmgrprxy.dll!{sym}"
            );
        }
    }
}
