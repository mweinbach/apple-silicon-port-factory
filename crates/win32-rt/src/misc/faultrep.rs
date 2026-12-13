//! faultrep.dll: legacy Windows Error Reporting and guest application exclusions.
//!
//! Adapted from Wine 12.0-rc2 dlls/faultrep/faultrep.c, Copyright 2007
//! Peter Dons Tychsen, and tests/faultrep.c, Copyright 2010 Detlef Riekenberg.
//! LGPL-2.1-or-later.
//!
//! No Dr. Watson / WER client exists on macOS; `ReportFault` logs the fault
//! record and honestly returns `frrvErrNoDW` (4) per `errorrep.h`.

use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegSetValueExW};
use crate::strings::{from_ansi, from_wide, to_wide_z};
use crate::teb::set_last_error;
use crate::types::err::{ERROR_INVALID_PARAMETER, ERROR_SUCCESS};
use crate::types::{BOOL, FALSE, HANDLE, LPCSTR, LPCWSTR, TRUE};
use std::ffi::c_void;
use std::ptr::null_mut;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// The legacy PCHealth list is separate from wer.dll's ExcludedApplications.
// These writes use the runtime's virtual registry. There is no host WER service.
const EXCLUSION_LIST: &str = r"Software\Microsoft\PCHealth\ErrorReporting\ExclusionList";
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const REG_DWORD: u32 = 4;
const KEY_SET_VALUE: u32 = 2;

unsafe fn add_exclusion(path: &str) -> BOOL {
    let name = path.rsplit('\\').next().unwrap_or_default();
    if name.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let mut key = null_mut();
    let status = RegCreateKeyExW(
        HKLM,
        to_wide_z(EXCLUSION_LIST).as_ptr(),
        0,
        null_mut(),
        0,
        KEY_SET_VALUE,
        null_mut(),
        &mut key,
        null_mut(),
    );
    if status != ERROR_SUCCESS {
        set_last_error(status);
        return FALSE;
    }
    let status = RegSetValueExW(key, to_wide_z(name).as_ptr(), 0, REG_DWORD, 1u32.to_le_bytes().as_ptr(), 4);
    RegCloseKey(key);
    if status != ERROR_SUCCESS {
        set_last_error(status);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn AddERExcludedApplicationW(name: LPCWSTR) -> BOOL {
    add_exclusion(&from_wide(name))
}

pub unsafe extern "win64" fn AddERExcludedApplicationA(name: LPCSTR) -> BOOL {
    // The runtime ACP is UTF-8, the same encoding used by from_ansi.
    add_exclusion(&from_ansi(name))
}

/// `EFaultRepRetVal::frrvErrNoDW` — error reporting client could not be launched.
pub const FRRV_ERR_NO_DW: u32 = 4;

pub unsafe extern "win64" fn ReportFault(pep: *const c_void, dw_opt: u32) -> u32 {
    let exc_code = if !pep.is_null() {
        let rec = std::ptr::read_unaligned(pep as *const *const u32);
        if !rec.is_null() {
            Some(std::ptr::read_unaligned(rec))
        } else {
            None
        }
    } else {
        None
    };
    log::warn!(
        "faultrep!ReportFault(pep={pep:p}, opt={dw_opt:#x}, code={exc_code:#x?}) -> frrvErrNoDW ({FRRV_ERR_NO_DW})"
    );
    FRRV_ERR_NO_DW
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusions_validate_and_share_the_legacy_registry_value() {
        use crate::advapi32::{RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW};
        use crate::teb::last_error;

        unsafe {
            for symbol in ["AddERExcludedApplicationA", "AddERExcludedApplicationW"] {
                assert!(crate::lookup("faultrep.dll", symbol).is_some());
            }
            for name in [std::ptr::null(), b"\0".as_ptr(), b"C:\\folder\\\0".as_ptr()] {
                set_last_error(0xdeadbeef);
                assert_eq!(AddERExcludedApplicationA(name), FALSE);
                assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            }
            assert_eq!(AddERExcludedApplicationW(std::ptr::null()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // No corresponding file needs to exist. A and W must name the same
            // value despite different directories and a misaligned UTF-16 input.
            let name = to_wide_z("faultrep_é_test.exe");
            let mut raw = vec![0u8];
            for ch in to_wide_z(r"C:\nonexistent\faultrep_é_test.exe") {
                raw.extend(ch.to_le_bytes());
            }
            assert_eq!(AddERExcludedApplicationW(raw.as_ptr().add(1).cast()), TRUE);
            let mut key = null_mut();
            assert_eq!(
                RegOpenKeyExW(HKLM, to_wide_z(EXCLUSION_LIST).as_ptr(), 0, 3, &mut key),
                ERROR_SUCCESS
            );
            let check_value = || {
                let (mut ty, mut value, mut bytes) = (0u32, [0u8; 4], 4u32);
                assert_eq!(
                    RegQueryValueExW(key, name.as_ptr(), null_mut(), &mut ty, value.as_mut_ptr(), &mut bytes),
                    ERROR_SUCCESS
                );
                assert_eq!((ty, value, bytes), (REG_DWORD, 1u32.to_le_bytes(), 4));
            };
            check_value();
            let ansi = "D:\\other\\faultrep_é_test.exe\0";
            assert_eq!(AddERExcludedApplicationA(ansi.as_ptr()), TRUE);
            check_value();
            assert_eq!(RegDeleteValueW(key, name.as_ptr()), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(key), ERROR_SUCCESS);
        }
    }

    #[test]
    fn report_fault_returns_documented_no_dw_status() {
        unsafe {
            assert_eq!(ReportFault(std::ptr::null(), 0), FRRV_ERR_NO_DW);
            let rec_code: u32 = 0xC000_0005;
            let ep = [&rec_code as *const u32 as *const c_void, std::ptr::null()];
            assert_eq!(ReportFault(ep.as_ptr().cast(), 0), FRRV_ERR_NO_DW);
            assert!(crate::lookup("faultrep.dll", "ReportFault").is_some());
        }
    }
}
