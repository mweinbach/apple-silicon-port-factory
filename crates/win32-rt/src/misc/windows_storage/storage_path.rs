//! Verified `windows.storage.dll` path, find-data, thread-flag, registry-list,
//! and ordinal-only (`#850`, `#913`) helpers:
//! - Named: `GetFindDataForPath` (ord 217), `GetFindDataFromFileInformationByHandle`
//!   (ord 218), `GetThreadFlags` (ord 237), `HideExtension` (ord 275),
//!   `IsNameListedUnderKey` (ord 316), `SetThreadFlags` (ord 582)
//! - Ordinal-only: `#850` (`PathComparePaths`), `#913` (`CreateUniqueName`)
//!
//! ABI and semantics verified read-only via `llvm-objdump -p/-s/-d` against the
//! Windows x64 `windows.storage.dll` reference and Microsoft public PDB RVA map.

use crate::advapi32;
use crate::com::{
    com_call_release, com_call_slot, com_call_slot_raw, guid, write_null_out, Guid, IID_IShellItem,
};
use crate::kernel32;
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::shell32;
use crate::misc::shlwapi::SHLoadIndirectString;
use crate::strings::to_wide_z;
use crate::types::*;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};

/// Extended find-data structure (`WIN32_FIND_DATAW` [0x250] + `file_id: u64` [0x250..0x258]
/// + `reserved_guid: [u8; 16]` [0x258..0x268] = 0x268 = 616 bytes).
const FIND_DATA_EX_SIZE: usize = 0x268;
const C_FILE_NAME_OFFSET: usize = 0x2c;
const C_FILE_NAME_CAP: usize = 260;
const FILE_ID_OFFSET: usize = 0x250;

const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
const FILE_READ_ATTRIBUTES: u32 = 0x0000_0080;
const FILE_SHARE_ALL: u32 = 0x0000_0007;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;

const SSF_SHOWEXTENSIONS: DWORD = 0x0002;
const CSIDL_FLAG_DONT_VERIFY: i32 = 0x4000;

const PCP_FAIL: DWORD = 0x1;
const PCP_EQUAL: DWORD = 0x2;
const PCP_CHILD: DWORD = 0x4;
const PCP_DESCENDANT: DWORD = 0x8;

const CSTR_EQUAL: i32 = 2;
const TLS_OUT_OF_INDEXES: u32 = 0xFFFF_FFFF;
const MAX_WIDE_INPUT: usize = 32768;

const HRESULT_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;
const HRESULT_PATH_NOT_FOUND: HRESULT = 0x8007_0003u32 as i32;
const HRESULT_ACCESS_DENIED: HRESULT = 0x8007_0005u32 as i32;
const HRESULT_INSUFFICIENT_BUFFER: HRESULT = 0x8007_007Au32 as i32;
const HRESULT_FILENAME_EXCED_RANGE: HRESULT = 0x8007_00CEu32 as i32;

/// Internal `IShellItem::BindToHandler` BHID and IID verified at RVA `0x6b9318` / `0x6b7b08`.
const BHID_UNIQUE_NAME: Guid = guid("d5e346a1-f753-4932-b403-4574800e2498");
const IID_UNIQUE_NAME: Guid = guid("42339a50-7a91-44f9-87ac-37e6ec1b1a88");
const SIGDN_FILESYSPATH: u64 = 0x8005_8000;

const NAMING_TEMPLATES_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\NamingTemplates";

pub(super) static THREAD_FLAGS_TLS: AtomicU32 = AtomicU32::new(TLS_OUT_OF_INDEXES);
const TLS_INIT_FAILED: u32 = u32::MAX - 1;

#[inline]
fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000 | (code & 0xFFFF)) as HRESULT
    }
}

#[inline]
unsafe fn hresult_from_known_last_error() -> HRESULT {
    let code = kernel32::process::GetLastError();
    if code == 0 {
        E_FAIL
    } else {
        hresult_from_win32(code)
    }
}

#[inline]
unsafe fn readable_iface(ptr: *mut c_void, slots: usize) -> bool {
    if ptr.is_null() {
        return false;
    }
    let base = ptr.cast::<*const usize>();
    shell32::accessible(base, 1, false) && shell32::accessible(base.read_unaligned(), slots, false)
}

unsafe fn read_wide_checked(ptr: LPCWSTR, max_units: usize) -> Result<Vec<u16>, HRESULT> {
    shell32::checked_units(ptr, max_units).map_err(|code| match code {
        err::ERROR_INVALID_PARAMETER => E_INVALIDARG,
        err::ERROR_NOACCESS => E_POINTER,
        other => hresult_from_win32(other),
    })
}

/// Match `PathFindFileNameW` on a NUL-stripped UTF-16 slice.
fn find_file_name_slice(units: &[u16]) -> &[u16] {
    let mut start = 0usize;
    for i in 0..units.len() {
        let ch = units[i];
        if (ch == b'\\' as u16 || ch == b'/' as u16 || ch == b':' as u16)
            && i + 1 < units.len()
            && units[i + 1] != b'\\' as u16
            && units[i + 1] != b'/' as u16
        {
            start = i + 1;
        }
    }
    &units[start..]
}

/// Match `PathFindExtensionW` on a NUL-stripped UTF-16 slice.
fn find_extension_index(units: &[u16]) -> usize {
    let mut dot: Option<usize> = None;
    for (i, &ch) in units.iter().enumerate() {
        if ch == b'.' as u16 {
            dot = Some(i);
        } else if ch == b'\\' as u16 || ch == b'/' as u16 || ch == b' ' as u16 {
            dot = None;
        }
    }
    dot.unwrap_or(units.len())
}

/// Write a UTF-16 slice into an unaligned destination buffer with `StringCchCopyW` semantics.
unsafe fn copy_wide_cch(dst: *mut u8, cap: usize, src: &[u16]) -> HRESULT {
    if cap == 0 {
        return E_INVALIDARG;
    }
    let copy_len = src.len().min(cap - 1);
    for (i, &unit) in src.iter().take(copy_len).enumerate() {
        dst.add(i * 2).cast::<u16>().write_unaligned(unit);
    }
    dst.add(copy_len * 2).cast::<u16>().write_unaligned(0);
    if src.len() >= cap {
        HRESULT_INSUFFICIENT_BUFFER
    } else {
        S_OK
    }
}

/// Split a trimmed Windows path into `(parent, leaf)` unless it is a root path.
fn split_parent_and_leaf(win_path: &str) -> Option<(String, String)> {
    let bytes = win_path.as_bytes();
    // Drive root forms: "C:", "C:\", "C:/"
    if bytes.len() <= 3 && bytes.get(1) == Some(&b':') {
        return None;
    }
    let stripped = win_path.trim_end_matches(['\\', '/']);
    if stripped.is_empty() || (stripped.len() == 2 && stripped.as_bytes()[1] == b':') {
        return None;
    }
    let sep = stripped.rfind(['\\', '/'])?;
    let leaf = &stripped[sep + 1..];
    if leaf.is_empty() {
        return None;
    }
    let parent = if sep == 0 {
        stripped[..1].to_string()
    } else if sep == 2 && stripped.as_bytes()[1] == b':' {
        stripped[..3].to_string()
    } else {
        stripped[..sep].to_string()
    };
    Some((parent, leaf.to_string()))
}

unsafe fn find_exact_entry_name(
    parent_win: &str,
    leaf: &str,
) -> Result<Option<String>, std::io::ErrorKind> {
    let Some(parent_host) = crate::path::to_host(parent_win) else {
        return Err(std::io::ErrorKind::NotFound);
    };
    let entries = std::fs::read_dir(&parent_host).map_err(|e| e.kind())?;
    let leaf_lower = leaf.to_lowercase();
    let mut ci_match: Option<String> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == leaf {
            return Ok(Some(name));
        }
        if ci_match.is_none() && name.to_lowercase() == leaf_lower {
            ci_match = Some(name);
        }
    }
    Ok(ci_match)
}

