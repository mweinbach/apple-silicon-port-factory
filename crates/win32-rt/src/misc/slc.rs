// Ported from Wine 11.23 dlls/slc/ and dlls/sppc/ (LGPL-2.1-or-later)
//! `slc.dll`: Windows Software Licensing Client API (plus `sppc`/`slwga` entry points).
//!
//! Provides `SLOpen`/`SLClose` context management, `SLGetWindowsInformation` and
//! `SLGetWindowsInformationDWORD` backed by standard Windows Desktop licensing policy values,
//! `SLIsWindowsGenuineLocal`, and `SLGetLicensingStatusInformation` with `LocalAlloc`-allocated
//! buffers matching Windows memory ownership rules.

use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::types::*;

mod events;
mod evt175;
pub use evt175::{SLRegisterWindowsEvent, SLUnregisterWindowsEvent};
// @exports SLRegisterWindowsEvent SLUnregisterWindowsEvent
pub use events::{SLFireEvent, SLRegisterEvent, SLUnregisterEvent};
// @exports SLFireEvent SLRegisterEvent SLUnregisterEvent

mod inventory;
pub use inventory::{
    SLGetInstalledSAMLicenseApplications, SLGetSAMLicense, SLInstallSAMLicense, SLUninstallSAMLicense,
};
// @exports SLGetInstalledSAMLicenseApplications SLGetSAMLicense SLInstallSAMLicense SLUninstallSAMLicense

pub(super) mod policies;
pub use policies::{
    SLGetPolicyInformation, SLGetPolicyInformationDWORD, SLPersistApplicationPolicies,
};
// @exports SLGetPolicyInformation SLGetPolicyInformationDWORD SLPersistApplicationPolicies

pub(super) mod queries;
pub use queries::{SLGetProductSkuInformation, SLGetSLIDList, SLGetServiceInformation};
// @exports SLGetProductSkuInformation SLGetSLIDList SLGetServiceInformation

pub(super) mod store;
pub use store::{
    SLConsumeRight, SLDepositOfflineConfirmationId, SLGenerateOfflineInstallationId, SLGetLicense,
    SLGetLicenseFileId, SLGetLicenseInformation, SLGetPKeyId, SLGetPKeyInformation,
    SLInstallLicense, SLInstallProofOfPurchase, SLUninstallLicense, SLUninstallProofOfPurchase,
};
// @exports SLConsumeRight SLDepositOfflineConfirmationId SLGenerateOfflineInstallationId SLGetLicense
// @exports SLGetLicenseFileId SLGetLicenseInformation SLGetPKeyId SLGetPKeyInformation
// @exports SLInstallLicense SLInstallProofOfPurchase SLUninstallLicense SLUninstallProofOfPurchase

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (34, "SLRegisterWindowsEvent"),
    (40, "SLUnregisterWindowsEvent"),
];

// ---------------------------------------------------------------------------
// Constants & ABI structures (slpublic.h / slerror.h, Win64)
// ---------------------------------------------------------------------------

// SLDATATYPE
pub const SL_DATA_NONE: u32 = 0;
pub const SL_DATA_SZ: u32 = 1;
pub const SL_DATA_BINARY: u32 = 3;
pub const SL_DATA_DWORD: u32 = 4;
pub const SL_DATA_MULTI_SZ: u32 = 7;
pub const SL_DATA_SUM: u32 = 100;

// SLLICENSINGSTATUS
pub const SL_LICENSING_STATUS_UNLICENSED: u32 = 0;
pub const SL_LICENSING_STATUS_LICENSED: u32 = 1;
pub const SL_LICENSING_STATUS_IN_GRACE_PERIOD: u32 = 2;
pub const SL_LICENSING_STATUS_NOTIFICATION: u32 = 3;
pub const SL_LICENSING_STATUS_LAST: u32 = 4;

// SL_GENUINE_STATE
pub const SL_GEN_STATE_IS_GENUINE: u32 = 0;
pub const SL_GEN_STATE_INVALID_LICENSE: u32 = 1;
pub const SL_GEN_STATE_TAMPERED: u32 = 2;
pub const SL_GEN_STATE_OFFLINE: u32 = 3;
pub const SL_GEN_STATE_LAST: u32 = 4;

