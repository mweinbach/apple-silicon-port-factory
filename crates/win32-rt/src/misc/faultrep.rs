//! faultrep.dll: legacy Windows Error Reporting and guest application exclusions.
//!
//! Adapted from Wine 12.0-rc2 dlls/faultrep/faultrep.c, Copyright 2007
//! Peter Dons Tychsen, and tests/faultrep.c, Copyright 2010 Detlef Riekenberg.
//! LGPL-2.1-or-later.
//!
//! No Dr. Watson / WER client exists on macOS; `ReportFault` logs the fault
//! record and honestly returns `frrvErrNoDW` (4) per `errorrep.h`.

use crate::advapi32::{RegCloseKey, RegCreateKeyExW, RegSetValueExW};
use crate::kernel32::file::{CreateFileW, DeleteFileW};
use crate::kernel32::memory::read_terminated_text;
use crate::kernel32::process::{GetCurrentProcess, GetCurrentProcessId};
use crate::kernel32::threads::CloseHandle;
use crate::misc::dbghelp::MiniDumpWriteDump;
use crate::strings::{from_ansi, from_wide, to_wide_z};
use crate::teb::{last_error, set_last_error};
use crate::types::err::{
    ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, ERROR_SUCCESS,
};
use crate::types::{BOOL, DWORD, FALSE, HANDLE, INVALID_HANDLE_VALUE, LPCSTR, LPCWSTR, TRUE};
use std::ffi::c_void;
use std::ptr::null_mut;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];
mod queue271;
// @exports ReportHang
pub use queue271::ReportHang;
mod local460;
// @exports ReportFaultToQueue ReportEREvent
pub use local460::{ReportEREvent, ReportFaultToQueue};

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

// Legacy Windows XP / Server 2003 `faultrep.dll` minidump wrapper:
// `BOOL WINAPI CreateMinidumpW(DWORD dwProcessId, LPCWSTR lpFileName, struct tagSMDumpOptions *pDumpOptions)`
// (`CreateMinidumpW@12`; public research by Osanda Malith Jayathissa).
// Writes a real Windows `MDMP` dump for the current guest process via `dbghelp!MiniDumpWriteDump`.
// Non-NULL `pDumpOptions` is rejected with `ERROR_NOT_SUPPORTED` because `tagSMDumpOptions` layout
// is undocumented, and foreign PIDs are rejected with `ERROR_ACCESS_DENIED` to prevent host exposure.
pub unsafe extern "win64" fn CreateMinidumpW(
    dw_process_id: DWORD,
    lp_file_name: LPCWSTR,
    p_dump_options: *const c_void,
) -> BOOL {
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_ALWAYS: u32 = 2;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
    const MAX_PATH_UNITS: usize = 32_768;

    if lp_file_name.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let path = match read_terminated_text(lp_file_name as usize, true, MAX_PATH_UNITS) {
        Ok(s) => s,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    if path.is_empty() || crate::path::device_name(&path).is_some() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !p_dump_options.is_null() {
        set_last_error(ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    if dw_process_id == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if dw_process_id != GetCurrentProcessId() {
        set_last_error(ERROR_ACCESS_DENIED);
        return FALSE;
    }

    let wide_path = to_wide_z(&path);
    let h_file = CreateFileW(
        wide_path.as_ptr(),
        GENERIC_WRITE,
        0,
        null_mut(),
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        null_mut(),
    );
    if h_file == INVALID_HANDLE_VALUE {
        return FALSE;
    }

    // `dbghelp::MiniDumpWriteDump` supports `MiniDumpNormal` (0) and `MiniDumpFilterModulePaths`.
    let ok = MiniDumpWriteDump(
        GetCurrentProcess(),
        dw_process_id,
        h_file,
        0,
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
    );
    let err = if ok == FALSE { last_error() } else { ERROR_SUCCESS };
    CloseHandle(h_file);
    if ok == FALSE {
        let _ = DeleteFileW(wide_path.as_ptr());
        set_last_error(err);
        return FALSE;
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusions_validate_and_share_the_legacy_registry_value() {
        use crate::advapi32::{RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW};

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

    #[test]
    fn create_minidump_writes_mdmp_and_validates_inputs() {
        unsafe {
            assert!(!crate::is_wine_stub(crate::lookup("faultrep.dll", "CreateMinidumpW").unwrap()));

            let pid = GetCurrentProcessId();
            let mount = crate::path::tests::temp_mount("Q:\\");

            // Invalid/unsupported inputs
            assert_eq!(CreateMinidumpW(pid, std::ptr::null(), std::ptr::null()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(CreateMinidumpW(pid, to_wide_z("CON").as_ptr(), std::ptr::null()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            let path = to_wide_z(r"Q:\dump_w.dmp");
            let dummy_opts = [0u8; 16];
            assert_eq!(
                CreateMinidumpW(pid, path.as_ptr(), dummy_opts.as_ptr().cast()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_NOT_SUPPORTED);

            assert_eq!(CreateMinidumpW(0, path.as_ptr(), std::ptr::null()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            assert_eq!(
                CreateMinidumpW(pid.wrapping_add(1), path.as_ptr(), std::ptr::null()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_ACCESS_DENIED);

            // Positive Wide dump with 1-byte misaligned UTF-16 guest path
            let mut raw_w = vec![0xAAu8];
            for ch in path {
                raw_w.extend_from_slice(&ch.to_le_bytes());
            }
            assert_eq!(
                CreateMinidumpW(pid, raw_w.as_ptr().add(1).cast(), std::ptr::null()),
                TRUE
            );
            let data_w = std::fs::read(mount.root.join("dump_w.dmp")).unwrap();
            assert!(data_w.len() >= 32);
            assert_eq!(&data_w[0..4], b"MDMP");
            assert_eq!(u16::from_le_bytes([data_w[4], data_w[5]]), 0xA793);

        }
    }
}