unsafe fn write_find_data_from_bhfi(
    find_data: *mut u8,
    info: &[u8; 52],
    file_name: &[u16],
) -> HRESULT {
    std::ptr::write_bytes(find_data, 0, FIND_DATA_EX_SIZE);
    let rd32 = |off: usize| u32::from_le_bytes(info[off..off + 4].try_into().unwrap());
    let rd64 = |off: usize| u64::from_le_bytes(info[off..off + 8].try_into().unwrap());

    find_data.cast::<u32>().write_unaligned(rd32(0)); // dwFileAttributes
    find_data.add(4).cast::<u64>().write_unaligned(rd64(4)); // ftCreationTime
    find_data.add(12).cast::<u64>().write_unaligned(rd64(12)); // ftLastAccessTime
    find_data.add(20).cast::<u64>().write_unaligned(rd64(20)); // ftLastWriteTime
    find_data.add(28).cast::<u32>().write_unaligned(rd32(32)); // nFileSizeHigh
    find_data.add(32).cast::<u32>().write_unaligned(rd32(36)); // nFileSizeLow
    find_data
        .add(FILE_ID_OFFSET)
        .cast::<u32>()
        .write_unaligned(rd32(48)); // nFileIndexLow
    find_data
        .add(FILE_ID_OFFSET + 4)
        .cast::<u32>()
        .write_unaligned(rd32(44)); // nFileIndexHigh
    copy_wide_cch(
        find_data.add(C_FILE_NAME_OFFSET),
        C_FILE_NAME_CAP,
        file_name,
    )
}

/// `windows.storage.dll!GetFindDataFromFileInformationByHandle` (ordinal 218, RVA `0x23a400`).
///
/// Opens `path` with `FILE_READ_ATTRIBUTES` and `FILE_FLAG_BACKUP_SEMANTICS`,
/// fills the 0x268-byte extended find-data record (`WIN32_FIND_DATAW` + 64-bit
/// `FileId` + 16-byte reserved GUID), and optionally returns ownership of the
/// opened handle in `handle_out`.
pub unsafe extern "win64" fn GetFindDataFromFileInformationByHandle(
    path: LPCWSTR,
    handle_out: *mut HANDLE,
    find_data: *mut u8,
) -> HRESULT {
    if !handle_out.is_null() {
        if !shell32::accessible(handle_out, 1, true) {
            return E_POINTER;
        }
        handle_out.write_unaligned(null_mut());
    }
    if find_data.is_null() || !shell32::accessible(find_data, FIND_DATA_EX_SIZE, true) {
        return E_POINTER;
    }
    std::ptr::write_bytes(find_data, 0, FIND_DATA_EX_SIZE);

    let units = match read_wide_checked(path, MAX_WIDE_INPUT) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    if units.is_empty() {
        return HRESULT_PATH_NOT_FOUND;
    }
    let mut path_z = units.clone();
    path_z.push(0);

    let handle = kernel32::file::CreateFileW(
        path_z.as_ptr(),
        FILE_READ_ATTRIBUTES,
        FILE_SHARE_ALL,
        null_mut(),
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL | FILE_FLAG_BACKUP_SEMANTICS,
        null_mut(),
    );
    if handle == INVALID_HANDLE_VALUE {
        return hresult_from_known_last_error();
    }

    let mut info = [0u8; 52];
    if kernel32::file::GetFileInformationByHandle(handle, info.as_mut_ptr()) == FALSE {
        let hr = hresult_from_known_last_error();
        kernel32::threads::CloseHandle(handle);
        return hr;
    }

    let leaf = find_file_name_slice(&units);
    let hr = write_find_data_from_bhfi(find_data, &info, leaf);
    if hr < 0 {
        kernel32::threads::CloseHandle(handle);
        return hr;
    }
    if !handle_out.is_null() {
        handle_out.write_unaligned(handle);
    } else {
        kernel32::threads::CloseHandle(handle);
    }
    S_OK
}

/// `windows.storage.dll!GetFindDataForPath` (ordinal 217, RVA `0x4c400`).
///
/// Trims leading/trailing ASCII spaces (`StrTrimW(copy, L" ")`), queries the
/// parent directory entry for exact on-disk casing and metadata, and fills the
/// 0x268-byte extended find-data record. When parent enumeration fails with
/// `ERROR_ACCESS_DENIED`, a non-zero `flags` allows direct fallback through
/// `GetFindDataFromFileInformationByHandle`.
pub unsafe extern "win64" fn GetFindDataForPath(
    path: LPCWSTR,
    flags: DWORD,
    find_data: *mut u8,
) -> HRESULT {
    if find_data.is_null() || !shell32::accessible(find_data, FIND_DATA_EX_SIZE, true) {
        return E_POINTER;
    }
    std::ptr::write_bytes(find_data, 0, FIND_DATA_EX_SIZE);

    let units = match read_wide_checked(path, MAX_WIDE_INPUT) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    let start = units
        .iter()
        .position(|&c| c != b' ' as u16)
        .unwrap_or(units.len());
    let end = units
        .iter()
        .rposition(|&c| c != b' ' as u16)
        .map_or(start, |idx| idx + 1);
    let trimmed = &units[start..end];
    if trimmed.is_empty() {
        return HRESULT_PATH_NOT_FOUND;
    }

    let mut trimmed_z = trimmed.to_vec();
    trimmed_z.push(0);
    let trimmed_str = String::from_utf16_lossy(trimmed);

    if let Some((parent_win, leaf)) = split_parent_and_leaf(&trimmed_str) {
        match find_exact_entry_name(&parent_win, &leaf) {
            Ok(Some(exact_name)) => {
                let hr = GetFindDataFromFileInformationByHandle(
                    trimmed_z.as_ptr(),
                    null_mut(),
                    find_data,
                );
                if hr < 0 {
                    return hr;
                }
                let exact_units: Vec<u16> = exact_name.encode_utf16().collect();
                // Directory-query copy clamps cFileName at 259 WCHARs + NUL (0x206 bytes).
                let _ = copy_wide_cch(
                    find_data.add(C_FILE_NAME_OFFSET),
                    C_FILE_NAME_CAP,
                    &exact_units,
                );
                return S_OK;
            }
            Ok(None) => return HRESULT_FILE_NOT_FOUND,
            Err(std::io::ErrorKind::NotFound) => return HRESULT_PATH_NOT_FOUND,
            Err(std::io::ErrorKind::PermissionDenied) => {
                if flags == 0 {
                    return HRESULT_ACCESS_DENIED;
                }
                return GetFindDataFromFileInformationByHandle(
                    trimmed_z.as_ptr(),
                    null_mut(),
                    find_data,
                );
            }
            Err(_) => {
                return GetFindDataFromFileInformationByHandle(
                    trimmed_z.as_ptr(),
                    null_mut(),
                    find_data,
                );
            }
        }
    }

    GetFindDataFromFileInformationByHandle(trimmed_z.as_ptr(), null_mut(), find_data)
}

unsafe fn reg_key_has_value(root: HANDLE, subkey: &str, value_name: &str) -> bool {
    let mut key: HANDLE = null_mut();
    let sub_w = to_wide_z(subkey);
    if advapi32::RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut key) != err::ERROR_SUCCESS {
        return false;
    }
    let val_w = to_wide_z(value_name);
    let mut ty: u32 = 0;
    let mut cb: u32 = 0;
    let status = advapi32::RegQueryValueExW(
        key,
        val_w.as_ptr(),
        null_mut(),
        &mut ty,
        null_mut(),
        &mut cb,
    );
    advapi32::RegCloseKey(key);
    status == err::ERROR_SUCCESS || status == err::ERROR_MORE_DATA
}

