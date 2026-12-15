//! `mmdevapi.dll` serves asynchronous interface activation (ordinal 17) and
//! direct COM activation of the same MMDeviceEnumerator used by ole32.
//!
//! Factory contracts adapted from Wine 12.0-rc2, dlls/mmdevapi/main.c,
//! Copyright 2009 Maarten Lankhorst and 2011 Andrew Eikum for CodeWeavers.
//! LGPL-2.1-or-later. Device enumeration and notifications use the native
//! audio backend, with no Wine driver or registry dependency.

use crate::audio::com::{CLSID_MMDeviceEnumerator, ComObj, IID_IUnknown, CLASS_E_NOAGGREGATION};
use crate::com::IID_IClassFactory;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};

mod audio53;
mod ord285;
mod trace403;
mod activate402;

#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "#2", ptr: crate::Ptr(audio53::teardown as *const ()) },
    crate::Export { name: "#4", ptr: crate::Ptr(audio53::Ord4_CreateRegistryPropertyStore as *const ()) },
    crate::Export { name: "#5", ptr: crate::Ptr(audio53::Ord5_GetMMDeviceEnumerator as *const ()) },
    crate::Export { name: "#6", ptr: crate::Ptr(ord285::Ord6_CreateDeviceProducer as *const ()) },
    crate::Export { name: "#7", ptr: crate::Ptr(audio53::Ord7_GetEndpointType as *const ()) },
    crate::Export { name: "#8", ptr: crate::Ptr(audio53::Ord8_GetEndpointGuid as *const ()) },
    crate::Export { name: "#9", ptr: crate::Ptr(audio53::Ord9_GetEndpointInstanceId as *const ()) },
    crate::Export { name: "#10", ptr: crate::Ptr(audio53::Ord10_RegisterNotificationClient as *const ()) },
    crate::Export { name: "#11", ptr: crate::Ptr(audio53::Ord11_UnregisterNotificationClient as *const ()) },
    crate::Export { name: "#12", ptr: crate::Ptr(audio53::Ord12_SendNotification as *const ()) },
    crate::Export { name: "#13", ptr: crate::Ptr(trace403::trace as *const ()) },
    crate::Export { name: "#14", ptr: crate::Ptr(activate402::activate as *const ()) },
    crate::Export { name: "#15", ptr: crate::Ptr(audio53::purge_devices as *const ()) },
    crate::Export { name: "#16", ptr: crate::Ptr(audio53::DllCanUnloadNow as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[
    (2, "#2"),
    (4, "#4"),
    (5, "#5"),
    (6, "#6"),
    (7, "#7"),
    (8, "#8"),
    (9, "#9"),
    (10, "#10"),
    (11, "#11"),
    (12, "#12"),
    (13, "#13"),
    (14, "#14"),
    (15, "#15"),
    (16, "#16"),
    (17, "ActivateAudioInterfaceAsync"),
];

pub unsafe extern "win64" fn ActivateAudioInterfaceAsync(
    path: *const u16,
    riid: *const crate::audio::com::GUID,
    params: *const u8,
    handler: *mut c_void,
    op: *mut *mut c_void,
) -> HRESULT {
    crate::audio::activate::activate_audio_interface_async(path, riid, params, handler, op)
}

// Keep DllGetClassObject independent of CoGetClassObject. A process can
// override a COM registration without replacing this DLL's own class factory.
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;
type Factory = ComObj<FactoryVtbl, ()>;

#[repr(C)]
pub(crate) struct FactoryVtbl {
    query_interface:
        unsafe extern "win64" fn(*mut Factory, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut Factory) -> u32,
    release: unsafe extern "win64" fn(*mut Factory) -> u32,
    create_instance: unsafe extern "win64" fn(
        *mut Factory,
        *mut c_void,
        *const GUID,
        *mut *mut c_void,
    ) -> HRESULT,
    lock_server: unsafe extern "win64" fn(*mut Factory, BOOL) -> HRESULT,
}

crate::com_iunknown!(Factory, [IID_IClassFactory.to_win_guid()]);

unsafe extern "win64" fn create_instance(
    _factory: *mut Factory,
    outer: *mut c_void,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(std::ptr::null_mut());
    let Some(iid) = GUID::read(iid) else {
        return E_POINTER;
    };
    crate::audio::mmdevapi::create_enumerator(&iid, out)
}

static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

unsafe extern "win64" fn lock_server(_factory: *mut Factory, lock: BOOL) -> HRESULT {
    let _ = SERVER_LOCKS.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
        Some(if lock != FALSE {
            n.saturating_add(1)
        } else {
            n.saturating_sub(1)
        })
    });
    S_OK
}