// SL error HRESULTs (slerror.h)
pub const SL_E_RIGHT_NOT_CONSUMED: HRESULT = 0xC004_F002u32 as i32;
pub const SL_E_VALUE_NOT_FOUND: HRESULT = 0xC004_F012u32 as i32;
pub const SL_E_RIGHT_NOT_GRANTED: HRESULT = 0xC004_F013u32 as i32;
pub const SL_E_DATATYPE_MISMATCHED: HRESULT = 0xC004_F01Eu32 as i32;

const LMEM_ZEROINIT: u32 = 0x0040;

/// Standard Windows 10/11 Pro Desktop SKU GUID `{2DE67392-B7A7-462A-B1CA-108DD189F588}`.
pub(super) const WINDOWS_DESKTOP_SKU_ID: GUID = GUID {
    data1: 0x2DE6_7392,
    data2: 0xB7A7,
    data3: 0x462A,
    data4: [0xB1, 0xCA, 0x10, 0x8D, 0xD1, 0x89, 0xF5, 0x88],
};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SL_LICENSING_STATUS {
    pub SkuId: GUID,
    pub eStatus: u32,
    pub dwGraceTime: u32,
    pub dwTotalGraceDays: u32,
    pub hrReason: HRESULT,
    pub qwValidityExpiration: u64,
}
const _: () = assert!(std::mem::size_of::<SL_LICENSING_STATUS>() == 40);

// ---------------------------------------------------------------------------
// Internal SLC handle table & Windows licensing policy lookup
// ---------------------------------------------------------------------------

static NEXT_HSLC: AtomicUsize = AtomicUsize::new(0x534C_0001);

fn slc_handles() -> &'static Mutex<HashSet<usize>> {
    static HANDLES: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();
    HANDLES.get_or_init(|| Mutex::new(HashSet::new()))
}

