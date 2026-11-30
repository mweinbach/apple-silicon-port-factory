// Ported from Wine 11.23 dlls/wlanui/ (LGPL-2.1-or-later)
//! `wlanui.dll`: Windows Native Wi-Fi Profile User Interface DLL.
//!
//! Exports `DllGetClassObject`, `DllCanUnloadNow`, `WLFreeProfile`,
//! `WLFreeProfileXml`, `WLInvokeProfileUI`, `WLInvokeProfileUIFromXMLFile`, and
//! `WlanUIEditProfile`. Frees WLAN profile memory allocated on the process heap
//! (compatible with `wlanapi!WlanAllocateMemory`) and reports documented
//! unsupported status codes for Windows WLAN UI dialogs.

#![allow(non_snake_case)]

use crate::com::{write_null_out, Guid};
use crate::types::err::{ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED};
use crate::types::*;
use std::ffi::c_void;
use std::ptr;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if rclsid.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn WLFreeProfile(p_profile: LPVOID) {
    if !p_profile.is_null() {
        let _ = crate::heap::free(p_profile);
    }
}

pub unsafe extern "win64" fn WLFreeProfileXml(p_profile_xml: LPWSTR) {
    if !p_profile_xml.is_null() {
        let _ = crate::heap::free(p_profile_xml as LPVOID);
    }
}

pub unsafe extern "win64" fn WLInvokeProfileUI(
    _h_wnd: HWND,
    p_interface_guid: *const GUID,
    str_profile_name: LPCWSTR,
    _dw_flags: DWORD,
    _p_reserved: LPVOID,
) -> HRESULT {
    if p_interface_guid.is_null() || str_profile_name.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn WLInvokeProfileUIFromXMLFile(
    _h_wnd: HWND,
    str_xml_file: LPCWSTR,
    _dw_flags: DWORD,
    _p_reserved: LPVOID,
) -> HRESULT {
    if str_xml_file.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn WlanUIEditProfile(
    dw_client_version: DWORD,
    str_profile_name: LPCWSTR,
    p_interface_guid: *const GUID,
    _h_wnd: HWND,
    _wl_start_page: DWORD,
    p_reserved: LPVOID,
    p_wlan_reason_code: *mut DWORD,
) -> DWORD {
    if !p_wlan_reason_code.is_null() {
        ptr::write_unaligned(p_wlan_reason_code, 0);
    }
    if str_profile_name.is_null() || p_interface_guid.is_null() || !p_reserved.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if dw_client_version != 1 && dw_client_version != 2 {
        return ERROR_NOT_SUPPORTED;
    }
    ERROR_NOT_SUPPORTED
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::IID_IClassFactory;
    use crate::strings;

    #[test]
    fn exports_present_in_wlanui_table() {
        for sym in [
            "DllGetClassObject",
            "DllCanUnloadNow",
            "WLFreeProfile",
            "WLFreeProfileXml",
            "WLInvokeProfileUI",
            "WLInvokeProfileUIFromXMLFile",
            "WlanUIEditProfile",
        ] {
            assert!(
                crate::lookup("wlanui.dll", sym).is_some(),
                "missing wlanui.dll!{sym}"
            );
        }
    }

    #[test]
    fn wlanui_validation_and_memory_free() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            let mut out = 0x1234usize as *mut c_void;
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, ptr::null_mut()),
                E_POINTER
            );

            // Free process-heap allocations cleanly (including NULL no-op)
            WLFreeProfile(ptr::null_mut());
            WLFreeProfileXml(ptr::null_mut());
            let p1 = crate::misc::wlanapi::WlanAllocateMemory(64);
            assert!(!p1.is_null());
            WLFreeProfile(p1);
            let p2 = crate::misc::wlanapi::WlanAllocateMemory(64) as LPWSTR;
            assert!(!p2.is_null());
            WLFreeProfileXml(p2);

            let guid = GUID { data1: 1, data2: 2, data3: 3, data4: [0; 8] };
            let name = strings::to_wide_z("OfficeWifi");
            let mut reason: DWORD = 0xDEAD_BEEF;

            assert_eq!(
                WlanUIEditProfile(
                    2,
                    ptr::null(),
                    &guid,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    &mut reason,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(reason, 0);

            assert_eq!(
                WlanUIEditProfile(
                    2,
                    name.as_ptr(),
                    &guid,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    &mut reason,
                ),
                ERROR_NOT_SUPPORTED
            );

            assert_eq!(
                WLInvokeProfileUI(ptr::null_mut(), ptr::null(), name.as_ptr(), 0, ptr::null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                WLInvokeProfileUI(ptr::null_mut(), &guid, name.as_ptr(), 0, ptr::null_mut()),
                E_NOTIMPL
            );
            assert_eq!(
                WLInvokeProfileUIFromXMLFile(ptr::null_mut(), ptr::null(), 0, ptr::null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                WLInvokeProfileUIFromXMLFile(ptr::null_mut(), name.as_ptr(), 0, ptr::null_mut()),
                E_NOTIMPL
            );
        }
    }
}
