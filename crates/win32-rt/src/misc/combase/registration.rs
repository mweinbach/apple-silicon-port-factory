//! The guest catalog for explicitly mapped WinRT DLL servers. Public ABI
//! and enum values follow the Microsoft SDK roregistrationapi.h and
//! activationregistration.h. A callback registered by a running process
//! is not evidence of an installed DLL or package EXE registration.

use super::{
    guid, ole32, register_vtable_once, rust_to_hstring, Guid, IID_IAgileObject, IID_IUnknown,
    REGDB_E_CLASSNOTREG,
};
use crate::com::IID_IInspectable;
use crate::misc::oleaut32::marshal::check;
use crate::types::*;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

const IID_REGISTRATION: Guid = guid("9bbcae23-3dd6-49c3-b63c-1c587e7a6a67");
const IID_DLL: Guid = guid("c8aa04f6-66c6-46a3-8fe6-f56be7ddc091");

pub(in crate::misc) type Factory = unsafe extern "win64" fn(usize, *mut *mut c_void) -> HRESULT;

// Activation and metadata queries share the same dispatch table. Querying
// the catalog must never instantiate a factory or invoke guest code.
pub(in crate::misc) fn dll_server(class: &str) -> Option<(&'static str, Factory)> {
    macro_rules! server {
        ($module:ident) => {
            (
                concat!(stringify!($module), ".dll"),
                crate::misc::$module::DllGetActivationFactory as Factory,
            )
        };
    }
    Some(match class {
        "Windows.System.DispatcherQueueController" | "Windows.System.DispatcherQueue" => {
            server!(coremessaging)
        }
        "Windows.Security.Cryptography.CryptographicBuffer"
        | "Windows.Security.Cryptography.Core.HashAlgorithmProvider"
        | "Windows.Security.Cryptography.Core.HashAlgorithmNames"
        | "Windows.Security.Credentials.KeyCredentialManager" => server!(cryptowinrt),
        "Windows.Management.Deployment.PackageManager" => server!(appxdeploymentclient),
        "Windows.Security.Authorization.AppCapabilityAccess.AppCapability" => {
            server!(capabilityaccessmanagerclient)
        }
        "Windows.ApplicationModel.DataTransfer.DragDrop.Core.CoreDragDropManager" => {
            server!(dataexchange)
        }
        "Windows.Devices.Geolocation.Geolocator" => server!(geolocation),
        "Windows.Security.Isolation.IsolatedWindowsEnvironmentHost" => server!(hvsimanagementapi),
        "Windows.UI.Notifications.ToastNotificationManager"
        | "Windows.UI.Notifications.ToastNotification" => server!(wpnapps),
        _ => return None,
    })
}

#[repr(C)]
struct Registration {
    primary: *const usize,
    secondary: *const usize,
    refs: AtomicU32,
    name: String,
    server: &'static str,
}

unsafe fn base<const SLOT: usize>(ptr: *mut c_void) -> *mut Registration {
    ptr.cast::<usize>().sub(SLOT).cast()
}

