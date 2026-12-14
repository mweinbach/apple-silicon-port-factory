//! Retail Windows x64 `odbc32.dll` guest-local implementations replacing
//! reassessed Wine 12 stub rows in `db/wine12_exports.tsv`.
//!
//! # Reassessment of remaining `odbc32.dll` Wine 12 stub rows (`db/wine12_exports.tsv`, 16 rows)
//! Verified via read-only `xcrun llvm-objdump -p -d --no-show-raw-insn` against the
//! SHA-verified Microsoft x64 `odbc32.dll` reference binary
//! (`sha256: 21ae45c7309de6a03122a36afd4798c4274c738e1c9d3ab6671ef97ee1abb5d2`,
//! ImageBase `0x180000000`):
//!
//! - **Implemented (7 exports — genuine guest-local subsets backed by existing `odbc32` & guest providers)**:
//!   - `CursorLibTransact` (retail ord `#85`, Wine ord `#85`, RVA `0x48530`):
//!     `SQLRETURN WINAPI CursorLibTransact(SQLHENV henv, SQLHDBC hdbc, SQLUSMALLINT fType)`.
//!     Invokes the shared transaction path (`0x180048698`) with `fromCursorLib = 1`
//!     (vs `0` for `SQLTransact` at `0x180049d00`). Validates `henv` (when non-NULL)
//!     as `SQL_HANDLE_ENV`, requires a valid `SQL_HANDLE_DBC` `hdbc`, and commits or
//!     rolls back the connection via `SQLEndTran(SQL_HANDLE_DBC, hdbc, fType)`.
//!   - `ODBCInternalConnectW` (retail ord `#90`, Wine named-only `-`, RVA `0x2f5e0`):
//!     `SQLRETURN WINAPI ODBCInternalConnectW(SQLHDBC, SQLHWND, SQLWCHAR*, SQLSMALLINT, SQLWCHAR*, SQLSMALLINT, SQLSMALLINT*, SQLUSMALLINT, SQLUSMALLINT fOption)`.
//!     Accepts `fOption` in `{0, 1}` and delegates to `SQLDriverConnectW` (`0x180004a40`);
//!     rejects any other `fOption` with `SQL_ERROR` (`-1`). Remains named-only in
//!     `ORDINALS` because Wine 12 assigns ordinal `#90` to `ODBCSharedVSFlag`.
//!   - `ODBCQualifyFileDSNW` (retail ord `#301`, Wine ord `#301`, RVA `0x608a0`):
//!     `SQLRETURN WINAPI ODBCQualifyFileDSNW(LPWSTR szFileDSN)`.
//!     Thunks to `0x180023ee4(NULL, szFileDSN, MAX_PATH /* 260 */)`: appends `".dsn"`
//!     (case-insensitive check) if missing (failing `SQL_ERROR` if `len >= 256`); if
//!     no drive prefix or directory separator is present, resolves the default File DSN
//!     directory (`0x18002443c`) via guest `HKCU` then `HKLM`
//!     `SOFTWARE\ODBC\ODBC.INI\ODBC File DSN\DefaultDSNDir` (creating missing
//!     directories via guest `CreateDirectoryW`), then guest
//!     `SHGetSpecialFolderPathW(CSIDL_PERSONAL)`, then guest
//!     `HKLM\Software\Microsoft\Windows\CurrentVersion\CommonFilesDir` (fallback
//!     `GetSystemDirectoryW`) + `\ODBC\Data Sources`, and prepends it within `MAX_PATH`.
//!   - `PostComponentError` (retail ord `#92`, Wine named-only `-`, RVA `0x3b300`):
//!     `void WINAPI PostComponentError(const PostComponentErrorParams *params)`.
//!     Reads the verified 64-byte (`0x40`) descriptor (`0x1800608b8`, `0x18001e911`):
//!     `cbSize` (`+0x00`), `hHandle` (`+0x08`), `szSqlState` (`+0x10`), `fNativeError`
//!     (`+0x18`), `szErrorMsg` (`+0x20`), `idComponent` (`+0x28`), `wFlags` (`+0x2a`),
//!     `fUnicode` (`+0x2c`), `rowNumber` (`+0x30`), `colNumber` (`+0x38`), and appends
//!     a `DiagRecord` to the target handle's diagnostic queue.
//!   - `SearchStatusCode` (retail ord `#97`, Wine named-only `-`, RVA `0x3cea0`):
//!     `BOOL WINAPI SearchStatusCode(SQLHANDLE handle, LPCWSTR szSqlState)`.
//!     Walks the handle's diagnostic queue and performs a case-insensitive UTF-16
//!     SQLSTATE comparison (`_wcsicmp` at `0x18003cf2a`), returning `TRUE`/`FALSE`.
//!   - `VFreeErrors` (retail ord `#98`, Wine named-only `-`, RVA `0x3d450`):
//!     `void WINAPI VFreeErrors(SQLHANDLE handle)`.
//!     Frees and clears all queued diagnostic records on `handle`.
//!   - `ValidateErrorQueue` (retail ord `#100`, Wine named-only `-`, RVA `0x3d500`):
//!     `BOOL WINAPI ValidateErrorQueue(SQLHANDLE handle, BOOL (WINAPI *pfnValidate)(LPCWSTR))`.
//!     Invokes `pfnValidate` with each queued record's UTF-16 SQLSTATE, short-circuiting
//!     with `FALSE` if any callback returns `0` and returning `TRUE` otherwise.
//!
//! - **Withheld (8 exports remain Wine exception thunks)**:
//!   - `ODBCSharedPerfMon` (Wine `#89`) and `ODBCSharedVSFlag` (Wine `#90`): absent from
//!     retail x64 `odbc32.dll` (retail `#89`/`#90` are `LockHandle`/`ODBCInternalConnectW`);
//!     unverified legacy MDAC ABI.
//!   - `CursorLibLockDbc` (`#81`, RVA `0x28330`), `CursorLibLockDesc` (`#82`, RVA `0x28380`),
//!     `CursorLibLockStmt` (`#83`, RVA `0x283d0`): private `odbccr32.dll` cursor-library
//!     driver-wrapper pointer-swap routines (`+0xb0`, `+0x20..0x3f`, `+0xc8` bit `0x20`);
//!     no guest `odbccr32.dll` cursor-library wrapper exists.
//!   - `VRetrieveDriverErrorsRowCol` (retail `#99`, RVA `0xb010`): calls private external
//!     ODBC driver vtable slot `pDrv->pfnSQLGetDiagFieldW` (`+0x218`); guest `odbc32` uses
//!     the built-in `SQLite3 ODBC Driver` with direct diagnostic queue insertion.
//!
//! # Scope and limits
//! - Strictly guest-local: uses only guest registry (`RegGetValueW`, preserving ACLs),
//!   guest VFS (`GetFileAttributesW`, `CreateDirectoryW`), guest `SHGetSpecialFolderPathW`,
//!   guest `GetSystemDirectoryW`, and the live `odbc32` handle/diagnostic table.
//! - Performs no host identity, host policy, network, or hardware access.
//! - `ODBCInternalConnectW(..., fOption = 1)` performs a direct non-pooled driver connect
//!   matching the non-pooled guest ODBC driver manager.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null_mut, read_unaligned, write_unaligned};