static FACTORY_VTBL: FactoryVtbl = FactoryVtbl {
    query_interface: qi,
    add_ref,
    release,
    create_instance,
    lock_server,
};

pub unsafe extern "win64" fn DllGetClassObject(
    class: *const GUID,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned(std::ptr::null_mut());
    let (Some(class), Some(iid)) = (GUID::read(class), GUID::read(iid)) else {
        return E_INVALIDARG;
    };
    if iid != IID_IUnknown && iid != IID_IClassFactory.to_win_guid() {
        return E_NOINTERFACE;
    }
    if class != CLSID_MMDeviceEnumerator {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    out.write_unaligned(Factory::create(&FACTORY_VTBL, ()).cast());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::com::IID_IMMDeviceEnumerator;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};
    use std::ptr::{null, null_mut};

    #[test]
    fn mmdevapi_factory_checks_class_and_interface_and_unaligned_outputs() {
        unsafe {
            let class = CLSID_MMDeviceEnumerator;
            let iid = IID_IClassFactory.to_win_guid();
            let mut output = [0x55u8; 10];
            let out = output.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(DllGetClassObject(&class, &iid, null_mut()), E_INVALIDARG);
            assert_eq!(DllGetClassObject(null(), &iid, out), E_INVALIDARG);
            assert!(out.read_unaligned().is_null());
            assert_eq!(
                DllGetClassObject(&class, &IID_IMMDeviceEnumerator, out),
                E_NOINTERFACE
            );
            assert_eq!(
                DllGetClassObject(&IID_IUnknown, &iid, out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            let mut bytes = [0u8; 17];
            let clsid = bytes.as_mut_ptr().add(1).cast::<GUID>();
            clsid.write_unaligned(class);
            assert_eq!(DllGetClassObject(clsid, &IID_IUnknown, out), S_OK);
            let factory = out.read_unaligned();
            assert!(!factory.is_null());
            assert_eq!((output[0], output[9]), (0x55, 0x55));
            let mut again = null_mut();
            assert_eq!(com_call_qi(factory, &IID_IClassFactory, &mut again), S_OK);
            assert_eq!(again, factory);
            assert_eq!(com_call_release(again), 1);
            assert_eq!(com_call_release(factory), 0);
        }
    }

    #[test]
    fn mmdevapi_factory_creates_the_native_device_enumerator() {
        let _guard = crate::audio::audio_test_lock();
        unsafe {
            let mut factory = null_mut();
            let iid = IID_IClassFactory.to_win_guid();
            assert_eq!(
                DllGetClassObject(&CLSID_MMDeviceEnumerator, &iid, &mut factory),
                S_OK
            );
            let mut enumerator: *mut c_void = null_mut();
            let out = std::ptr::addr_of_mut!(enumerator) as u64;
            let enum_iid = IID_IMMDeviceEnumerator;
            let riid = &enum_iid as *const GUID as u64;
            assert_eq!(
                com_call_slot(factory, 3, factory as u64, riid, out),
                CLASS_E_NOAGGREGATION
            );
            assert_eq!(com_call_slot(factory, 3, 0, riid, 0), E_POINTER);
            assert_eq!(com_call_slot(factory, 4, 1, 0, 0), S_OK);
            assert_eq!(com_call_slot(factory, 3, 0, riid, out), S_OK);
            assert!(!enumerator.is_null());
            assert_eq!(com_call_slot(factory, 4, 0, 0, 0), S_OK);
            assert_eq!(com_call_release(factory), 0);
            let mut unknown = null_mut();
            assert_eq!(
                com_call_qi(enumerator, &crate::com::IID_IUnknown, &mut unknown),
                S_OK
            );
            assert_eq!(unknown, enumerator);
            assert_eq!(com_call_release(unknown), 1);
            assert_eq!(com_call_release(enumerator), 0);
        }
    }
}