enum PolicyValue {
    Dword(u32),
    Sz(&'static str),
    Binary(&'static [u8]),
    EmptyMultiSz,
}

fn lookup_windows_policy(name: &str) -> Option<PolicyValue> {
    match name.to_ascii_lowercase().as_str() {
        "kernel-mui-number-allowed" => Some(PolicyValue::Dword(1)),
        "kernel-mui-language-allowed" => Some(PolicyValue::Sz("")),
        "kernel-mui-language-disallowed" => Some(PolicyValue::Sz("")),
        "kernel-mui-language-sku" => Some(PolicyValue::Sz("en-US")),
        "kernel-maxphysicalpage" => Some(PolicyValue::Dword(0x1000_0000)),
        "kernel-registeredprocessors" => {
            Some(PolicyValue::Dword(crate::process::num_cpus().max(1) as u32))
        }
        "kernel-productinfo" => Some(PolicyValue::Dword(48)), // PRODUCT_PROFESSIONAL
        "kernel-onecore-devicefamilyid" => Some(PolicyValue::Dword(3)), // DEVICEFAMILYINFOENUM_DESKTOP
        "kernel-licensing-edition" => Some(PolicyValue::Sz("Professional")),
        "security-spp-genuinelocalstatus" => Some(PolicyValue::Dword(1)),
        "security-spp-genuine-local-status" => Some(PolicyValue::Dword(1)),
        "microsoft-windows-core-allowdesktop" => Some(PolicyValue::Dword(1)),
        "microsoft-windows-core-maxusersessions" => Some(PolicyValue::Dword(1)),
        "microsoft-windows-core-allowdirectx" => Some(PolicyValue::Dword(1)),
        "shell-inboxgames-freecell-enablegame" => Some(PolicyValue::Dword(1)),
        "kernel-expirationdate" => Some(PolicyValue::Binary(&[0u8; 8])),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SLOpen(phSLC: *mut HANDLE) -> HRESULT {
    if !queries::outputs(&[(phSLC as usize, std::mem::size_of::<HANDLE>())]) {
        return E_INVALIDARG;
    }
    let id = NEXT_HSLC.fetch_add(4, Ordering::Relaxed);
    slc_handles().lock().unwrap_or_else(|e| e.into_inner()).insert(id);
    std::ptr::write_unaligned(phSLC, id as HANDLE);
    S_OK
}

pub unsafe extern "win64" fn SLClose(hSLC: HANDLE) -> HRESULT {
    if hSLC.is_null() {
        return E_INVALIDARG;
    }
    if slc_handles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(hSLC as usize))
    {
        S_OK
    } else {
        E_INVALIDARG
    }
}

pub unsafe extern "win64" fn SLGetWindowsInformation(
    pwszValueName: LPCWSTR,
    peDataType: *mut u32,
    pcbValue: *mut u32,
    ppbValue: *mut *mut u8,
) -> HRESULT {
    let output = queries::Output {
        kind: peDataType,
        bytes: pcbValue,
        value: ppbValue,
    };
    if !output.valid() {
        return E_INVALIDARG;
    }
    let Some(name) = queries::name(pwszValueName) else { return E_INVALIDARG };
    if name.is_empty() {
        return SL_E_RIGHT_NOT_GRANTED;
    }
    let Some(val) = lookup_windows_policy(&name) else {
        return SL_E_VALUE_NOT_FOUND;
    };

    output.write(val)
}

pub unsafe extern "win64" fn SLGetWindowsInformationDWORD(
    pwszValueName: LPCWSTR,
    pdwValue: *mut u32,
) -> HRESULT {
    if !queries::outputs(&[(pdwValue as usize, 4)]) {
        return E_INVALIDARG;
    }
    let Some(name) = queries::name(pwszValueName) else { return E_INVALIDARG };
    if name.is_empty() {
        return SL_E_RIGHT_NOT_GRANTED;
    }
    match lookup_windows_policy(&name) {
        None => SL_E_VALUE_NOT_FOUND,
        Some(PolicyValue::Dword(v)) => {
            std::ptr::write_unaligned(pdwValue, v);
            S_OK
        }
        Some(_) => SL_E_DATATYPE_MISMATCHED,
    }
}

pub unsafe extern "win64" fn SLIsWindowsGenuineLocal(
    pAppId: *const GUID,
    pGenuineState: *mut u32,
    _pUIOptions: *mut c_void,
) -> HRESULT {
    if pAppId.is_null() || pGenuineState.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pGenuineState, SL_GEN_STATE_IS_GENUINE);
    S_OK
}

pub unsafe extern "win64" fn SLGetLicensingStatusInformation(
    hSLC: HANDLE,
    _pAppID: *const GUID,
    pProductSkuId: *const GUID,
    _pwszRightName: LPCWSTR,
    pnStatusCount: *mut u32,
    ppLicensingStatus: *mut *mut SL_LICENSING_STATUS,
) -> HRESULT {
    if hSLC.is_null() || pnStatusCount.is_null() || ppLicensingStatus.is_null() {
        return E_INVALIDARG;
    }
    let valid = slc_handles()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&(hSLC as usize));
    if !valid {
        return E_INVALIDARG;
    }

    let sku = if pProductSkuId.is_null() {
        WINDOWS_DESKTOP_SKU_ID
    } else {
        std::ptr::read_unaligned(pProductSkuId)
    };
    let mem = crate::kernel32::memory::LocalAlloc(
        LMEM_ZEROINIT,
        std::mem::size_of::<SL_LICENSING_STATUS>(),
    ) as *mut SL_LICENSING_STATUS;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(
        mem,
        SL_LICENSING_STATUS {
            SkuId: sku,
            eStatus: SL_LICENSING_STATUS_LICENSED,
            dwGraceTime: 0,
            dwTotalGraceDays: 0,
            hrReason: S_OK,
            qwValidityExpiration: 0,
        },
    );
    std::ptr::write_unaligned(pnStatusCount, 1);
    std::ptr::write_unaligned(ppLicensingStatus, mem);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_wide, to_wide_z};

    #[test]
    fn exports_present_in_slc_table() {
        for sym in [
            "SLGetWindowsInformation",
            "SLGetWindowsInformationDWORD",
            "SLIsWindowsGenuineLocal",
            "SLOpen",
            "SLClose",
            "SLGetLicensingStatusInformation",
            "SLGetPolicyInformation",
            "SLGetPolicyInformationDWORD",
            "SLPersistApplicationPolicies",
        ] {
            assert!(crate::lookup("slc.dll", sym).is_some(), "missing slc.dll!{sym}");
        }
    }