use crate::advapi32::RegGetValueW;
use crate::kernel32::file::{
    CreateDirectoryW, GetFileAttributesW, FILE_ATTRIBUTE_DIRECTORY, INVALID_FILE_ATTRIBUTES,
};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes, read_terminated_text};
use crate::kernel32::sysinfo::GetSystemDirectoryW;
use crate::misc::shell32::SHGetSpecialFolderPathW;
use crate::strings::to_wide_z;
use crate::types::err::ERROR_SUCCESS;
use crate::types::{BOOL, FALSE, HANDLE, LPCWSTR, LPWSTR, TRUE};

use super::{
    odbc_state, DiagRecord, SQLDriverConnectW, SQLEndTran, SQLHANDLE, SQLINTEGER, SQLLEN,
    SQLRETURN, SQLSMALLINT, SQLUSMALLINT, SQL_ERROR, SQL_HANDLE_DBC, SQL_HANDLE_ENV,
    SQL_INVALID_HANDLE, SQL_SUCCESS,
};

const MAX_PATH_CHARS: usize = 260;
const MAX_STEM_BEFORE_DSN: usize = 256; // retail 0x180023f44 (`cmpq $0x100, %rbx`)
const MAX_SQLSTATE_SCAN: usize = 64;
const MAX_ERROR_MSG_SCAN: usize = 4096;

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const RRF_RT_REG_SZ: u32 = 0x0000_0002;
const CSIDL_PERSONAL: i32 = 5;

const ODBC_FILE_DSN_REG_SUBKEY: &str = r"SOFTWARE\ODBC\ODBC.INI\ODBC File DSN";
const DEFAULT_DSN_DIR_VALUE: &str = "DefaultDSNDir";
const CURRENT_VERSION_REG_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion";
const COMMON_FILES_DIR_VALUE: &str = "CommonFilesDir";
const ODBC_DATA_SOURCES_SUFFIX: &str = r"\ODBC\Data Sources";

/// Verified 64-byte (`0x40`) retail `odbc32.dll!PostComponentError` parameter block
/// (observed at `0x1800608b8`, `0x18001e911`, and `0x18003b300`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PostComponentErrorParams {
    pub cb_size: u32,
    pub _pad0: u32,
    pub handle: SQLHANDLE,
    pub sql_state: *const c_void,
    pub native_error: SQLINTEGER,
    pub _pad1: u32,
    pub error_msg: *const c_void,
    pub component_id: u16,
    pub flags: u16,
    pub unicode: u32,
    pub row_number: SQLLEN,
    pub col_number: SQLINTEGER,
    pub _pad2: u32,
}

const _: () = assert!(size_of::<PostComponentErrorParams>() == 0x40);
const _: () = assert!(std::mem::offset_of!(PostComponentErrorParams, cb_size) == 0x00);
const _: () = assert!(std::mem::offset_of!(PostComponentErrorParams, handle) == 0x08);
const _: () = assert!(std::mem::offset_of!(PostComponentErrorParams, sql_state) == 0x10);
const _: () = assert!(std::mem::offset_of!(PostComponentErrorParams, native_error) == 0x18);
const _: () = assert!(std::mem::offset_of!(PostComponentErrorParams, error_msg) == 0x20);
const _: () = assert!(std::mem::offset_of!(PostComponentErrorParams, component_id) == 0x28);
const _: () = assert!(std::mem::offset_of!(PostComponentErrorParams, flags) == 0x2a);
const _: () = assert!(std::mem::offset_of!(PostComponentErrorParams, unicode) == 0x2c);
const _: () = assert!(std::mem::offset_of!(PostComponentErrorParams, row_number) == 0x30);
const _: () = assert!(std::mem::offset_of!(PostComponentErrorParams, col_number) == 0x38);

fn ends_with_dsn_ci(units: &[u16]) -> bool {
    if units.len() < 4 {
        return false;
    }
    let tail = &units[units.len() - 4..];
    tail[0] == b'.' as u16
        && tail[1] < 128
        && (tail[1] as u8).eq_ignore_ascii_case(&b'd')
        && tail[2] < 128
        && (tail[2] as u8).eq_ignore_ascii_case(&b's')
        && tail[3] < 128
        && (tail[3] as u8).eq_ignore_ascii_case(&b'n')
}

fn has_drive_or_dir(units: &[u16]) -> bool {
    let has_drive = units.len() >= 2 && units[1] == b':' as u16;
    let has_sep = units.iter().any(|&c| c == b'\\' as u16 || c == b'/' as u16);
    has_drive || has_sep
}

unsafe fn read_reg_wide_string(root: HANDLE, subkey: &str, value_name: &str) -> Option<Vec<u16>> {
    let sub_w = to_wide_z(subkey);
    let val_w = to_wide_z(value_name);
    let mut buf = [0u16; MAX_PATH_CHARS];
    let mut cb = (buf.len() * size_of::<u16>()) as u32;
    let mut ty = 0u32;
    let rc = RegGetValueW(
        root,
        sub_w.as_ptr(),
        val_w.as_ptr(),
        RRF_RT_REG_SZ,
        &mut ty,
        buf.as_mut_ptr().cast(),
        &mut cb,
    );
    if rc != ERROR_SUCCESS {
        return None;
    }
    let units = ((cb as usize) / 2).min(buf.len());
    let len = buf[..units].iter().position(|&c| c == 0).unwrap_or(units);
    if len == 0 {
        return None;
    }
    Some(buf[..len].to_vec())
}

unsafe fn guest_path_exists(path: &[u16]) -> bool {
    let mut z = Vec::with_capacity(path.len() + 1);
    z.extend_from_slice(path);
    z.push(0);
    GetFileAttributesW(z.as_ptr()) != INVALID_FILE_ATTRIBUTES
}