unsafe extern "win64" fn add_ref<const SLOT: usize>(ptr: *mut c_void) -> u32 {
    (*base::<SLOT>(ptr)).refs.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn release<const SLOT: usize>(ptr: *mut c_void) -> u32 {
    let object = base::<SLOT>(ptr);
    let left = (*object).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        drop(Box::from_raw(object));
    }
    left
}
unsafe extern "win64" fn query<const SLOT: usize>(
    ptr: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if check(out.cast(), 8, true).is_err() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if check(iid.cast(), 16, false).is_err() {
        return E_POINTER;
    }
    let iid = iid.read_unaligned();
    let object = base::<SLOT>(ptr);
    let result = if [
        IID_IUnknown,
        IID_IInspectable,
        IID_IAgileObject,
        IID_REGISTRATION,
    ]
    .contains(&iid)
    {
        object.cast()
    } else if iid == IID_DLL {
        std::ptr::addr_of_mut!((*object).secondary).cast()
    } else {
        return E_NOINTERFACE;
    };
    add_ref::<SLOT>(ptr);
    out.write_unaligned(result);
    S_OK
}
unsafe extern "win64" fn iids(_ptr: *mut c_void, count: *mut u32, out: *mut *mut Guid) -> HRESULT {
    if check(count.cast(), 4, true).is_err() || check(out.cast(), 8, true).is_err() {
        return E_POINTER;
    }
    ole32::write_iids(count, out, &[IID_REGISTRATION, IID_DLL])
}
unsafe fn string(value: &str, out: *mut usize) -> HRESULT {
    if check(out.cast(), 8, true).is_err() {
        return E_POINTER;
    }
    out.write_unaligned(0);
    match rust_to_hstring(value) {
        Ok(handle) => {
            out.write_unaligned(handle);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn class_name(_ptr: *mut c_void, out: *mut usize) -> HRESULT {
    string("Windows.Foundation.IActivatableClassRegistration", out)
}
unsafe extern "win64" fn class_id(ptr: *mut c_void, out: *mut usize) -> HRESULT {
    string(&(*base::<0>(ptr)).name, out)
}
unsafe extern "win64" fn dll_path(ptr: *mut c_void, out: *mut usize) -> HRESULT {
    let dir = crate::kernel32::sysinfo::SYSTEM_DIR;
    let server = (*base::<1>(ptr)).server;
    string(&format!("{dir}\\{server}"), out)
}
unsafe extern "win64" fn attributes(_ptr: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if check(out.cast(), 8, true).is_err() {
        return E_POINTER;
    }
    out.write_unaligned(crate::misc::windows_storage_applicationdata::sets::empty_view());
    S_OK
}
// Every server catalogued here is a guest system DLL callable from either
// apartment. Its factory advertises BaseTrust and has no custom attributes.
const BASE_TRUST: i32 = 0;
const IN_PROCESS: i32 = 0;
const PER_MACHINE: i32 = 0;
const BOTH: i32 = 0;
unsafe extern "win64" fn property<const VALUE: i32>(_ptr: *mut c_void, out: *mut i32) -> HRESULT {
    if check(out.cast(), 4, true).is_err() {
        return E_POINTER;
    }
    out.write_unaligned(VALUE);
    S_OK
}

pub unsafe extern "win64" fn RoGetActivatableClassRegistration(
    class: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if check(out.cast(), 8, true).is_err() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let name = match super::runtime::runtime_name(class) {
        Ok(name) => name,
        Err(hr) => return hr,
    };
    let server = match name.as_str() {
        "Windows.Foundation.PropertyValue" | "Windows.Foundation.Uri" => "combase.dll",
        "Windows.Foundation.Metadata.ApiInformation" => "wintypes.dll",
        _ => match dll_server(&name) {
            Some((dll, _)) => dll,
            None => return REGDB_E_CLASSNOTREG,
        },
    };

    static REG: OnceLock<[usize; 11]> = OnceLock::new();
    static DLL: OnceLock<[usize; 8]> = OnceLock::new();
    let primary = register_vtable_once(&REG, || {
        [
            query::<0> as *const () as usize,
            add_ref::<0> as *const () as usize,
            release::<0> as *const () as usize,
            iids as *const () as usize,
            class_name as *const () as usize,
            property::<BASE_TRUST> as *const () as usize,
            class_id as *const () as usize,
            property::<IN_PROCESS> as *const () as usize,
            property::<PER_MACHINE> as *const () as usize,
            property::<BASE_TRUST> as *const () as usize,
            attributes as *const () as usize,
        ]
    });
    let secondary = register_vtable_once(&DLL, || {
        [
            query::<1> as *const () as usize,
            add_ref::<1> as *const () as usize,
            release::<1> as *const () as usize,
            iids as *const () as usize,
            class_name as *const () as usize,
            property::<BASE_TRUST> as *const () as usize,
            dll_path as *const () as usize,
            property::<BOTH> as *const () as usize,
        ]
    });
    let registration = Box::new(Registration {
        primary,
        secondary,
        refs: AtomicU32::new(1),
        name,
        server,
    });
    out.write_unaligned(Box::into_raw(registration).cast());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::{hstring_to_rust, WindowsDeleteString};
    use super::*;

    #[test]
    fn registered_servers_preserve_tearoff_identity_and_return_owned_strings() {
        unsafe {
            for (name, server) in [
                ("Windows.Foundation.PropertyValue", "combase.dll"),
                ("Windows.Foundation.Uri", "combase.dll"),
                ("Windows.Foundation.Metadata.ApiInformation", "wintypes.dll"),
                ("Windows.System.DispatcherQueue", "coremessaging.dll"),
                ("Windows.Devices.Geolocation.Geolocator", "geolocation.dll"),
            ] {
                let h = rust_to_hstring(name).unwrap();
                let mut object = null_mut();
                assert_eq!(RoGetActivatableClassRegistration(h, &mut object), S_OK);
                WindowsDeleteString(h);
                let mut text = 0;
                assert_eq!(class_id(object, &mut text), S_OK);
                assert_eq!(hstring_to_rust(text), name);
                WindowsDeleteString(text);
                let mut secondary = null_mut();
                assert_eq!(query::<0>(object, &IID_DLL, &mut secondary), S_OK);
                assert_ne!(object, secondary);
                assert_eq!(release::<0>(object), 1);
                let mut identity = null_mut();
                assert_eq!(query::<1>(secondary, &IID_IUnknown, &mut identity), S_OK);
                assert_eq!(identity, object);
                assert_eq!(dll_path(secondary, &mut text), S_OK);
                assert_eq!(
                    hstring_to_rust(text),
                    format!("{}\\{server}", crate::kernel32::sysinfo::SYSTEM_DIR)
                );
                WindowsDeleteString(text);
                assert_eq!(release::<0>(identity), 1);
                assert_eq!(release::<1>(secondary), 0);
            }
        }
    }

    #[test]
    fn missing_server_clears_unaligned_output_and_rejects_embedded_nul() {
        unsafe {
            let mut raw = [0xccu8; 10];
            let ptr = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            for (name, hr) in [
                ("", E_INVALIDARG),
                ("A\0B", E_INVALIDARG),
                ("Test.Unknown", REGDB_E_CLASSNOTREG),
            ] {
                let h = rust_to_hstring(name).unwrap();
                ptr.write_unaligned(1usize as *mut c_void);
                assert_eq!(RoGetActivatableClassRegistration(h, ptr), hr);
                assert!(ptr.read_unaligned().is_null());
                WindowsDeleteString(h);
            }
            assert_eq!((raw[0], raw[9]), (0xcc, 0xcc));
            assert_eq!(RoGetActivatableClassRegistration(0, null_mut()), E_POINTER);
        }
    }
}