unsafe fn reg_key_exists(root: HANDLE, subkey: &str) -> bool {
    let mut key: HANDLE = null_mut();
    let sub_w = to_wide_z(subkey);
    if advapi32::RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut key) != err::ERROR_SUCCESS {
        return false;
    }
    advapi32::RegCloseKey(key);
    true
}

unsafe fn reg_read_string(root: HANDLE, subkey: &str, value_name: Option<&str>) -> Option<String> {
    let mut key: HANDLE = null_mut();
    let sub_w = to_wide_z(subkey);
    if advapi32::RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut key) != err::ERROR_SUCCESS {
        return None;
    }
    let val_w = value_name.map(to_wide_z);
    let val_ptr = val_w.as_ref().map_or(null(), |v| v.as_ptr());
    let mut ty: u32 = 0;
    let mut cb: u32 = 0;
    let probe = advapi32::RegQueryValueExW(key, val_ptr, null_mut(), &mut ty, null_mut(), &mut cb);
    if probe != err::ERROR_SUCCESS && probe != err::ERROR_MORE_DATA {
        advapi32::RegCloseKey(key);
        return None;
    }
    if (ty != REG_SZ && ty != REG_EXPAND_SZ) || cb == 0 || cb > 65536 {
        advapi32::RegCloseKey(key);
        return None;
    }
    let mut buf = vec![0u8; cb as usize];
    let status =
        advapi32::RegQueryValueExW(key, val_ptr, null_mut(), &mut ty, buf.as_mut_ptr(), &mut cb);
    advapi32::RegCloseKey(key);
    if status != err::ERROR_SUCCESS {
        return None;
    }
    let mut units = Vec::with_capacity(buf.len() / 2);
    for chunk in buf.chunks_exact(2) {
        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    Some(String::from_utf16_lossy(&units))
}

unsafe fn class_lookup_paths(name: &str) -> [(HANDLE, String); 3] {
    [
        (HKCU, format!(r"Software\Classes\{name}")),
        (HKCR, name.to_string()),
        (HKLM, format!(r"Software\Classes\{name}")),
    ]
}

unsafe fn query_extension_visibility(ext: &str) -> (bool, bool, bool) {
    let mut known = false;
    let mut never_show = false;
    let mut always_show = false;
    let mut progid: Option<String> = None;

    for (root, path) in class_lookup_paths(ext) {
        if reg_key_exists(root, &path) {
            known = true;
            if reg_key_has_value(root, &path, "NeverShowExt") {
                never_show = true;
            }
            if reg_key_has_value(root, &path, "AlwaysShowExt") {
                always_show = true;
            }
            if progid.is_none() {
                if let Some(id) = reg_read_string(root, &path, None) {
                    if !id.is_empty() {
                        progid = Some(id);
                    }
                }
            }
        }
    }

    if let Some(id) = progid {
        for (root, path) in class_lookup_paths(&id) {
            if reg_key_exists(root, &path) {
                known = true;
                if reg_key_has_value(root, &path, "NeverShowExt") {
                    never_show = true;
                }
                if reg_key_has_value(root, &path, "AlwaysShowExt") {
                    always_show = true;
                }
            }
        }
    }

    (known, never_show, always_show)
}

unsafe fn shell_shows_extensions() -> bool {
    let mut state = [0u32; 8];
    shell32::SHGetSetSettings(state.as_mut_ptr().cast(), SSF_SHOWEXTENSIONS, FALSE);
    (state[0] & SSF_SHOWEXTENSIONS) != 0
}

/// `windows.storage.dll!HideExtension` (ordinal 275, RVA `0x1e9ba0`).
///
/// Strips the filename extension in place when `NeverShowExt` is set on the
/// extension/ProgID, or when `SHELLSTATE.fShowExtensions` is clear for a known
/// registered extension without `AlwaysShowExt`. Preserves dot-only names where
/// the extension starts at `path` itself (e.g. `".txt"`).
pub unsafe extern "win64" fn HideExtension(path: LPWSTR) -> HRESULT {
    let units = match read_wide_checked(path, MAX_WIDE_INPUT) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    let ext_idx = find_extension_index(&units);
    // No extension, or filename starts directly with '.' (ext == pszPath).
    if ext_idx >= units.len() || ext_idx == 0 {
        return S_OK;
    }

    let ext = String::from_utf16_lossy(&units[ext_idx..]);
    let (known, never_show, always_show) = query_extension_visibility(&ext);
    let show = if never_show {
        false
    } else if shell_shows_extensions() {
        true
    } else if always_show || !known {
        true
    } else {
        false
    };

    if !show {
        let dot_ptr = path.add(ext_idx);
        if !shell32::accessible(dot_ptr, 1, true) {
            return HRESULT_ACCESS_DENIED;
        }
        dot_ptr.write_unaligned(0);
    }
    S_OK
}

/// `windows.storage.dll!GetThreadFlags` (ordinal 237, RVA `0xd84a0`).
///
/// Zeroes `*flags_out` and writes `tls_flags & mask` for the current thread.
/// Returns `S_OK` with `0` before `SetThreadFlags` has allocated the TLS slot.
pub unsafe extern "win64" fn GetThreadFlags(mask: DWORD, flags_out: *mut DWORD) -> HRESULT {
    if flags_out.is_null() || !shell32::accessible(flags_out, 1, true) {
        return E_POINTER;
    }
    flags_out.write_unaligned(0);

    let slot = THREAD_FLAGS_TLS.load(Ordering::Acquire);
    if slot == TLS_INIT_FAILED {
        return E_FAIL;
    }
    if slot == TLS_OUT_OF_INDEXES {
        return S_OK;
    }
    let raw = kernel32::threads::TlsGetValue(slot) as usize as u32;
    let err_code = kernel32::process::GetLastError();
    if err_code != 0 {
        return hresult_from_win32(err_code);
    }
    flags_out.write_unaligned(raw & mask);
    S_OK
}

/// `windows.storage.dll!SetThreadFlags` (ordinal 582, RVA `0x326960`).
///
/// Lazily allocates the shared TLS index and updates the current thread's flags
/// to `(old_flags & !mask) | flags`.
pub unsafe extern "win64" fn SetThreadFlags(mask: DWORD, flags: DWORD) -> HRESULT {
    let mut slot = THREAD_FLAGS_TLS.load(Ordering::Acquire);
    if slot == TLS_OUT_OF_INDEXES {
        let allocated = kernel32::threads::TlsAlloc();
        if allocated == TLS_OUT_OF_INDEXES {
            return E_FAIL;
        }
        match THREAD_FLAGS_TLS.compare_exchange(
            TLS_OUT_OF_INDEXES,
            allocated,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => slot = allocated,
            Err(existing) => {
                kernel32::threads::TlsFree(allocated);
                slot = existing;
            }
        }
    }

    if slot == TLS_INIT_FAILED {
        return E_FAIL;
    }
    let old = kernel32::threads::TlsGetValue(slot) as usize as u32;
    let err_code = kernel32::process::GetLastError();
    if err_code != 0 {
        return hresult_from_win32(err_code);
    }
    let updated = (old & !mask) | flags;
    if kernel32::threads::TlsSetValue(slot, updated as i32 as isize as *mut c_void) == FALSE {
        return hresult_from_known_last_error();
    }
    S_OK
}

