// Ported from Wine 11.23 dlls/wldp/ and include/wldp.h (LGPL-2.1-or-later)

//! `wldp.dll`: Windows Lockdown Policy (WDAC / Device Guard / Dynamic Code Trust).
//!
//! Exports all 29 functions from `wldp.spec`, reporting an unlocked workstation
//! policy (`WLDP_WINDOWS_LOCKDOWN_MODE_UNLOCKED`, `WLDP_LOCKDOWN_DEFINED_FLAG`,
//! dynamic code policy disabled, approved COM classes and dynamic code trusted).

use crate::types::{BOOL, E_INVALIDARG, E_NOTIMPL, FALSE, HANDLE, HRESULT, LPCWSTR, S_OK, TRUE};
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const WLDP_LOCKDOWN_DEFINED_FLAG: u32 = 0x8000_0000;
pub const WLDP_WINDOWS_LOCKDOWN_MODE_UNLOCKED: u32 = 0;
pub const WLDP_WINDOWS_LOCKDOWN_RESTRICTION_NONE: u32 = 0;

/// `HRESULT_FROM_NT(STATUS_SUCCESS)` (`0x1000_0000`) returned by `WldpGetLockdownPolicy(NULL, ...)`.
const HRESULT_FROM_NT_SUCCESS: HRESULT = 0x1000_0000;

/// Win64 `WLDP_HOST_INFORMATION` (24 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WldpHostInformation {
    pub dw_revision: u32,
    pub dw_host_id: u32,
    pub sz_source: LPCWSTR,
    pub h_source: HANDLE,
}
const _: () = assert!(std::mem::size_of::<WldpHostInformation>() == 24);

// ============================================================================
// Exported Win64 APIs (wldp.spec)
// ============================================================================

pub unsafe extern "win64" fn WldpGetLockdownPolicy(
    host_information: *const WldpHostInformation,
    lockdown_state: *mut u32,
    _lockdown_flags: u32,
) -> HRESULT {
    if lockdown_state.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(lockdown_state, WLDP_LOCKDOWN_DEFINED_FLAG);
    if host_information.is_null() {
        HRESULT_FROM_NT_SUCCESS
    } else {
        S_OK
    }
}

pub unsafe extern "win64" fn WldpIsDynamicCodePolicyEnabled(is_enabled: *mut BOOL) -> HRESULT {
    if is_enabled.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(is_enabled, FALSE);
    S_OK
}

pub unsafe extern "win64" fn WldpQueryWindowsLockdownMode(lockdown_mode: *mut u32) -> HRESULT {
    if lockdown_mode.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(lockdown_mode, WLDP_WINDOWS_LOCKDOWN_MODE_UNLOCKED);
    S_OK
}

pub unsafe extern "win64" fn WldpQueryWindowsLockdownRestriction(
    restriction: *mut u32,
) -> HRESULT {
    if restriction.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(restriction, WLDP_WINDOWS_LOCKDOWN_RESTRICTION_NONE);
    S_OK
}

pub unsafe extern "win64" fn WldpSetWindowsLockdownRestriction(_restriction: u32) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn WldpQueryDynamicCodeTrust(
    _file_handle: HANDLE,
    _base_image: *const c_void,
    _image_size: u32,
) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn WldpSetDynamicCodeTrust(_file_handle: HANDLE) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn WldpSetDynamicCodeTrust2(
    _file_handle: HANDLE,
    _flags: u32,
) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn WldpIsClassInApprovedList(
    _class_id: *const u8,
    _host_info: *const WldpHostInformation,
    is_approved: *mut BOOL,
    _optional_flags: u32,
) -> HRESULT {
    if is_approved.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(is_approved, TRUE);
    S_OK
}

pub unsafe extern "win64" fn WldpIsAppApprovedByPolicy(
    _package_family_name: LPCWSTR,
    _fallback_weight: u64,
) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn WldpIsProductionConfiguration(is_prod: *mut BOOL) -> HRESULT {
    if is_prod.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(is_prod, TRUE);
    S_OK
}

pub unsafe extern "win64" fn WldpIsProductionConfigurationInProc(is_prod: *mut BOOL) -> HRESULT {
    WldpIsProductionConfiguration(is_prod)
}

pub unsafe extern "win64" fn WldpIsWcosProductionConfiguration(is_prod: *mut BOOL) -> HRESULT {
    WldpIsProductionConfiguration(is_prod)
}