    #[test]
    fn windows_information_dword_and_generic_match_wine_tests() {
        unsafe {
            let mut val: u32 = 0xDEAD_BEEF;
            let nonexistent = to_wide_z("Nonexistent-License-Value");
            let empty = to_wide_z("");
            let mui_lang = to_wide_z("Kernel-MUI-Language-Allowed");
            let mui_num = to_wide_z("Kernel-MUI-Number-Allowed");

            assert_eq!(SLGetWindowsInformationDWORD(nonexistent.as_ptr(), std::ptr::null_mut()), E_INVALIDARG);
            assert_eq!(SLGetWindowsInformationDWORD(std::ptr::null(), &mut val), E_INVALIDARG);

            assert_eq!(SLGetWindowsInformationDWORD(nonexistent.as_ptr(), &mut val), SL_E_VALUE_NOT_FOUND);
            assert_eq!(val, 0xDEAD_BEEF);

            assert_eq!(SLGetWindowsInformationDWORD(empty.as_ptr(), &mut val), SL_E_RIGHT_NOT_GRANTED);
            assert_eq!(val, 0xDEAD_BEEF);

            assert_eq!(SLGetWindowsInformationDWORD(mui_lang.as_ptr(), &mut val), SL_E_DATATYPE_MISMATCHED);
            assert_eq!(val, 0xDEAD_BEEF);

            assert_eq!(SLGetWindowsInformationDWORD(mui_num.as_ptr(), &mut val), S_OK);
            assert_eq!(val, 1);

            // Generic SLGetWindowsInformation allocates via LocalAlloc
            let mut ty = 0u32;
            let mut cb = 0u32;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            let sku_lang = to_wide_z("Kernel-MUI-Language-SKU");
            assert_eq!(SLGetWindowsInformation(sku_lang.as_ptr(), &mut ty, &mut cb, &mut ptr), S_OK);
            assert_eq!(ty, SL_DATA_SZ);
            assert_eq!(from_wide(ptr as LPCWSTR), "en-US");
            assert_eq!(cb, 12); // "en-US\0" in UTF-16
            assert!(crate::kernel32::memory::LocalFree(ptr as LPVOID).is_null());
        }
    }

    #[test]
    fn open_close_genuine_and_licensing_status() {
        unsafe {
            assert_eq!(SLOpen(std::ptr::null_mut()), E_INVALIDARG);
            let mut h: HANDLE = std::ptr::null_mut();
            assert_eq!(SLOpen(&mut h), S_OK);
            assert!(!h.is_null());

            // Licensing status
            let mut count = 0u32;
            let mut statuses: *mut SL_LICENSING_STATUS = std::ptr::null_mut();
            assert_eq!(
                SLGetLicensingStatusInformation(
                    h,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    &mut count,
                    &mut statuses
                ),
                S_OK
            );
            assert_eq!(count, 1);
            assert!(!statuses.is_null());
            let st = std::ptr::read_unaligned(statuses);
            assert_eq!(st.eStatus, SL_LICENSING_STATUS_LICENSED);
            assert_eq!(st.hrReason, S_OK);
            assert!(crate::kernel32::memory::LocalFree(statuses as LPVOID).is_null());

            // Genuine local check
            let mut genuine = 99u32;
            assert_eq!(SLIsWindowsGenuineLocal(std::ptr::null(), &mut genuine, std::ptr::null_mut()), E_INVALIDARG);
            assert_eq!(SLIsWindowsGenuineLocal(&WINDOWS_DESKTOP_SKU_ID, &mut genuine, std::ptr::null_mut()), S_OK);
            assert_eq!(genuine, SL_GEN_STATE_IS_GENUINE);

            // Close + double close + query on closed handle
            assert_eq!(SLClose(h), S_OK);
            assert_eq!(SLClose(h), E_INVALIDARG);
            assert_eq!(
                SLGetLicensingStatusInformation(
                    h,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    &mut count,
                    &mut statuses
                ),
                E_INVALIDARG
            );
        }
    }
}