unsafe fn guest_dir_exists(path: &[u16]) -> bool {
    let mut z = Vec::with_capacity(path.len() + 1);
    z.extend_from_slice(path);
    z.push(0);
    let attrs = GetFileAttributesW(z.as_ptr());
    attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0
}

/// Progressive directory creation matching retail helper `0x180026928`.
unsafe fn ensure_guest_dir(path: &[u16]) -> bool {
    if path.is_empty() || path.len() > MAX_PATH_CHARS {
        return false;
    }
    if guest_path_exists(path) {
        return true;
    }

    let mut start = 0usize;
    if path.len() >= 2 && path[1] == b':' as u16 {
        start = if matches!(path.get(2).copied(), Some(c) if c == b'\\' as u16 || c == b'/' as u16)
        {
            3
        } else {
            2
        };
    } else if path.starts_with(&[b'\\' as u16, b'\\' as u16]) {
        let mut slashes = 0usize;
        for (i, &c) in path.iter().enumerate() {
            if c == b'\\' as u16 || c == b'/' as u16 {
                slashes += 1;
                if slashes == 4 {
                    start = i + 1;
                    break;
                }
            }
        }
        if slashes < 4 {
            return false;
        }
    }

    let mut created_any = false;
    for i in start..=path.len() {
        let is_sep = i == path.len() || path[i] == b'\\' as u16 || path[i] == b'/' as u16;
        if is_sep && i > start {
            let prefix = &path[..i];
            if !guest_dir_exists(prefix) {
                let mut z = Vec::with_capacity(prefix.len() + 1);
                z.extend_from_slice(prefix);
                z.push(0);
                if CreateDirectoryW(z.as_ptr(), null_mut()) != FALSE {
                    created_any = true;
                }
            }
        }
    }
    created_any || guest_dir_exists(path)
}

unsafe fn query_common_files_or_system_dir() -> Vec<u16> {
    if let Some(dir) = read_reg_wide_string(
        HKEY_LOCAL_MACHINE,
        CURRENT_VERSION_REG_SUBKEY,
        COMMON_FILES_DIR_VALUE,
    ) {
        return dir;
    }
    let mut sys = [0u16; MAX_PATH_CHARS];
    let n = GetSystemDirectoryW(sys.as_mut_ptr(), MAX_PATH_CHARS as u32) as usize;
    let len = n.min(sys.len());
    sys[..len].to_vec()
}

/// Resolve the default File DSN directory following retail `0x18002443c`:
/// 1. `HKCU\SOFTWARE\ODBC\ODBC.INI\ODBC File DSN\DefaultDSNDir` (creating if needed)
/// 2. `HKLM\SOFTWARE\ODBC\ODBC.INI\ODBC File DSN\DefaultDSNDir` (creating if needed)
/// 3. `SHGetSpecialFolderPathW(NULL, buf, CSIDL_PERSONAL, FALSE)`
/// 4. `CommonFilesDir` (fallback `GetSystemDirectoryW`) + `\ODBC\Data Sources`
unsafe fn resolve_default_file_dsn_dir() -> Vec<u16> {
    if let Some(dir) = read_reg_wide_string(
        HKEY_CURRENT_USER,
        ODBC_FILE_DSN_REG_SUBKEY,
        DEFAULT_DSN_DIR_VALUE,
    ) {
        if guest_path_exists(&dir) || ensure_guest_dir(&dir) {
            return dir;
        }
    }

    let mut hklm_present = false;
    if let Some(dir) = read_reg_wide_string(
        HKEY_LOCAL_MACHINE,
        ODBC_FILE_DSN_REG_SUBKEY,
        DEFAULT_DSN_DIR_VALUE,
    ) {
        hklm_present = true;
        if guest_path_exists(&dir) || ensure_guest_dir(&dir) {
            return dir;
        }
    }

    let mut personal = [0u16; MAX_PATH_CHARS];
    if SHGetSpecialFolderPathW(null_mut(), personal.as_mut_ptr(), CSIDL_PERSONAL, FALSE) != FALSE {
        let len = personal
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(personal.len());
        if len > 0 {
            return personal[..len].to_vec();
        }
    }

    if hklm_present {
        return Vec::new();
    }

    let base = query_common_files_or_system_dir();
    let suffix: Vec<u16> = ODBC_DATA_SOURCES_SUFFIX.encode_utf16().collect();
    if base.len() + suffix.len() < MAX_PATH_CHARS {
        let mut candidate = Vec::with_capacity(base.len() + suffix.len());
        candidate.extend_from_slice(&base);
        candidate.extend_from_slice(&suffix);
        if guest_path_exists(&candidate) || ensure_guest_dir(&candidate) {
            return candidate;
        }
    }
    base
}