/// `windows.storage.dll!IsNameListedUnderKey` (ordinal 316, RVA `0x36cca0`).
///
/// Opens `HKCU\<subkey>` read-only, enumerates its values, resolves each value's
/// string data via `SHLoadIndirectString` (falling back to the raw value text on
/// failure), and compares case-insensitively against `name`.
pub unsafe extern "win64" fn IsNameListedUnderKey(name: LPCWSTR, subkey: LPCWSTR) -> BOOL {
    let Ok(name_units) = read_wide_checked(name, MAX_WIDE_INPUT) else {
        return FALSE;
    };
    let Ok(subkey_units) = read_wide_checked(subkey, MAX_WIDE_INPUT) else {
        return FALSE;
    };
    let mut name_z = name_units;
    name_z.push(0);
    let mut subkey_z = subkey_units;
    subkey_z.push(0);

    let mut key: HANDLE = null_mut();
    if advapi32::RegOpenKeyExW(HKCU, subkey_z.as_ptr(), 0, KEY_READ, &mut key) != err::ERROR_SUCCESS
    {
        return FALSE;
    }

    let mut idx: u32 = 0;
    let mut found = FALSE;
    loop {
        let mut val_name = [0u16; 256];
        let mut cch: u32 = 256;
        let mut ty: u32 = 0;
        let mut data = [0u8; 512];
        let mut cb: u32 = 512;

        let status = advapi32::RegEnumValueW(
            key,
            idx,
            val_name.as_mut_ptr(),
            &mut cch,
            null_mut(),
            &mut ty,
            data.as_mut_ptr(),
            &mut cb,
        );
        if status != err::ERROR_SUCCESS {
            break;
        }

        let unit_count = ((cb as usize) / 2).min(256);
        let mut raw_w = [0u16; 257];
        for i in 0..unit_count {
            raw_w[i] = u16::from_le_bytes([data[i * 2], data[i * 2 + 1]]);
        }
        raw_w[unit_count] = 0;

        let mut resolved = [0u16; 256];
        let hr = SHLoadIndirectString(raw_w.as_ptr(), resolved.as_mut_ptr(), 256, null_mut());
        if hr < 0 {
            let copy_len = raw_w
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(unit_count)
                .min(255);
            resolved[..copy_len].copy_from_slice(&raw_w[..copy_len]);
            resolved[copy_len] = 0;
        }

        if kernel32::string::CompareStringOrdinal(resolved.as_ptr(), -1, name_z.as_ptr(), -1, TRUE)
            == CSTR_EQUAL
        {
            found = TRUE;
            break;
        }
        idx = idx.wrapping_add(1);
    }

    advapi32::RegCloseKey(key);
    found
}

