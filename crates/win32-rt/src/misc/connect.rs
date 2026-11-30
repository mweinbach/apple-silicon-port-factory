// Ported from Wine 11.23 dlls/connect/ (LGPL-2.1-or-later)
//! `connect.dll`: Windows Network Connection Wizard & Internet Connectivity APIs.
//!
//! `IsInternetConnected` / `HrIsInternetConnected` probe real active non-loopback
//! host network interfaces via POSIX `getifaddrs()` (cross-platform macOS + iOS).
//! Interactive Windows Connection Wizard UI functions return `E_NOTIMPL` honestly.

use std::ffi::c_void;

use crate::com::{write_null_out, Guid};
use crate::strings::from_wide;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

/// Returns `true` when at least one non-loopback network interface is up with an IPv4 or IPv6 address.
fn has_active_network_interface() -> bool {
    unsafe {
        let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut head) != 0 || head.is_null() {
            return false;
        }
        let mut connected = false;
        let mut cur = head;
        while !cur.is_null() {
            let ifa = &*cur;
            if !ifa.ifa_addr.is_null()
                && (ifa.ifa_flags & (libc::IFF_UP as u32)) != 0
                && (ifa.ifa_flags & (libc::IFF_LOOPBACK as u32)) == 0
            {
                let fam = (*ifa.ifa_addr).sa_family as i32;
                if fam == libc::AF_INET || fam == libc::AF_INET6 {
                    connected = true;
                    break;
                }
            }
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(head);
        connected
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn IsInternetConnected() -> HRESULT {
    if has_active_network_interface() {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn HrIsInternetConnected() -> HRESULT {
    IsInternetConnected()
}

pub unsafe extern "win64" fn IsInternetConnectedGUID(_p_guid: *const Guid) -> HRESULT {
    IsInternetConnected()
}

pub unsafe extern "win64" fn HrIsInternetConnectedGUID(_p_guid: *const Guid) -> HRESULT {
    IsInternetConnected()
}

pub unsafe extern "win64" fn IsUniqueConnectionName(psz_name: LPCWSTR) -> BOOL {
    if psz_name.is_null() {
        return FALSE;
    }
    let name = from_wide(psz_name);
    if name.trim().is_empty() {
        FALSE
    } else {
        TRUE
    }
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn GetInternetConnected(
    _hwnd_parent: HWND,
    _dw_wizard_type: DWORD,
    _dw_context_flags: DWORD,
    _dw_user_flags: DWORD,
    _p_unk: *mut c_void,
    _p_guid: *mut Guid,
) -> HRESULT {
    log::debug!("connect!GetInternetConnected -> E_NOTIMPL (no wizard UI)");
    E_NOTIMPL
}

pub unsafe extern "win64" fn GetNetworkConnected(
    _hwnd_parent: HWND,
    _dw_wizard_type: DWORD,
    _dw_context_flags: DWORD,
    _dw_user_flags: DWORD,
    _p_unk: *mut c_void,
    _p_guid: *mut Guid,
) -> HRESULT {
    log::debug!("connect!GetNetworkConnected -> E_NOTIMPL (no wizard UI)");
    E_NOTIMPL
}

pub unsafe extern "win64" fn GetVPNConnected(
    _hwnd_parent: HWND,
    _dw_wizard_type: DWORD,
    _dw_context_flags: DWORD,
    _dw_user_flags: DWORD,
    _p_unk: *mut c_void,
    _p_guid: *mut Guid,
) -> HRESULT {
    log::debug!("connect!GetVPNConnected -> E_NOTIMPL (no wizard UI)");
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateVPNConnection(
    _hwnd_parent: HWND,
    _dw_wizard_type: DWORD,
    _dw_context_flags: DWORD,
    _dw_user_flags: DWORD,
    _p_unk: *mut c_void,
    _p_guid: *mut Guid,
) -> HRESULT {
    log::debug!("connect!CreateVPNConnection -> E_NOTIMPL (no wizard UI)");
    E_NOTIMPL
}

pub unsafe extern "win64" fn AddConnectionOptionListEntries(
    _a: *mut c_void,
    _b: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn RegisterPageWithPage(
    _p_child: *const Guid,
    _p_parent: *const Guid,
    _psz_name: LPCWSTR,
    _psz_desc: LPCWSTR,
    _dw_flags: DWORD,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn UnregisterPage(_p_page: *const Guid, _dw_flags: DWORD) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn UnregisterPagesLink(
    _p_child: *const Guid,
    _p_parent: *const Guid,
) -> HRESULT {
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn exports_present_in_connect_table() {
        for sym in [
            "IsInternetConnected",
            "HrIsInternetConnected",
            "IsInternetConnectedGUID",
            "HrIsInternetConnectedGUID",
            "IsUniqueConnectionName",
            "DllCanUnloadNow",
            "DllGetClassObject",
            "GetInternetConnected",
            "GetNetworkConnected",
            "GetVPNConnected",
            "CreateVPNConnection",
        ] {
            assert!(crate::lookup("connect.dll", sym).is_some(), "missing connect.dll!{sym}");
        }
    }

    #[test]
    fn connectivity_and_com_entry_points() {
        unsafe {
            let hr = IsInternetConnected();
            assert!(hr == S_OK || hr == S_FALSE);
            assert_eq!(HrIsInternetConnected(), hr);
            assert_eq!(IsInternetConnectedGUID(std::ptr::null()), hr);
            assert_eq!(HrIsInternetConnectedGUID(std::ptr::null()), hr);

            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(
                DllGetClassObject(std::ptr::null(), std::ptr::null(), std::ptr::null_mut()),
                E_POINTER
            );
            let mut out: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &Guid::ZERO, &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());

            assert_eq!(IsUniqueConnectionName(std::ptr::null()), FALSE);
            let empty = to_wide_z("   ");
            assert_eq!(IsUniqueConnectionName(empty.as_ptr()), FALSE);
            let valid = to_wide_z("Corporate VPN");
            assert_eq!(IsUniqueConnectionName(valid.as_ptr()), TRUE);

            assert_eq!(
                GetInternetConnected(
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                E_NOTIMPL
            );
            assert_eq!(
                CreateVPNConnection(
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut()
                ),
                E_NOTIMPL
            );
        }
    }
}