unsafe fn write_wide_units_unaligned(dst: LPWSTR, units: &[u16]) -> bool {
    let Some(byte_len) = units.len().checked_add(1).and_then(|n| n.checked_mul(2)) else {
        return false;
    };
    if inaccessible(dst as usize, byte_len, true).is_some() {
        return false;
    }
    for (i, &unit) in units.iter().enumerate() {
        write_unaligned(dst.add(i), unit);
    }
    write_unaligned(dst.add(units.len()), 0);
    true
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs (re-exported via misc/odbc32.rs `// @exports`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CursorLibTransact(
    henv: SQLHANDLE,
    hdbc: SQLHANDLE,
    completion_type: SQLUSMALLINT,
) -> SQLRETURN {
    if hdbc.is_null() {
        return SQL_INVALID_HANDLE;
    }
    if !henv.is_null() {
        let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let env_valid = st
            .handles
            .get(&(henv as usize))
            .is_some_and(|h| h.handle_type() == SQL_HANDLE_ENV);
        if !env_valid {
            return SQL_INVALID_HANDLE;
        }
    }
    SQLEndTran(SQL_HANDLE_DBC, hdbc, completion_type as SQLSMALLINT)
}

pub unsafe extern "win64" fn ODBCInternalConnectW(
    hdbc: SQLHANDLE,
    hwnd: SQLHANDLE,
    in_conn_str: *const u16,
    str_len1: SQLSMALLINT,
    out_conn_str: *mut u16,
    buf_len: SQLSMALLINT,
    str_len2_ptr: *mut SQLSMALLINT,
    driver_completion: SQLUSMALLINT,
    option: SQLUSMALLINT,
) -> SQLRETURN {
    if option > 1 {
        return SQL_ERROR;
    }
    SQLDriverConnectW(
        hdbc,
        hwnd,
        in_conn_str,
        str_len1,
        out_conn_str,
        buf_len,
        str_len2_ptr,
        driver_completion,
    )
}

pub unsafe extern "win64" fn ODBCQualifyFileDSNW(file_dsn: LPWSTR) -> SQLRETURN {
    if file_dsn.is_null() {
        return SQL_ERROR;
    }
    let Ok(raw_bytes) = read_terminated_bytes::<2>(file_dsn as usize, MAX_PATH_CHARS) else {
        return SQL_ERROR;
    };
    let input: Vec<u16> = raw_bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();

    let mut name = input.clone();
    if !ends_with_dsn_ci(&name) {
        if name.len() >= MAX_STEM_BEFORE_DSN {
            return SQL_ERROR;
        }
        name.extend([b'.' as u16, b'd' as u16, b's' as u16, b'n' as u16]);
    }

    let qualified = if has_drive_or_dir(&name) {
        name
    } else {
        let dir = resolve_default_file_dsn_dir();
        if dir.is_empty() {
            name
        } else {
            let needs_sep = *dir.last().unwrap_or(&0) != b'\\' as u16;
            let total = dir
                .len()
                .saturating_add(usize::from(needs_sep))
                .saturating_add(name.len());
            if total >= MAX_PATH_CHARS {
                return SQL_ERROR;
            }
            let mut out = Vec::with_capacity(total);
            out.extend_from_slice(&dir);
            if needs_sep {
                out.push(b'\\' as u16);
            }
            out.extend_from_slice(&name);
            out
        }
    };

    if qualified != input && !write_wide_units_unaligned(file_dsn, &qualified) {
        return SQL_ERROR;
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn PostComponentError(params: *const PostComponentErrorParams) {
    if params.is_null()
        || inaccessible(
            params as usize,
            size_of::<PostComponentErrorParams>(),
            false,
        )
        .is_some()
    {
        return;
    }
    let p = read_unaligned(params);
    if p.cb_size != 0 && p.cb_size != size_of::<PostComponentErrorParams>() as u32 {
        return;
    }
    if p.handle.is_null() {
        return;
    }
    let _guard = super::odbc157::lock_any_handle_guard(p.handle);

    let wide = p.unicode != 0;
    let state_str = if p.sql_state.is_null() {
        String::new()
    } else {
        match read_terminated_text(p.sql_state as usize, wide, MAX_SQLSTATE_SCAN) {
            Ok(s) => s,
            Err(_) => return,
        }
    };
    let msg_str = if p.error_msg.is_null() {
        String::new()
    } else {
        match read_terminated_text(p.error_msg as usize, wide, MAX_ERROR_MSG_SCAN) {
            Ok(s) => s,
            Err(_) => return,
        }
    };

    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(obj) = st.handles.get_mut(&(p.handle as usize)) else {
        return;
    };
    let effective_state = if state_str.is_empty() {
        "HY000"
    } else {
        state_str.as_str()
    };
    let mut rec = DiagRecord::new(effective_state, p.native_error, msg_str);
    rec.row = p.row_number;
    rec.column = p.col_number;
    obj.diag_mut().push(rec);
}

pub unsafe extern "win64" fn SearchStatusCode(handle: SQLHANDLE, sql_state: LPCWSTR) -> BOOL {
    let _guard = super::odbc157::lock_any_handle_guard(handle);
    if handle.is_null() || sql_state.is_null() {
        return FALSE;
    }
    let Ok(needle) = read_terminated_text(sql_state as usize, true, MAX_SQLSTATE_SCAN) else {
        return FALSE;
    };
    if needle.is_empty() {
        return FALSE;
    }
    let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(obj) = st.handles.get(&(handle as usize)) else {
        return FALSE;
    };
    let found = obj.diag().iter().any(|rec| {
        std::str::from_utf8(&rec.sqlstate).is_ok_and(|state| state.eq_ignore_ascii_case(&needle))
    });
    if found {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn VFreeErrors(handle: SQLHANDLE) {
    let _guard = super::odbc157::lock_any_handle_guard(handle);
    if handle.is_null() {
        return;
    }
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(obj) = st.handles.get_mut(&(handle as usize)) {
        obj.diag_mut().clear();
    }
}

pub unsafe extern "win64" fn ValidateErrorQueue(
    handle: SQLHANDLE,
    validator: *const c_void,
) -> BOOL {
    if handle.is_null() || !crate::kernel32::threadpool::valid_callback(validator as usize) {
        return FALSE;
    }
    let states: Vec<[u16; 6]> = {
        let _guard = super::odbc157::lock_any_handle_guard(handle);
        let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(obj) = st.handles.get(&(handle as usize)) else {
            return FALSE;
        };
        obj.diag()
            .iter()
            .map(|rec| {
                let mut wide = [0u16; 6];
                for (i, &b) in rec.sqlstate.iter().enumerate() {
                    wide[i] = b as u16;
                }
                wide
            })
            .collect()
    };

    for state in &states {
        if !crate::kernel32::threadpool::valid_callback(validator as usize) {
            return FALSE;
        }
        let ret = crate::call_guest8(
            validator as usize,
            state.as_ptr() as u64,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        );
        if (ret as i32) == 0 {
            return FALSE;
        }
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::advapi32::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
    };
    use crate::misc::odbc32::{
        SQLAllocHandle, SQLDisconnect, SQLExecDirectW, SQLFetch, SQLFreeHandle, SQLGetData,
        SQLGetDiagFieldW, SQLGetDiagRecW, SQLSetConnectAttr, SQLSetEnvAttr, SQLPOINTER,
        SQL_ATTR_AUTOCOMMIT, SQL_ATTR_ODBC_VERSION, SQL_COMMIT, SQL_C_CHAR, SQL_DIAG_COLUMN_NUMBER,
        SQL_DIAG_NUMBER, SQL_DIAG_ROW_NUMBER, SQL_HANDLE_STMT, SQL_NO_DATA, SQL_NTS, SQL_OV_ODBC3,
        SQL_ROLLBACK,
    };
    use crate::strings::from_wide;

    const REG_SZ: u32 = 1;
    const KEY_SET_VALUE: u32 = 0x0002;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const SQL_AUTOCOMMIT_OFF: usize = 0;

    struct RegValueGuard {
        root: HANDLE,
        subkey: &'static str,
        value_name: &'static str,
        prev: Option<Vec<u16>>,
    }

    impl RegValueGuard {
        unsafe fn capture(root: HANDLE, subkey: &'static str, value_name: &'static str) -> Self {
            let prev = read_reg_wide_string(root, subkey, value_name);
            Self {
                root,
                subkey,
                value_name,
                prev,
            }
        }

        unsafe fn set(&self, val: &str) {
            let sub_w = to_wide_z(self.subkey);
            let mut hkey: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    self.root,
                    sub_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut hkey,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );
            let name_w = to_wide_z(self.value_name);
            let data_w = to_wide_z(val);
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    name_w.as_ptr(),
                    0,
                    REG_SZ,
                    data_w.as_ptr().cast(),
                    (data_w.len() * size_of::<u16>()) as u32,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(hkey), ERROR_SUCCESS);
        }

        unsafe fn delete(&self) {
            let sub_w = to_wide_z(self.subkey);
            let mut hkey: HANDLE = null_mut();
            if RegOpenKeyExW(self.root, sub_w.as_ptr(), 0, KEY_SET_VALUE, &mut hkey)
                == ERROR_SUCCESS
            {
                let name_w = to_wide_z(self.value_name);
                let _ = RegDeleteValueW(hkey, name_w.as_ptr());
                let _ = RegCloseKey(hkey);
            }
        }
    }

    impl Drop for RegValueGuard {
        fn drop(&mut self) {
            unsafe {
                if let Some(ref prev) = self.prev {
                    let s = String::from_utf16_lossy(prev);
                    self.set(&s);
                } else {
                    self.delete();
                }
            }
        }
    }

    unsafe fn alloc_env_and_dbc() -> (SQLHANDLE, SQLHANDLE) {
        let mut env: SQLHANDLE = null_mut();
        let mut dbc: SQLHANDLE = null_mut();
        assert_eq!(
            SQLAllocHandle(SQL_HANDLE_ENV, null_mut(), &mut env),
            SQL_SUCCESS
        );
        assert_eq!(
            SQLSetEnvAttr(env, SQL_ATTR_ODBC_VERSION, SQL_OV_ODBC3 as SQLPOINTER, 0),
            SQL_SUCCESS
        );
        assert_eq!(SQLAllocHandle(SQL_HANDLE_DBC, env, &mut dbc), SQL_SUCCESS);
        (env, dbc)
    }

    unsafe fn query_scalar_string(dbc: SQLHANDLE, sql: &str) -> String {
        let mut stmt: SQLHANDLE = null_mut();
        assert_eq!(SQLAllocHandle(SQL_HANDLE_STMT, dbc, &mut stmt), SQL_SUCCESS);
        let sql_w = to_wide_z(sql);
        assert_eq!(SQLExecDirectW(stmt, sql_w.as_ptr(), SQL_NTS), SQL_SUCCESS);
        assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
        let mut buf = [0u8; 64];
        let mut ind: SQLLEN = 0;
        assert_eq!(
            SQLGetData(
                stmt,
                1,
                SQL_C_CHAR,
                buf.as_mut_ptr().cast(),
                buf.len() as SQLLEN,
                &mut ind,
            ),
            SQL_SUCCESS
        );
        assert_eq!(SQLFreeHandle(SQL_HANDLE_STMT, stmt), SQL_SUCCESS);
        let n = (ind.max(0) as usize).min(buf.len());
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }

    #[test]
    fn retail_exports_registered_and_withheld_stay_stubs() {
        for (ord, name, expected) in [
            (
                Some(85u16),
                "CursorLibTransact",
                CursorLibTransact as *const (),
            ),
            (
                None,
                "ODBCInternalConnectW",
                ODBCInternalConnectW as *const (),
            ),
            (
                Some(301),
                "ODBCQualifyFileDSNW",
                ODBCQualifyFileDSNW as *const (),
            ),
            (None, "PostComponentError", PostComponentError as *const ()),
            (None, "SearchStatusCode", SearchStatusCode as *const ()),
            (None, "VFreeErrors", VFreeErrors as *const ()),
            (None, "ValidateErrorQueue", ValidateErrorQueue as *const ()),
        ] {
            let ptr = crate::lookup("odbc32.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
            if let Some(o) = ord {
                assert_eq!(crate::lookup_ordinal("odbc32.dll", o), Some(ptr), "{name}");
            }
        }

        for (ord, withheld) in [
            (Some(81u16), "CursorLibLockDbc"),
            (Some(82), "CursorLibLockDesc"),
            (Some(83), "CursorLibLockStmt"),
            (Some(89), "ODBCSharedPerfMon"),
            (Some(90), "ODBCSharedVSFlag"),
            (None, "VRetrieveDriverErrorsRowCol"),
        ] {
            let ptr = crate::lookup("odbc32.dll", withheld).expect(withheld);
            if let Some(o) = ord {
                assert_eq!(
                    crate::lookup_ordinal("odbc32.dll", o),
                    Some(ptr),
                    "{withheld}"
                );
            }
            assert!(crate::is_wine_stub(ptr), "{withheld} must remain wine stub");
        }
    }

    #[test]
    fn qualify_file_dsn_w_resolves_defaults_and_rejects_invalid_inputs() {
        let _mount = crate::path::tests::temp_mount(r"C:\OdbcRetailDsn");
        unsafe {
            let hkcu = RegValueGuard::capture(
                HKEY_CURRENT_USER,
                ODBC_FILE_DSN_REG_SUBKEY,
                DEFAULT_DSN_DIR_VALUE,
            );
            let hklm = RegValueGuard::capture(
                HKEY_LOCAL_MACHINE,
                ODBC_FILE_DSN_REG_SUBKEY,
                DEFAULT_DSN_DIR_VALUE,
            );

            // 1. HKCU DefaultDSNDir auto-creates missing nested directory and qualifies unaligned buffer.
            hkcu.set(r"C:\OdbcRetailDsn\UserDir\Nested");
            hklm.set(r"C:\OdbcRetailDsn\MachineDir");

            let mut raw = [0xAAu8; MAX_PATH_CHARS * 2 + 8];
            let unaligned_ptr = raw.as_mut_ptr().add(1).cast::<u16>();
            let initial = to_wide_z("sample");
            for (i, &u) in initial.iter().enumerate() {
                write_unaligned(unaligned_ptr.add(i), u);
            }
            assert_eq!(ODBCQualifyFileDSNW(unaligned_ptr), SQL_SUCCESS);
            assert_eq!(raw[0], 0xAA);

            let mut out_units = Vec::new();
            for i in 0..MAX_PATH_CHARS {
                let u = read_unaligned(unaligned_ptr.add(i));
                if u == 0 {
                    break;
                }
                out_units.push(u);
            }
            assert_eq!(
                String::from_utf16_lossy(&out_units),
                r"C:\OdbcRetailDsn\UserDir\Nested\sample.dsn"
            );
            let nested_dir: Vec<u16> = r"C:\OdbcRetailDsn\UserDir\Nested".encode_utf16().collect();
            assert!(guest_dir_exists(&nested_dir));

            // 2. Case-insensitive .DSN suffix is not duplicated.
            let mut buf = [0u16; MAX_PATH_CHARS];
            let upper = to_wide_z("REPORT.DSN");
            buf[..upper.len()].copy_from_slice(&upper);
            assert_eq!(ODBCQualifyFileDSNW(buf.as_mut_ptr()), SQL_SUCCESS);
            assert_eq!(
                from_wide(buf.as_ptr()),
                r"C:\OdbcRetailDsn\UserDir\Nested\REPORT.DSN"
            );

            // 3. Paths with drive or directory separator skip DefaultDSNDir, appending .dsn only if absent.
            let mut with_dir = [0u16; MAX_PATH_CHARS];
            let rel = to_wide_z(r"sub\local");
            with_dir[..rel.len()].copy_from_slice(&rel);
            assert_eq!(ODBCQualifyFileDSNW(with_dir.as_mut_ptr()), SQL_SUCCESS);
            assert_eq!(from_wide(with_dir.as_ptr()), r"sub\local.dsn");

            let mut with_drive = [0u16; MAX_PATH_CHARS];
            let drv = to_wide_z(r"D:already.dsn");
            with_drive[..drv.len()].copy_from_slice(&drv);
            assert_eq!(ODBCQualifyFileDSNW(with_drive.as_mut_ptr()), SQL_SUCCESS);
            assert_eq!(from_wide(with_drive.as_ptr()), r"D:already.dsn");

            // 4. HKLM fallback when HKCU value is absent.
            hkcu.delete();
            let mut hklm_buf = [0u16; MAX_PATH_CHARS];
            let bare = to_wide_z("shared");
            hklm_buf[..bare.len()].copy_from_slice(&bare);
            assert_eq!(ODBCQualifyFileDSNW(hklm_buf.as_mut_ptr()), SQL_SUCCESS);
            assert_eq!(
                from_wide(hklm_buf.as_ptr()),
                r"C:\OdbcRetailDsn\MachineDir\shared.dsn"
            );

            // 5. Fallback without HKCU/HKLM resolves via guest SHGetSpecialFolderPathW / CommonFilesDir.
            hklm.delete();
            let mut fb_buf = [0u16; MAX_PATH_CHARS];
            fb_buf[..bare.len()].copy_from_slice(&bare);
            assert_eq!(ODBCQualifyFileDSNW(fb_buf.as_mut_ptr()), SQL_SUCCESS);
            let fb = from_wide(fb_buf.as_ptr());
            assert!(
                fb.ends_with(r"\shared.dsn") && fb.len() > r"\shared.dsn".len(),
                "expected qualified fallback path, got {fb:?}"
            );

            // 6. Negative: NULL, unterminated, suffix overflow (>= 256), and qualified overflow (>= 260).
            assert_eq!(ODBCQualifyFileDSNW(null_mut()), SQL_ERROR);

            let mut unterminated = [b'a' as u16; MAX_PATH_CHARS];
            assert_eq!(ODBCQualifyFileDSNW(unterminated.as_mut_ptr()), SQL_ERROR);

            let mut too_long_stem = [0u16; MAX_PATH_CHARS];
            for slot in &mut too_long_stem[..MAX_STEM_BEFORE_DSN] {
                *slot = b'x' as u16;
            }
            assert_eq!(ODBCQualifyFileDSNW(too_long_stem.as_mut_ptr()), SQL_ERROR);

            hkcu.set(r"C:\OdbcRetailDsn\UserDir\Nested");
            let mut too_long_qualified = [0u16; MAX_PATH_CHARS];
            let stem_len = 240usize;
            for slot in &mut too_long_qualified[..stem_len] {
                *slot = b'q' as u16;
            }
            let snapshot = too_long_qualified;
            assert_eq!(
                ODBCQualifyFileDSNW(too_long_qualified.as_mut_ptr()),
                SQL_ERROR
            );
            assert_eq!(too_long_qualified, snapshot);
        }
    }

    #[test]
    fn internal_connect_w_and_cursor_lib_transact_drive_live_sqlite() {
        unsafe {
            let (env, dbc) = alloc_env_and_dbc();
            let conn_in = to_wide_z("DRIVER={SQLite3 ODBC Driver};DATABASE=:memory:;");
            let mut conn_out = [0u16; 256];
            let mut raw_len = [0xCCu8; 8];
            let unaligned_len = raw_len.as_mut_ptr().add(1).cast::<SQLSMALLINT>();

            // Negative: unsupported fOption >= 2 fails without connecting.
            assert_eq!(
                ODBCInternalConnectW(
                    dbc,
                    null_mut(),
                    conn_in.as_ptr(),
                    SQL_NTS as SQLSMALLINT,
                    conn_out.as_mut_ptr(),
                    conn_out.len() as SQLSMALLINT,
                    unaligned_len,
                    0,
                    2,
                ),
                SQL_ERROR
            );
            // Negative: invalid handle returns SQL_INVALID_HANDLE.
            assert_eq!(
                ODBCInternalConnectW(
                    null_mut(),
                    null_mut(),
                    conn_in.as_ptr(),
                    SQL_NTS as SQLSMALLINT,
                    null_mut(),
                    0,
                    null_mut(),
                    0,
                    0,
                ),
                SQL_INVALID_HANDLE
            );
            // Negative: CursorLibTransact on unconnected DBC returns SQL_ERROR (08003).
            assert_eq!(CursorLibTransact(env, dbc, SQL_COMMIT as u16), SQL_ERROR);
            assert_eq!(SearchStatusCode(dbc, to_wide_z("08003").as_ptr()), TRUE);

            // Positive: fOption == 0 connects and supports SQL + CursorLibTransact commit/rollback.
            assert_eq!(
                ODBCInternalConnectW(
                    dbc,
                    null_mut(),
                    conn_in.as_ptr(),
                    SQL_NTS as SQLSMALLINT,
                    conn_out.as_mut_ptr(),
                    conn_out.len() as SQLSMALLINT,
                    unaligned_len,
                    0,
                    0,
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                read_unaligned(unaligned_len) as usize,
                from_wide(conn_out.as_ptr()).len()
            );
            assert_eq!(raw_len[0], 0xCC);
            assert_eq!(query_scalar_string(dbc, "SELECT 42"), "42");

            assert_eq!(
                SQLSetConnectAttr(
                    dbc,
                    SQL_ATTR_AUTOCOMMIT,
                    SQL_AUTOCOMMIT_OFF as SQLPOINTER,
                    0
                ),
                SQL_SUCCESS
            );
            let mut stmt: SQLHANDLE = null_mut();
            assert_eq!(SQLAllocHandle(SQL_HANDLE_STMT, dbc, &mut stmt), SQL_SUCCESS);
            assert_eq!(
                SQLExecDirectW(
                    stmt,
                    to_wide_z("CREATE TABLE items (v INT)").as_ptr(),
                    SQL_NTS
                ),
                SQL_SUCCESS
            );
            assert_eq!(CursorLibTransact(env, dbc, SQL_COMMIT as u16), SQL_SUCCESS);

            // Rollback via CursorLibTransact(NULL, dbc, SQL_ROLLBACK) discards uncommitted row.
            assert_eq!(
                SQLExecDirectW(
                    stmt,
                    to_wide_z("INSERT INTO items VALUES (10)").as_ptr(),
                    SQL_NTS
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                CursorLibTransact(null_mut(), dbc, SQL_ROLLBACK as u16),
                SQL_SUCCESS
            );
            assert_eq!(query_scalar_string(dbc, "SELECT COUNT(*) FROM items"), "0");

            // Commit via CursorLibTransact(env, dbc, SQL_COMMIT) persists row.
            assert_eq!(
                SQLExecDirectW(
                    stmt,
                    to_wide_z("INSERT INTO items VALUES (20)").as_ptr(),
                    SQL_NTS
                ),
                SQL_SUCCESS
            );
            assert_eq!(CursorLibTransact(env, dbc, SQL_COMMIT as u16), SQL_SUCCESS);
            assert_eq!(query_scalar_string(dbc, "SELECT COUNT(*) FROM items"), "1");

            // Negative CursorLibTransact handle & fType validation.
            assert_eq!(
                CursorLibTransact(null_mut(), null_mut(), SQL_COMMIT as u16),
                SQL_INVALID_HANDLE
            );
            assert_eq!(
                CursorLibTransact(env, null_mut(), SQL_COMMIT as u16),
                SQL_INVALID_HANDLE
            );
            assert_eq!(
                CursorLibTransact(dbc, dbc, SQL_COMMIT as u16),
                SQL_INVALID_HANDLE
            );
            assert_eq!(
                CursorLibTransact(env, env, SQL_COMMIT as u16),
                SQL_INVALID_HANDLE
            );
            assert_eq!(CursorLibTransact(env, dbc, 99), SQL_ERROR);
            assert_eq!(SearchStatusCode(dbc, to_wide_z("HY012").as_ptr()), TRUE);

            assert_eq!(SQLFreeHandle(SQL_HANDLE_STMT, stmt), SQL_SUCCESS);
            // The final SELECT began another manual transaction.
            assert_eq!(
                SQLSetConnectAttr(dbc, SQL_ATTR_AUTOCOMMIT, 1 as SQLPOINTER, 0),
                SQL_SUCCESS
            );
            assert_eq!(SQLDisconnect(dbc), SQL_SUCCESS);

            // Positive: fOption == 1 also connects cleanly.
            assert_eq!(
                ODBCInternalConnectW(
                    dbc,
                    null_mut(),
                    conn_in.as_ptr(),
                    SQL_NTS as SQLSMALLINT,
                    null_mut(),
                    0,
                    null_mut(),
                    0,
                    1,
                ),
                SQL_SUCCESS
            );
            assert_eq!(query_scalar_string(dbc, "SELECT 7"), "7");
            assert_eq!(SQLDisconnect(dbc), SQL_SUCCESS);
            assert_eq!(SQLFreeHandle(SQL_HANDLE_DBC, dbc), SQL_SUCCESS);
            assert_eq!(SQLFreeHandle(SQL_HANDLE_ENV, env), SQL_SUCCESS);
        }
    }

    static VALIDATE_VISITS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn accept_all_states(state: LPCWSTR) -> BOOL {
        assert!(!state.is_null());
        VALIDATE_VISITS.fetch_add(1, Ordering::Relaxed);
        TRUE
    }

    unsafe extern "win64" fn reject_warning_state(state: LPCWSTR) -> BOOL {
        VALIDATE_VISITS.fetch_add(1, Ordering::Relaxed);
        if from_wide(state).eq_ignore_ascii_case("01004") {
            FALSE
        } else {
            TRUE
        }
    }

    #[test]
    fn error_queue_post_search_validate_and_free_roundtrip() {
        unsafe {
            let (env, dbc) = alloc_env_and_dbc();
            let conn = to_wide_z("DRIVER={SQLite3 ODBC Driver};DATABASE=:memory:;");
            assert_eq!(
                ODBCInternalConnectW(
                    dbc,
                    null_mut(),
                    conn.as_ptr(),
                    SQL_NTS as SQLSMALLINT,
                    null_mut(),
                    0,
                    null_mut(),
                    0,
                    0
                ),
                SQL_SUCCESS
            );
            let mut stmt: SQLHANDLE = null_mut();
            assert_eq!(SQLAllocHandle(SQL_HANDLE_STMT, dbc, &mut stmt), SQL_SUCCESS);

            // Negative inputs are rejected safely without mutating the queue.
            PostComponentError(null_mut());
            let state = to_wide_z("HY000");
            let message = to_wide_z("ignored");
            let bad_size = PostComponentErrorParams {
                cb_size: 16,
                _pad0: 0,
                handle: stmt,
                sql_state: state.as_ptr().cast(),
                native_error: 1,
                _pad1: 0,
                error_msg: message.as_ptr().cast(),
                component_id: 0x881,
                flags: 0x8300,
                unicode: 1,
                row_number: 1,
                col_number: 1,
                _pad2: 0,
            };
            PostComponentError(&bad_size);
            assert_eq!(SearchStatusCode(stmt, to_wide_z("HY000").as_ptr()), FALSE);
            assert_eq!(
                SearchStatusCode(null_mut(), to_wide_z("HY000").as_ptr()),
                FALSE
            );
            assert_eq!(SearchStatusCode(stmt, null_mut()), FALSE);
            assert_eq!(
                ValidateErrorQueue(null_mut(), accept_all_states as *const c_void),
                FALSE
            );
            assert_eq!(ValidateErrorQueue(stmt, null_mut()), FALSE);
            VFreeErrors(null_mut());

            // Post Unicode error via unaligned parameter block.
            let state_w = to_wide_z("42S02");
            let msg_w = to_wide_z("Missing table");
            let p_wide = PostComponentErrorParams {
                cb_size: size_of::<PostComponentErrorParams>() as u32,
                _pad0: 0,
                handle: stmt,
                sql_state: state_w.as_ptr().cast(),
                native_error: 1234,
                _pad1: 0,
                error_msg: msg_w.as_ptr().cast(),
                component_id: 0x881,
                flags: 0x8300,
                unicode: 1,
                row_number: 7,
                col_number: 3,
                _pad2: 0,
            };
            let mut raw = [0u8; size_of::<PostComponentErrorParams>() + 4];
            let unaligned = raw.as_mut_ptr().add(1).cast::<PostComponentErrorParams>();
            write_unaligned(unaligned, p_wide);
            PostComponentError(unaligned);

            // Post ANSI warning error on the same statement handle.
            let p_ansi = PostComponentErrorParams {
                cb_size: size_of::<PostComponentErrorParams>() as u32,
                _pad0: 0,
                handle: stmt,
                sql_state: b"01004\0".as_ptr().cast(),
                native_error: 55,
                _pad1: 0,
                error_msg: b"Truncated\0".as_ptr().cast(),
                component_id: 0x880,
                flags: 0x8300,
                unicode: 0,
                row_number: -2,
                col_number: -2,
                _pad2: 0,
            };
            PostComponentError(&p_ansi);

            // Verify diagnostic fields via public ODBC APIs.
            let mut diag_count: SQLINTEGER = 0;
            assert_eq!(
                SQLGetDiagFieldW(
                    SQL_HANDLE_STMT,
                    stmt,
                    0,
                    SQL_DIAG_NUMBER,
                    (&mut diag_count as *mut SQLINTEGER).cast(),
                    0,
                    null_mut(),
                ),
                SQL_SUCCESS
            );
            assert_eq!(diag_count, 2);

            let mut state_out = [0u16; 8];
            let mut native_out: SQLINTEGER = 0;
            let mut msg_out = [0u16; 64];
            let mut msg_len: SQLSMALLINT = 0;
            assert_eq!(
                SQLGetDiagRecW(
                    SQL_HANDLE_STMT,
                    stmt,
                    1,
                    state_out.as_mut_ptr(),
                    &mut native_out,
                    msg_out.as_mut_ptr(),
                    msg_out.len() as SQLSMALLINT,
                    &mut msg_len,
                ),
                SQL_SUCCESS
            );
            assert_eq!(from_wide(state_out.as_ptr()), "42S02");
            assert_eq!(native_out, 1234);
            assert_eq!(from_wide(msg_out.as_ptr()), "Missing table");

            let mut row_out: SQLLEN = 0;
            let mut col_out: SQLINTEGER = 0;
            assert_eq!(
                SQLGetDiagFieldW(
                    SQL_HANDLE_STMT,
                    stmt,
                    1,
                    SQL_DIAG_ROW_NUMBER,
                    (&mut row_out as *mut SQLLEN).cast(),
                    0,
                    null_mut(),
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                SQLGetDiagFieldW(
                    SQL_HANDLE_STMT,
                    stmt,
                    1,
                    SQL_DIAG_COLUMN_NUMBER,
                    (&mut col_out as *mut SQLINTEGER).cast(),
                    0,
                    null_mut(),
                ),
                SQL_SUCCESS
            );
            assert_eq!((row_out, col_out), (7, 3));

            // SearchStatusCode is case-insensitive and distinguishes present vs absent states.
            assert_eq!(SearchStatusCode(stmt, to_wide_z("42s02").as_ptr()), TRUE);
            assert_eq!(SearchStatusCode(stmt, to_wide_z("01004").as_ptr()), TRUE);
            assert_eq!(SearchStatusCode(stmt, to_wide_z("HY000").as_ptr()), FALSE);

            // ValidateErrorQueue visits all queued records and short-circuits on FALSE.
            VALIDATE_VISITS.store(0, Ordering::Relaxed);
            assert_eq!(
                ValidateErrorQueue(stmt, accept_all_states as *const c_void),
                TRUE
            );
            assert_eq!(VALIDATE_VISITS.load(Ordering::Relaxed), 2);

            VALIDATE_VISITS.store(0, Ordering::Relaxed);
            assert_eq!(
                ValidateErrorQueue(stmt, reject_warning_state as *const c_void),
                FALSE
            );
            assert_eq!(VALIDATE_VISITS.load(Ordering::Relaxed), 2);

            // VFreeErrors clears the queue cleanly.
            VFreeErrors(stmt);
            assert_eq!(
                SQLGetDiagRecW(
                    SQL_HANDLE_STMT,
                    stmt,
                    1,
                    state_out.as_mut_ptr(),
                    &mut native_out,
                    msg_out.as_mut_ptr(),
                    msg_out.len() as SQLSMALLINT,
                    &mut msg_len,
                ),
                SQL_NO_DATA
            );
            assert_eq!(SearchStatusCode(stmt, to_wide_z("42S02").as_ptr()), FALSE);
            VALIDATE_VISITS.store(0, Ordering::Relaxed);
            assert_eq!(
                ValidateErrorQueue(stmt, accept_all_states as *const c_void),
                TRUE
            );
            assert_eq!(VALIDATE_VISITS.load(Ordering::Relaxed), 0);

            assert_eq!(SQLFreeHandle(SQL_HANDLE_STMT, stmt), SQL_SUCCESS);
            assert_eq!(SQLDisconnect(dbc), SQL_SUCCESS);
            assert_eq!(SQLFreeHandle(SQL_HANDLE_DBC, dbc), SQL_SUCCESS);
            assert_eq!(SQLFreeHandle(SQL_HANDLE_ENV, env), SQL_SUCCESS);
        }
    }
}