/// `windows.storage.dll` ordinal `#850` (`PathComparePaths`, RVA `0x67680`).
///
/// Compares `parent_or_csidl` (either a `CSIDL` integer `< 0x10000`, resolved
/// via `SHGetFolderPathW(..., csidl | CSIDL_FLAG_DONT_VERIFY, ...)`, or a wide
/// path string) against `child`. Returns `PCP_FAIL` (1), `PCP_EQUAL` (2),
/// `PCP_DESCENDANT` (8), or `PCP_DESCENDANT | PCP_CHILD` (12).
pub(super) unsafe extern "win64" fn path_compare_paths(
    parent_or_csidl: LPCWSTR,
    child: LPCWSTR,
) -> DWORD {
    let Ok(child_units) = read_wide_checked(child, MAX_WIDE_INPUT) else {
        return PCP_FAIL;
    };

    let parent_units = if (parent_or_csidl as usize) < 0x10000 {
        let csidl = (parent_or_csidl as usize as i32) | CSIDL_FLAG_DONT_VERIFY;
        let mut buf = [0u16; C_FILE_NAME_CAP];
        let hr = shell32::SHGetFolderPathW(null_mut(), csidl, null_mut(), 0, buf.as_mut_ptr());
        if hr < 0 {
            return PCP_FAIL;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        buf[..len].to_vec()
    } else {
        match read_wide_checked(parent_or_csidl, MAX_WIDE_INPUT) {
            Ok(u) => u,
            Err(_) => return PCP_FAIL,
        }
    };

    let mut len1 = parent_units.len();
    if len1 > 0 && parent_units[len1 - 1] == b'\\' as u16 {
        len1 -= 1;
    }
    let mut len2 = child_units.len();
    if len2 > 0 && child_units[len2 - 1] == b'\\' as u16 {
        len2 -= 1;
    }

    if len1 > len2 {
        return PCP_FAIL;
    }
    // Must match at full length or right before a backslash boundary in child.
    let child_at_len1 = child_units.get(len1).copied().unwrap_or(0);
    let boundary_len = if child_at_len1 == b'\\' as u16 {
        len1
    } else {
        len2
    };
    if boundary_len != len1 {
        return PCP_FAIL;
    }

    if kernel32::string::CompareStringOrdinal(
        child_units.as_ptr(),
        len1 as i32,
        parent_units.as_ptr(),
        len1 as i32,
        TRUE,
    ) != CSTR_EQUAL
    {
        return PCP_FAIL;
    }

    if len1 >= len2 {
        return PCP_EQUAL;
    }
    if child_units[len1 + 1..len2].contains(&(b'\\' as u16)) {
        PCP_DESCENDANT
    } else {
        PCP_DESCENDANT | PCP_CHILD
    }
}

fn is_braced_guid(units: &[u16]) -> bool {
    if units.len() != 38 || units[0] != b'{' as u16 || units[37] != b'}' as u16 {
        return false;
    }
    for (i, &u) in units.iter().enumerate().take(37).skip(1) {
        if matches!(i, 9 | 14 | 19 | 24) {
            if u != b'-' as u16 {
                return false;
            }
        } else if u > 0x7f || !(u as u8).is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn split_filename_and_extension(
    desired: &[u16],
    attributes: DWORD,
) -> Result<(Vec<u16>, Vec<u16>), HRESULT> {
    if desired.len() >= C_FILE_NAME_CAP {
        return Err(HRESULT_FILENAME_EXCED_RANGE);
    }
    let ext_idx = find_extension_index(desired);
    if ext_idx < desired.len() && desired[ext_idx] == b'.' as u16 {
        let split = if (attributes & FILE_ATTRIBUTE_DIRECTORY) == 0 {
            true
        } else {
            // Directories only split on CLSID folder extensions (".{GUID}").
            is_braced_guid(&desired[ext_idx + 1..])
        };
        if split {
            return Ok((desired[..ext_idx].to_vec(), desired[ext_idx..].to_vec()));
        }
    }
    Ok((desired.to_vec(), Vec::new()))
}

unsafe fn load_name_template(template_type: UINT) -> String {
    let (value_name, fallback) = match template_type {
        0 => ("ShortcutNameTemplate", "%s - Shortcut"),
        1 => ("CopyNameTemplate", "%s - Copy"),
        2 => ("RenameNameTemplate", "%s ()"),
        _ => return String::new(),
    };

    let reg_raw = reg_read_string(HKCU, NAMING_TEMPLATES_KEY, Some(value_name))
        .or_else(|| reg_read_string(HKLM, NAMING_TEMPLATES_KEY, Some(value_name)));
    if let Some(raw) = reg_raw {
        let raw_w = to_wide_z(&raw);
        let mut resolved = [0u16; 128];
        if SHLoadIndirectString(raw_w.as_ptr(), resolved.as_mut_ptr(), 128, null_mut()) >= 0 {
            let len = resolved
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(resolved.len());
            return String::from_utf16_lossy(&resolved[..len]);
        }
    }
    fallback.to_string()
}

fn build_candidate_name(
    base: &[u16],
    ext: &[u16],
    template: &str,
    index: u32,
) -> Result<Vec<u16>, HRESULT> {
    let fmt = if index == 0 {
        "%s".to_string()
    } else if let Some(pos) = template.find("()") {
        format!("{}({index}){}", &template[..pos], &template[pos + 2..])
    } else {
        format!("{template} ({index})")
    };

    // Match BuildName: substitute the first `%s` with `base` (truncating `base`
    // down to at least 1 code unit if needed to stay within MAX_PATH = 260).
    let fmt_units: Vec<u16> = fmt.encode_utf16().collect();
    let pct_s_pos = fmt_units
        .windows(2)
        .position(|w| w[0] == b'%' as u16 && w[1] == b's' as u16);

    let mut out = Vec::with_capacity(C_FILE_NAME_CAP);
    if let Some(pos) = pct_s_pos {
        let overhead = (fmt_units.len() - 2) + ext.len();
        let mut base_len = base.len();
        if overhead + base_len > C_FILE_NAME_CAP {
            let avail = C_FILE_NAME_CAP.saturating_sub(overhead).max(1);
            base_len = base_len.min(avail);
            if overhead + base_len > C_FILE_NAME_CAP {
                return Err(E_FAIL);
            }
        }
        out.extend_from_slice(&fmt_units[..pos]);
        out.extend_from_slice(&base[..base_len]);
        out.extend_from_slice(&fmt_units[pos + 2..]);
        out.extend_from_slice(ext);
    } else {
        if fmt_units.len() + ext.len() > C_FILE_NAME_CAP {
            return Err(E_FAIL);
        }
        out.extend_from_slice(&fmt_units);
        out.extend_from_slice(ext);
    }
    Ok(out)
}

unsafe fn alloc_cotask_wide(units: &[u16]) -> Result<LPWSTR, HRESULT> {
    let bytes = (units.len() + 1).checked_mul(2).ok_or(E_OUTOFMEMORY)?;
    let mem = CoTaskMemAlloc(bytes) as LPWSTR;
    if mem.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    for (i, &u) in units.iter().enumerate() {
        mem.add(i).write_unaligned(u);
    }
    mem.add(units.len()).write_unaligned(0);
    Ok(mem)
}

/// `windows.storage.dll` ordinal `#913` (`CreateUniqueName`, RVA `0x200d80`).
///
/// Generates a CoTaskMem-allocated filename unique within `parent` (`IShellItem*`).
/// Splits `desired_name` honoring directory vs file extension rules, first
/// queries `parent->BindToHandler(NULL, &BHID_UNIQUE_NAME, &IID_UNIQUE_NAME, ...)`,
/// and falls back to probing `n = 0, 2..999` via `SHCreateItemFromRelativeName`.
pub(super) unsafe extern "win64" fn create_unique_name(
    parent: *mut c_void,
    desired_name: LPCWSTR,
    attributes: DWORD,
    template_type: UINT,
    unique_name_out: *mut LPWSTR,
) -> HRESULT {
    if unique_name_out.is_null() || !shell32::accessible(unique_name_out, 1, true) {
        return E_POINTER;
    }
    write_null_out(unique_name_out);
    if !readable_iface(parent, 6) {
        return E_INVALIDARG;
    }

    let desired = match read_wide_checked(desired_name, MAX_WIDE_INPUT) {
        Ok(u) if !u.is_empty() => u,
        Ok(_) => return E_INVALIDARG,
        Err(hr) => return hr,
    };

    let template = load_name_template(template_type);
    let (base, ext) = match split_filename_and_extension(&desired, attributes) {
        Ok(parts) => parts,
        Err(hr) => return hr,
    };

    let mut base_z = base.clone();
    base_z.push(0);
    let mut ext_z = ext.clone();
    ext_z.push(0);
    let template_z = to_wide_z(&template);

    // Step 1: Delegate to parent's unique-name handler if BindToHandler provides one.
    let mut handler: *mut c_void = null_mut();
    let bhid_bytes = BHID_UNIQUE_NAME.to_bytes();
    let iid_bytes = IID_UNIQUE_NAME.to_bytes();
    let bind_hr = com_call_slot_raw(
        parent,
        3, // IShellItem::BindToHandler
        &[
            0,
            bhid_bytes.as_ptr() as u64,
            iid_bytes.as_ptr() as u64,
            &mut handler as *mut *mut c_void as u64,
        ],
    )
    .map_or(E_FAIL, |v| v as HRESULT);

    if bind_hr >= 0 && !handler.is_null() {
        let mut custom_out: LPWSTR = null_mut();
        let custom_hr = if readable_iface(handler, 7) {
            com_call_slot_raw(
                handler,
                6, // slot 0x30: CreateUniqueName(base, ext, template, out)
                &[
                    base_z.as_ptr() as u64,
                    ext_z.as_ptr() as u64,
                    template_z.as_ptr() as u64,
                    &mut custom_out as *mut LPWSTR as u64,
                ],
            )
            .map_or(E_FAIL, |v| v as HRESULT)
        } else {
            E_FAIL
        };
        com_call_release(handler);
        if custom_hr >= 0 {
            if custom_out.is_null() {
                return E_FAIL;
            }
            unique_name_out.write_unaligned(custom_out);
            return custom_hr;
        }
        if !custom_out.is_null() {
            CoTaskMemFree(custom_out.cast());
        }
        if custom_hr != E_NOTIMPL {
            return custom_hr;
        }
    }

    // Verify parent exposes a filesystem path before probing relative items so
    // an invalid/non-filesystem IShellItem fails honestly rather than masking errors.
    let mut parent_path: LPWSTR = null_mut();
    let path_hr = com_call_slot(
        parent,
        5, // IShellItem::GetDisplayName
        SIGDN_FILESYSPATH,
        &mut parent_path as *mut LPWSTR as u64,
        0,
    );
    if path_hr < 0 || parent_path.is_null() {
        return if path_hr < 0 { path_hr } else { E_FAIL };
    }
    CoTaskMemFree(parent_path.cast());

    // Step 2: Default collision loop probing n = 0, then 2..1000.
    let item_iid = IID_IShellItem.to_bytes();
    let mut n: u32 = 0;
    while n < 1000 {
        if let Ok(candidate) = build_candidate_name(&base, &ext, &template, n) {
            let mut candidate_z = candidate.clone();
            candidate_z.push(0);
            let mut existing: *mut c_void = null_mut();
            let probe_hr = shell32::SHCreateItemFromRelativeName(
                parent,
                candidate_z.as_ptr(),
                null_mut(),
                item_iid.as_ptr(),
                &mut existing,
            );
            if probe_hr >= 0 {
                if !existing.is_null() {
                    com_call_release(existing);
                }
            } else if probe_hr == HRESULT_FILE_NOT_FOUND {
                return match alloc_cotask_wide(&candidate) {
                    Ok(ptr) => {
                        unique_name_out.write_unaligned(ptr);
                        S_OK
                    }
                    Err(hr) => hr,
                };
            } else {
                return probe_hr;
            }
        }
        n = if n == 0 { 2 } else { n + 1 };
    }
    E_FAIL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::from_wide;
    use std::sync::atomic::AtomicU32 as TestAtomicU32;
    use std::sync::OnceLock;

    static TEST_SEQ: TestAtomicU32 = TestAtomicU32::new(1);

    fn unique_vfs_dir(tag: &str) -> (String, crate::path::tests::TempMount) {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let win = format!(
            r"C:\windows\temp\ws_sp_{tag}_{}_{}",
            std::process::id(),
            seq
        );
        let mount = crate::path::tests::temp_mount(&win);
        (win, mount)
    }

    unsafe fn set_reg_sz(root: HANDLE, subkey: &str, name: Option<&str>, value: &str) {
        let mut hkey: HANDLE = null_mut();
        let sub_w = to_wide_z(subkey);
        let st = advapi32::RegCreateKeyExW(
            root,
            sub_w.as_ptr(),
            0,
            null_mut(),
            0,
            0x000F_003F, // KEY_ALL_ACCESS
            null_mut(),
            &mut hkey,
            null_mut(),
        );
        assert_eq!(st, err::ERROR_SUCCESS);
        let name_w = name.map(to_wide_z);
        let name_ptr = name_w.as_ref().map_or(null(), |v| v.as_ptr());
        let val_w = to_wide_z(value);
        let st = advapi32::RegSetValueExW(
            hkey,
            name_ptr,
            0,
            REG_SZ,
            val_w.as_ptr().cast::<u8>(),
            (val_w.len() * 2) as u32,
        );
        assert_eq!(st, err::ERROR_SUCCESS);
        advapi32::RegCloseKey(hkey);
    }

    #[test]
    fn thread_flags_per_thread_isolation_and_unaligned_out() {
        unsafe {
            assert_eq!(GetThreadFlags(0xFF, null_mut()), E_POINTER);

            let mut orig: DWORD = 0;
            assert_eq!(GetThreadFlags(u32::MAX, &mut orig), S_OK);

            // Set bits 0x05, update masked subset 0x03 -> 0x02, leaving bit 0x04 intact.
            assert_eq!(SetThreadFlags(0x0F, 0x05), S_OK);
            let mut raw = [0xAAu8; 6];
            let unaligned = raw.as_mut_ptr().add(1).cast::<DWORD>();
            assert_eq!(GetThreadFlags(0x0F, unaligned), S_OK);
            assert_eq!((raw[0], raw[5]), (0xAA, 0xAA));
            assert_eq!(unaligned.read_unaligned(), 0x05);

            assert_eq!(SetThreadFlags(0x03, 0x02), S_OK);
            let mut got: DWORD = 0;
            assert_eq!(GetThreadFlags(0x0F, &mut got), S_OK);
            assert_eq!(got, 0x06);
            assert_eq!(GetThreadFlags(0x02, &mut got), S_OK);
            assert_eq!(got, 0x02);

            // Separate thread starts with zero flags and mutates independently.
            let worker_ok = std::thread::spawn(|| {
                let mut f: DWORD = 0xDEAD_BEEF;
                assert_eq!(GetThreadFlags(u32::MAX, &mut f), S_OK);
                assert_eq!(f, 0);
                assert_eq!(SetThreadFlags(0xF0, 0xA0), S_OK);
                assert_eq!(GetThreadFlags(0xFF, &mut f), S_OK);
                assert_eq!(f, 0xA0);
                true
            })
            .join()
            .unwrap();
            assert!(worker_ok);

            // Main thread's flags are unaffected by worker thread.
            assert_eq!(GetThreadFlags(0xFF, &mut got), S_OK);
            assert_eq!(got & 0x0F, 0x06);

            assert_eq!(SetThreadFlags(u32::MAX, orig), S_OK);
        }
    }

    #[test]
    fn find_data_for_path_and_by_handle_positive_negative_and_unaligned() {
        unsafe {
            let (win_dir, mount) = unique_vfs_dir("find");
            let host_dir = &mount.root;
            let file_win = format!(r"{win_dir}\MixedCase.dat");
            let file_host = host_dir.join("MixedCase.dat");
            std::fs::write(&file_host, b"hello world!").unwrap();

            // Negative pointer / missing path checks.
            let path_w = to_wide_z(&file_win);
            assert_eq!(
                GetFindDataForPath(path_w.as_ptr(), 0, null_mut()),
                E_POINTER
            );
            assert_eq!(
                GetFindDataFromFileInformationByHandle(path_w.as_ptr(), null_mut(), null_mut()),
                E_POINTER
            );
            let mut fd = [0xCCu8; FIND_DATA_EX_SIZE];
            assert_eq!(GetFindDataForPath(null(), 0, fd.as_mut_ptr()), E_INVALIDARG);
            let missing_w = to_wide_z(&format!(r"{win_dir}\does_not_exist.dat"));
            assert_eq!(
                GetFindDataForPath(missing_w.as_ptr(), 0, fd.as_mut_ptr()),
                HRESULT_FILE_NOT_FOUND
            );
            let bad_parent_w = to_wide_z(&format!(r"{win_dir}\no_dir\file.dat"));
            assert_eq!(
                GetFindDataForPath(bad_parent_w.as_ptr(), 0, fd.as_mut_ptr()),
                HRESULT_PATH_NOT_FOUND
            );

            // Unaligned 0x268-byte buffer with trailing spaces & different casing.
            let mut raw = vec![0x5Au8; FIND_DATA_EX_SIZE + 2];
            let unaligned = raw.as_mut_ptr().add(1);
            let spaced_lower = to_wide_z(&format!(r"  {win_dir}\mixedcase.dat   "));
            assert_eq!(
                GetFindDataForPath(spaced_lower.as_ptr(), 0, unaligned),
                S_OK
            );
            assert_eq!((raw[0], raw[FIND_DATA_EX_SIZE + 1]), (0x5A, 0x5A));
            let size_lo = unaligned.add(32).cast::<u32>().read_unaligned();
            let file_id = unaligned.add(FILE_ID_OFFSET).cast::<u64>().read_unaligned();
            let cname = from_wide(unaligned.add(C_FILE_NAME_OFFSET).cast::<u16>());
            assert_eq!(size_lo, 12);
            assert_ne!(file_id, 0);
            assert_eq!(cname, "MixedCase.dat");

            // GetFindDataFromFileInformationByHandle returns open handle when requested.
            let mut handle_raw = [0x77u8; std::mem::size_of::<HANDLE>() + 2];
            let unaligned_h = handle_raw.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(
                GetFindDataFromFileInformationByHandle(path_w.as_ptr(), unaligned_h, unaligned),
                S_OK
            );
            assert_eq!(
                (handle_raw[0], handle_raw[std::mem::size_of::<HANDLE>() + 1]),
                (0x77, 0x77)
            );
            let h = unaligned_h.read_unaligned();
            assert!(!h.is_null() && h != INVALID_HANDLE_VALUE);
            assert_eq!(unaligned.add(32).cast::<u32>().read_unaligned(), 12);
            assert_eq!(
                unaligned.add(FILE_ID_OFFSET).cast::<u64>().read_unaligned(),
                file_id
            );
            assert_eq!(
                from_wide(unaligned.add(C_FILE_NAME_OFFSET).cast::<u16>()),
                "MixedCase.dat"
            );
            assert_ne!(kernel32::threads::CloseHandle(h), FALSE);

            // Missing file leaves *handle_out == NULL.
            let mut h_missing: HANDLE = 0x1234usize as HANDLE;
            assert!(
                GetFindDataFromFileInformationByHandle(
                    missing_w.as_ptr(),
                    &mut h_missing,
                    fd.as_mut_ptr()
                ) < 0
            );
            assert!(h_missing.is_null());

        }
    }

    #[test]
    fn hide_extension_respects_shellstate_and_registry_flags() {
        unsafe {
            assert_eq!(HideExtension(null_mut()), E_INVALIDARG);

            // Save current SSF_SHOWEXTENSIONS state.
            let mut saved_state = [0u32; 8];
            shell32::SHGetSetSettings(saved_state.as_mut_ptr().cast(), SSF_SHOWEXTENSIONS, FALSE);

            let pid = std::process::id();
            let ext_known = format!(".wsk{pid}");
            let prog_known = format!("WskFile{pid}");
            let ext_never = format!(".wsn{pid}");
            let prog_never = format!("WsnFile{pid}");
            let ext_always = format!(".wsa{pid}");
            let prog_always = format!("WsaFile{pid}");

            set_reg_sz(
                HKCU,
                &format!(r"Software\Classes\{ext_known}"),
                None,
                &prog_known,
            );
            set_reg_sz(
                HKCU,
                &format!(r"Software\Classes\{prog_known}"),
                None,
                "Known",
            );
            set_reg_sz(
                HKCU,
                &format!(r"Software\Classes\{ext_never}"),
                None,
                &prog_never,
            );
            set_reg_sz(
                HKCU,
                &format!(r"Software\Classes\{prog_never}"),
                Some("NeverShowExt"),
                "",
            );
            set_reg_sz(
                HKCU,
                &format!(r"Software\Classes\{ext_always}"),
                None,
                &prog_always,
            );
            set_reg_sz(
                HKCU,
                &format!(r"Software\Classes\{prog_always}"),
                Some("AlwaysShowExt"),
                "",
            );

            // 1. Hide known extensions (fShowExtensions = 0).
            let mut hide_state = [0u32; 8];
            shell32::SHGetSetSettings(hide_state.as_mut_ptr().cast(), SSF_SHOWEXTENSIONS, TRUE);

            let mut buf = to_wide_z(&format!("report{ext_known}"));
            assert_eq!(HideExtension(buf.as_mut_ptr()), S_OK);
            assert_eq!(from_wide(buf.as_ptr()), "report");

            // AlwaysShowExt keeps extension even when hiding known extensions.
            let mut buf_a = to_wide_z(&format!("keep{ext_always}"));
            assert_eq!(HideExtension(buf_a.as_mut_ptr()), S_OK);
            assert_eq!(from_wide(buf_a.as_ptr()), format!("keep{ext_always}"));

            // Unregistered extension is preserved.
            let mut buf_u = to_wide_z(&format!("mystery.wsunreg{pid}"));
            assert_eq!(HideExtension(buf_u.as_mut_ptr()), S_OK);
            assert_eq!(from_wide(buf_u.as_ptr()), format!("mystery.wsunreg{pid}"));

            // Dot-only filename (ext == pszPath) is preserved even with NeverShowExt.
            let mut buf_dot = to_wide_z(&ext_never);
            assert_eq!(HideExtension(buf_dot.as_mut_ptr()), S_OK);
            assert_eq!(from_wide(buf_dot.as_ptr()), ext_never);

            // 2. Show known extensions (fShowExtensions = 1): NeverShowExt STILL hides.
            let mut show_state = [0u32; 8];
            show_state[0] = SSF_SHOWEXTENSIONS;
            shell32::SHGetSetSettings(show_state.as_mut_ptr().cast(), SSF_SHOWEXTENSIONS, TRUE);

            let mut buf_k2 = to_wide_z(&format!("report{ext_known}"));
            assert_eq!(HideExtension(buf_k2.as_mut_ptr()), S_OK);
            assert_eq!(from_wide(buf_k2.as_ptr()), format!("report{ext_known}"));

            let mut buf_n = to_wide_z(&format!("link{ext_never}"));
            assert_eq!(HideExtension(buf_n.as_mut_ptr()), S_OK);
            assert_eq!(from_wide(buf_n.as_ptr()), "link");

            // Restore SHELLSTATE and clean up registry keys.
            shell32::SHGetSetSettings(saved_state.as_mut_ptr().cast(), SSF_SHOWEXTENSIONS, TRUE);
            for sub in [
                ext_known,
                prog_known,
                ext_never,
                prog_never,
                ext_always,
                prog_always,
            ] {
                let w = to_wide_z(&format!(r"Software\Classes\{sub}"));
                let _ = advapi32::RegDeleteTreeW(HKCU, w.as_ptr());
            }
        }
    }

    #[test]
    fn is_name_listed_under_key_matches_value_data_case_insensitively() {
        unsafe {
            let subkey = format!(r"Software\WinStoragePathTest_{}", std::process::id());
            set_reg_sz(HKCU, &subkey, Some("ItemA"), "AlphaTool.exe");
            set_reg_sz(HKCU, &subkey, Some("ItemB"), "@missing_ws_res.dll,-99");

            let sub_w = to_wide_z(&subkey);
            let hit_w = to_wide_z("ALPHATOOL.EXE");
            let fallback_w = to_wide_z("@MISSING_WS_RES.DLL,-99");
            let valname_only_w = to_wide_z("ItemA");
            let miss_w = to_wide_z("Other.exe");
            let no_key_w = to_wide_z(r"Software\WinStoragePathTest_NoSuchKey");

            assert_eq!(IsNameListedUnderKey(hit_w.as_ptr(), sub_w.as_ptr()), TRUE);
            assert_eq!(
                IsNameListedUnderKey(fallback_w.as_ptr(), sub_w.as_ptr()),
                TRUE
            );
            // Value name alone must not match value data.
            assert_eq!(
                IsNameListedUnderKey(valname_only_w.as_ptr(), sub_w.as_ptr()),
                FALSE
            );
            assert_eq!(IsNameListedUnderKey(miss_w.as_ptr(), sub_w.as_ptr()), FALSE);
            assert_eq!(
                IsNameListedUnderKey(hit_w.as_ptr(), no_key_w.as_ptr()),
                FALSE
            );
            assert_eq!(IsNameListedUnderKey(null(), sub_w.as_ptr()), FALSE);
            assert_eq!(IsNameListedUnderKey(hit_w.as_ptr(), null()), FALSE);

            let _ = advapi32::RegDeleteTreeW(HKCU, sub_w.as_ptr());
        }
    }

    #[test]
    fn ordinal_850_path_compare_paths_covers_relations_and_csidl() {
        unsafe {
            let p_root = to_wide_z(r"C:\Alpha\");
            let p_same = to_wide_z(r"c:\alpha");
            let p_child = to_wide_z(r"C:\Alpha\Beta");
            let p_child_slash = to_wide_z(r"C:\Alpha\Beta\");
            let p_deep = to_wide_z(r"C:\Alpha\Beta\Gamma.txt");
            let p_prefix = to_wide_z(r"C:\AlphaBeta");
            let p_other = to_wide_z(r"D:\Alpha");

            assert_eq!(
                path_compare_paths(p_root.as_ptr(), p_same.as_ptr()),
                PCP_EQUAL
            );
            assert_eq!(
                path_compare_paths(p_root.as_ptr(), p_child.as_ptr()),
                PCP_DESCENDANT | PCP_CHILD
            );
            assert_eq!(
                path_compare_paths(p_root.as_ptr(), p_child_slash.as_ptr()),
                PCP_DESCENDANT | PCP_CHILD
            );
            assert_eq!(
                path_compare_paths(p_root.as_ptr(), p_deep.as_ptr()),
                PCP_DESCENDANT
            );
            assert_eq!(
                path_compare_paths(p_root.as_ptr(), p_prefix.as_ptr()),
                PCP_FAIL
            );
            assert_eq!(
                path_compare_paths(p_root.as_ptr(), p_other.as_ptr()),
                PCP_FAIL
            );
            assert_eq!(path_compare_paths(p_root.as_ptr(), null()), PCP_FAIL);

            // CSIDL_WINDOWS (0x24) passed as integer resource in param 1.
            let mut win_buf = [0u16; C_FILE_NAME_CAP];
            assert_eq!(
                shell32::SHGetFolderPathW(
                    null_mut(),
                    0x24 | CSIDL_FLAG_DONT_VERIFY,
                    null_mut(),
                    0,
                    win_buf.as_mut_ptr()
                ),
                S_OK
            );
            assert_eq!(
                path_compare_paths(0x24usize as LPCWSTR, win_buf.as_ptr()),
                PCP_EQUAL
            );
            let win_sub = to_wide_z(&format!(r"{}\System32", from_wide(win_buf.as_ptr())));
            assert_eq!(
                path_compare_paths(0x24usize as LPCWSTR, win_sub.as_ptr()),
                PCP_DESCENDANT | PCP_CHILD
            );
            assert_eq!(
                path_compare_paths(0x00FFusize as LPCWSTR, win_buf.as_ptr()),
                PCP_FAIL
            );
        }
    }

    #[repr(C)]
    struct MockUniqueHandler {
        vtbl: *const usize,
    }

    #[repr(C)]
    struct MockParentItem {
        vtbl: *const usize,
        handler: *mut MockUniqueHandler,
    }

    unsafe extern "win64" fn mock_qi(
        _this: *mut c_void,
        _riid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(out);
        E_NOINTERFACE
    }
    unsafe extern "win64" fn mock_addref(_this: *mut c_void) -> u32 {
        1
    }
    unsafe extern "win64" fn mock_release(_this: *mut c_void) -> u32 {
        1
    }
    unsafe extern "win64" fn mock_bind(
        this: *mut MockParentItem,
        _pbc: *mut c_void,
        bhid: *const u8,
        iid: *const u8,
        out: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(out);
        let got_bhid = crate::com::read_guid_from_bytes(bhid);
        let got_iid = crate::com::read_guid_from_bytes(iid);
        if got_bhid == Some(BHID_UNIQUE_NAME) && got_iid == Some(IID_UNIQUE_NAME) {
            out.write_unaligned((*this).handler.cast());
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn mock_get_display(
        _this: *mut c_void,
        _sigdn: u32,
        out: *mut LPWSTR,
    ) -> HRESULT {
        write_null_out(out);
        E_FAIL
    }
    unsafe extern "win64" fn mock_handler_create(
        _this: *mut c_void,
        base: LPCWSTR,
        ext: LPCWSTR,
        _tmpl: LPCWSTR,
        out: *mut LPWSTR,
    ) -> HRESULT {
        let name = format!("{}_custom{}", from_wide(base), from_wide(ext));
        let units: Vec<u16> = name.encode_utf16().collect();
        match alloc_cotask_wide(&units) {
            Ok(ptr) => {
                out.write_unaligned(ptr);
                S_OK
            }
            Err(hr) => hr,
        }
    }

    #[test]
    fn ordinal_913_create_unique_name_filesystem_templates_and_custom_handler() {
        unsafe {
            let (win_dir, mount) = unique_vfs_dir("uniq");
            let host_dir = &mount.root;
            let dir_w = to_wide_z(&win_dir);
            let item_iid = IID_IShellItem.to_bytes();
            let mut parent: *mut c_void = null_mut();
            assert_eq!(
                shell32::SHCreateItemFromParsingName(
                    dir_w.as_ptr(),
                    null_mut(),
                    item_iid.as_ptr(),
                    &mut parent
                ),
                S_OK
            );
            assert!(!parent.is_null());

            // Negative checks.
            let note_w = to_wide_z("note.txt");
            assert_eq!(
                create_unique_name(parent, note_w.as_ptr(), 0, 2, null_mut()),
                E_POINTER
            );
            let mut out: LPWSTR = 0x1234usize as LPWSTR;
            assert_eq!(
                create_unique_name(null_mut(), note_w.as_ptr(), 0, 2, &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());
            let empty_w = to_wide_z("");
            assert_eq!(
                create_unique_name(parent, empty_w.as_ptr(), 0, 2, &mut out),
                E_INVALIDARG
            );
            let too_long_w = to_wide_z(&"a".repeat(260));
            assert_eq!(
                create_unique_name(parent, too_long_w.as_ptr(), 0, 2, &mut out),
                HRESULT_FILENAME_EXCED_RANGE
            );

            // 1. No collision -> exact desired name.
            assert_eq!(
                create_unique_name(parent, note_w.as_ptr(), 0, 2, &mut out),
                S_OK
            );
            assert_eq!(from_wide(out), "note.txt");
            CoTaskMemFree(out.cast());

            // 2. Collision skips n=1 and produces "note (2).txt", then "note (3).txt".
            std::fs::write(host_dir.join("note.txt"), b"1").unwrap();
            assert_eq!(
                create_unique_name(parent, note_w.as_ptr(), 0, 2, &mut out),
                S_OK
            );
            assert_eq!(from_wide(out), "note (2).txt");
            CoTaskMemFree(out.cast());

            std::fs::write(host_dir.join("note (2).txt"), b"2").unwrap();
            assert_eq!(
                create_unique_name(parent, note_w.as_ptr(), 0, 2, &mut out),
                S_OK
            );
            assert_eq!(from_wide(out), "note (3).txt");
            CoTaskMemFree(out.cast());

            // 3. Copy template (type 1) -> "note - Copy (2).txt".
            assert_eq!(
                create_unique_name(parent, note_w.as_ptr(), 0, 1, &mut out),
                S_OK
            );
            assert_eq!(from_wide(out), "note - Copy (2).txt");
            CoTaskMemFree(out.cast());

            // 4. Directory with dots does not split at ".1" (FILE_ATTRIBUTE_DIRECTORY).
            std::fs::create_dir(host_dir.join("Rel.1")).unwrap();
            let dir_name_w = to_wide_z("Rel.1");
            assert_eq!(
                create_unique_name(
                    parent,
                    dir_name_w.as_ptr(),
                    FILE_ATTRIBUTE_DIRECTORY,
                    2,
                    &mut out
                ),
                S_OK
            );
            assert_eq!(from_wide(out), "Rel.1 (2)");
            CoTaskMemFree(out.cast());

            // 5. Directory with CLSID extension splits before ".{GUID}".
            let clsid_dir = "Tools.{ED7BA470-8E54-465E-825C-99712043E01C}";
            std::fs::create_dir(host_dir.join(clsid_dir)).unwrap();
            let clsid_w = to_wide_z(clsid_dir);
            assert_eq!(
                create_unique_name(
                    parent,
                    clsid_w.as_ptr(),
                    FILE_ATTRIBUTE_DIRECTORY,
                    2,
                    &mut out
                ),
                S_OK
            );
            assert_eq!(
                from_wide(out),
                "Tools (2).{ED7BA470-8E54-465E-825C-99712043E01C}"
            );
            CoTaskMemFree(out.cast());

            // 6. Custom BindToHandler unique-name provider delegation.
            static HANDLER_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
            let h_vtbl = crate::com::register_vtable_once(&HANDLER_VTBL, || {
                [
                    mock_qi as *const () as usize,
                    mock_addref as *const () as usize,
                    mock_release as *const () as usize,
                    0,
                    0,
                    0,
                    mock_handler_create as *const () as usize,
                ]
            });
            static PARENT_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
            let p_vtbl = crate::com::register_vtable_once(&PARENT_VTBL, || {
                [
                    mock_qi as *const () as usize,
                    mock_addref as *const () as usize,
                    mock_release as *const () as usize,
                    mock_bind as *const () as usize,
                    0,
                    mock_get_display as *const () as usize,
                ]
            });
            let mut mock_h = MockUniqueHandler { vtbl: h_vtbl };
            let mut mock_p = MockParentItem {
                vtbl: p_vtbl,
                handler: &mut mock_h,
            };
            assert_eq!(
                create_unique_name(
                    (&mut mock_p as *mut MockParentItem).cast(),
                    note_w.as_ptr(),
                    0,
                    2,
                    &mut out
                ),
                S_OK
            );
            assert_eq!(from_wide(out), "note_custom.txt");
            CoTaskMemFree(out.cast());

            // 7. Non-filesystem IShellItem without BindToHandler support fails cleanly.
            static FAIL_PARENT_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
            unsafe extern "win64" fn fail_bind(
                _this: *mut c_void,
                _pbc: *mut c_void,
                _bhid: *const u8,
                _iid: *const u8,
                out: *mut *mut c_void,
            ) -> HRESULT {
                write_null_out(out);
                E_NOINTERFACE
            }
            let fp_vtbl = crate::com::register_vtable_once(&FAIL_PARENT_VTBL, || {
                [
                    mock_qi as *const () as usize,
                    mock_addref as *const () as usize,
                    mock_release as *const () as usize,
                    fail_bind as *const () as usize,
                    0,
                    mock_get_display as *const () as usize,
                ]
            });
            let mut fail_p = MockParentItem {
                vtbl: fp_vtbl,
                handler: null_mut(),
            };
            out = 0x1234usize as LPWSTR;
            assert_eq!(
                create_unique_name(
                    (&mut fail_p as *mut MockParentItem).cast(),
                    note_w.as_ptr(),
                    0,
                    2,
                    &mut out
                ),
                E_FAIL
            );
            assert!(out.is_null());

            com_call_release(parent);
        }
    }
}