pub unsafe extern "win64" fn WldpQueryPolicySettingEnabled(
    _setting: u32,
    is_enabled: *mut BOOL,
) -> HRESULT {
    if is_enabled.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(is_enabled, FALSE);
    S_OK
}

pub unsafe extern "win64" fn WldpQueryPolicySettingEnabled2(
    _setting: LPCWSTR,
    is_enabled: *mut BOOL,
) -> HRESULT {
    if is_enabled.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(is_enabled, FALSE);
    S_OK
}

pub unsafe extern "win64" fn WldpQueryPolicySettingEnabledInternal(
    setting: u32,
    is_enabled: *mut BOOL,
) -> HRESULT {
    WldpQueryPolicySettingEnabled(setting, is_enabled)
}

pub unsafe extern "win64" fn WldpIsAllowedEntryPoint(
    _entry_point: *const c_void,
    is_allowed: *mut BOOL,
) -> HRESULT {
    if !is_allowed.is_null() {
        std::ptr::write_unaligned(is_allowed, TRUE);
    }
    S_OK
}

pub unsafe extern "win64" fn WldpIsDebugAllowed(is_allowed: *mut BOOL) -> HRESULT {
    if is_allowed.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(is_allowed, TRUE);
    S_OK
}

pub unsafe extern "win64" fn WldpAddDeveloperCertificateForDynamicCodeTrust(
    _cert_blob: *const c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn WldpCheckDeviceEncryptionNotStarted(
    not_started: *mut BOOL,
) -> HRESULT {
    if !not_started.is_null() {
        std::ptr::write_unaligned(not_started, FALSE);
    }
    S_OK
}

pub unsafe extern "win64" fn WldpCheckRetailConfiguration(is_retail: *mut BOOL) -> HRESULT {
    if !is_retail.is_null() {
        std::ptr::write_unaligned(is_retail, TRUE);
    }
    S_OK
}

pub unsafe extern "win64" fn WldpCheckWcosDeviceEncryptionSecure(
    is_secure: *mut BOOL,
) -> HRESULT {
    if !is_secure.is_null() {
        std::ptr::write_unaligned(is_secure, TRUE);
    }
    S_OK
}

pub unsafe extern "win64" fn WldpEnableDeveloperMode() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn WldpDisableDeveloperMode() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn WldpResetProductionConfiguration() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn WldpResetWcosProductionConfiguration() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn WldpQueryDeviceSecurityInformation(
    _info: *mut c_void,
    _in_len: u32,
    out_len: *mut u32,
) -> HRESULT {
    if !out_len.is_null() {
        std::ptr::write_unaligned(out_len, 0);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn WldpQuerySecurityPolicy(
    _provider: *const c_void,
    _key: *const c_void,
    _value_name: *const c_void,
    _value_type: *mut u32,
    _value: *mut c_void,
    _value_size: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn WldpTraceLoggingWDACBlockDialogShown() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wldp_lockdown_policy_and_trust_queries() {
        unsafe {
            let mut state = 0u32;
            assert_eq!(WldpGetLockdownPolicy(std::ptr::null(), &mut state, 0), HRESULT_FROM_NT_SUCCESS);
            assert_eq!(state, WLDP_LOCKDOWN_DEFINED_FLAG);

            let info = WldpHostInformation {
                dw_revision: 1,
                dw_host_id: 1,
                sz_source: std::ptr::null(),
                h_source: std::ptr::null_mut(),
            };
            state = 0;
            assert_eq!(WldpGetLockdownPolicy(&info, &mut state, 0), S_OK);
            assert_eq!(state, WLDP_LOCKDOWN_DEFINED_FLAG);

            let mut enabled = TRUE;
            assert_eq!(WldpIsDynamicCodePolicyEnabled(&mut enabled), S_OK);
            assert_eq!(enabled, FALSE);

            let mut mode = 99u32;
            assert_eq!(WldpQueryWindowsLockdownMode(&mut mode), S_OK);
            assert_eq!(mode, WLDP_WINDOWS_LOCKDOWN_MODE_UNLOCKED);

            let mut approved = FALSE;
            let clsid = [0u8; 16];
            assert_eq!(WldpIsClassInApprovedList(clsid.as_ptr(), &info, &mut approved, 0), S_OK);
            assert_eq!(approved, TRUE);

            assert_eq!(WldpQueryDynamicCodeTrust(std::ptr::null_mut(), std::ptr::null(), 0), S_OK);
        }
    }
}
