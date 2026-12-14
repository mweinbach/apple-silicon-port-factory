// Ported from Wine 11.23 dlls/windows.networking/ (LGPL-2.1-or-later)
//! `windows.networking.dll`: WinRT `Windows.Networking` core DLL.
//!
//! Exposes `DllCanUnloadNow`, `DllGetActivationFactory`, `DllGetClassObject`,
//! `DllMain`, `DllRegisterServer`, `DllUnregisterServer`, and
//! `SetSocketMediaStreamingMode`.

use crate::com::{write_null_out, IID_IActivationFactory};
use crate::misc::combase::hstring_to_rust;
use crate::misc::windows_devices_enumeration::rt::CLASS_E_CLASSNOTAVAILABLE;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

mod retail;
pub static EXTRA_EXPORTS: &[crate::Export] = &[crate::Export {
    name: "#1",
    ptr: crate::Ptr(retail::make_stream_socket_with_socket_handle as *const ()),
}];
pub static ORDINALS: &[(u16, &str)] = &[(1, "#1")];

static SOCKET_MEDIA_STREAMING_MODE: AtomicBool = AtomicBool::new(false);

pub unsafe extern "win64" fn SetSocketMediaStreamingMode(value: BOOL) -> HRESULT {
    SOCKET_MEDIA_STREAMING_MODE.store(value != FALSE, Ordering::Release);
    S_OK
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let name = hstring_to_rust(activatable_class_id);
    if let Some(hr) = crate::misc::windows_networking_hostname::try_get_activation_factory(
        &name,
        &IID_IActivationFactory,
        factory,
    ) {
        return hr;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let _ = (rclsid, riid);
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllMain(
    _hinst: *mut c_void,
    _reason: u32,
    _reserved: *mut c_void,
) -> BOOL {
    TRUE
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
    use crate::com::com_call_release;
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};

    #[test]
    fn socket_media_streaming_mode_and_activation_factory() {
        unsafe {
            assert_eq!(SetSocketMediaStreamingMode(TRUE), S_OK);
            assert!(SOCKET_MEDIA_STREAMING_MODE.load(Ordering::Acquire));
            assert_eq!(SetSocketMediaStreamingMode(FALSE), S_OK);
            assert!(!SOCKET_MEDIA_STREAMING_MODE.load(Ordering::Acquire));

            // Delegates Windows.Networking.HostName cleanly
            let cls = rust_to_hstring("Windows.Networking.HostName").unwrap();
            let mut fac: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            assert!(!fac.is_null());
            com_call_release(fac);
            let _ = WindowsDeleteString(cls);

            let unknown = rust_to_hstring("Windows.Networking.Unknown").unwrap();
            let mut out: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(unknown, &mut out), CLASS_E_CLASSNOTAVAILABLE);
            let _ = WindowsDeleteString(unknown);
        }
    }
}
