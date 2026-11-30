// Ported from Wine 11.23 dlls/dpnhupnp/ and include/dpnathlp.h (LGPL-2.1-or-later)

//! `dpnhupnp.dll`: DirectPlay NAT Helper (UPnP) runtime.
//!
//! Exports `DirectPlayNATHelpCreate`, `DllGetClassObject`, `DllCanUnloadNow`,
//! `DllRegisterServer`, and `DllUnregisterServer`, backed by the shared
//! `IDirectPlayNATHelp` COM object and `IClassFactory` for
//! `CLSID_DirectPlayNATHelpUPnP`.

use std::ffi::c_void;

use crate::com::Guid;
use crate::misc::dpnhpast::{
    create_nathelp_instance, nathelp_can_unload, nathelp_get_class_object,
    CLSID_DIRECTPLAY_NATHELP_UPNP,
};
use crate::types::{HRESULT, S_OK};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub unsafe extern "win64" fn DirectPlayNATHelpCreate(
    p_iid: *const Guid,
    ppv_interface: *mut *mut c_void,
) -> HRESULT {
    create_nathelp_instance(p_iid, ppv_interface)
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    nathelp_get_class_object(CLSID_DIRECTPLAY_NATHELP_UPNP, rclsid, riid, ppv)
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    nathelp_can_unload()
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
    use crate::com::{com_call_release, com_call_slot, IID_IClassFactory};
    use crate::misc::dpnhpast::{
        DpnhCaps, CLSID_DIRECTPLAY_NATHELP_PAST, DPNH_OK, IID_IDIRECTPLAY_NATHELP,
    };

    #[test]
    fn nathelp_upnp_create_and_factory() {
        unsafe {
            let mut obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(DirectPlayNATHelpCreate(&IID_IDIRECTPLAY_NATHELP, &mut obj), DPNH_OK);
            assert!(!obj.is_null());
            assert_eq!(com_call_slot(obj, 3, 0, 0, 0), DPNH_OK); // Initialize
            let mut caps = DpnhCaps { dw_size: 20, ..Default::default() };
            assert_eq!(
                com_call_slot(obj, 5, (&mut caps as *mut DpnhCaps) as u64, 0, 0),
                DPNH_OK
            );
            assert_eq!(caps.dw_num_registered_ports, 0);
            assert_eq!(com_call_slot(obj, 4, 0, 0, 0), DPNH_OK); // Close
            com_call_release(obj);

            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_DIRECTPLAY_NATHELP_UPNP, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut inst: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_IDIRECTPLAY_NATHELP as *const Guid) as u64,
                    (&mut inst as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            assert!(!inst.is_null());
            com_call_release(inst);
            com_call_release(cf);

            assert_ne!(
                DllGetClassObject(&CLSID_DIRECTPLAY_NATHELP_PAST, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let _ = DllRegisterServer();
            let _ = DllUnregisterServer();
            let _ = DllCanUnloadNow();
        }
    }
}
