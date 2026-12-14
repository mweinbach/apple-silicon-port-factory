//! Retail-verified guest-local `setupapi.dll` legacy MultiSz and string-table
//! helpers replacing Wine 12 stubs.
//!
//! Static ABI and behavioral contracts verified via read-only `llvm-objdump -d`
//! against Microsoft x64 `setupapi.dll` (`reference-4tnm65u4/setupapi.dll`) and
//! its public PDB symbols (`cv-j7ql1cir/setupapi.pdb`):
//! - `FreeStringArray`: verified against `pSetupFreeStringArray` (RVA `0x40d1c`,
//!   `0x180040d1c..0x180040d80`; ReactOS `setupapi.spec` `-version=0x501-0x502`).
//!   Frees `StringCount` `MyMalloc`-owned wide-string entries and then frees the
//!   outer pointer array via `MyFree`, pairing with `QueryMultiSzValueToArray`.
//! - `LookUpStringInTable`: verified against `LookUpStringInTable` (RVA `0x4a0cc`,
//!   `0x18004a0cc..0x18004a142`). Walks a NULL-terminated array of 16-byte Win64
//!   `STRING_TO_DATA` records (`{ PCWSTR String; UINT_PTR Data; }`), compares
//!   entries case-insensitively with `_wcsicmp`, writes the 64-bit `Data` payload
//!   on match, and returns `TRUE`/`FALSE` without modifying `*Data` on miss.
//! - `DelimStringToMultiSz`: verified against `DelimStringToMultiSz` (RVA
//!   `0x33ce4`, `0x180033ce4..0x180033ea5`; prologue `movw %r8w, 0x18(%rax)`
//!   confirms `(PWSTR String, DWORD StringSize, WCHAR Delim) -> DWORD`). Converts
//!   a delimited wide string in place into a double-NUL-terminated MultiSz with
//!   double-quote stripping, `CT_CTYPE1` `C1_SPACE` leading/trailing whitespace
//!   trimming, empty-token elision, and count `1` (`\0\0`) on empty input.
//! - `MultiSzFromSearchControl`: verified against `MultiSzFromSearchControl`
//!   (RVA `0x33750`, `0x180033750..0x180033cdc`). Resolves guest search lists for
//!   `0xFFFFFFFF` (`HKLM\Software\Microsoft\Windows\CurrentVersion\DevicePath`
//!   `REG_SZ`/`REG_EXPAND_SZ` split on `;`, env-expanded, trailing `\` trimmed,
//!   falling back to `C:\Windows\inf`), `0xFFFFFFFE` (`[C:\Windows\inf]`),
//!   `INFINFO_DEFAULT_SEARCH` (`3`: `[C:\Windows\inf, C:\Windows\system32]`), and
//!   `INFINFO_REVERSE_DEFAULT_SEARCH` (`4`: `[C:\Windows\system32, C:\Windows\inf]`).
//!
//! Withheld stubs (left unwired as preserved Wine 12 exception thunks):
//! - `AppendStringToMultiSz` / `pSetupAppendStringToMultiSz`: absent from retail
//!   Win10/11 exports (only private 6-arg `_AppendStringToMultiSz` at `0xb6c38`
//!   exists); no authoritative x64 binary or header corroborates the legacy
//!   exported parameter list.
//! - `ReadAsciiOrUnicodeTextFile` / `DestroyTextFileReadBuffer`: removed from
//!   retail x64 `setupapi.dll` and `spinf.dll`; no authoritative Win64 ABI or
//!   buffer struct layout exists.
//! - `MemoryInitialize`: removed from retail x64 exports; no authoritative Win64
//!   export ABI exists and the runtime heap is already initialized.
//! - `OutOfMemory`: retail `pSetupOutOfMemory` (ord 652, RVA `0xad260`) is a
//!   UI-only modal `MessageBoxW` wrapper (`0x11010`) suppressed under
//!   `PSPGF_NONINTERACTIVE`, with no guest-local state effect.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::mem::size_of;
use std::ptr::null_mut;

use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::kernel32::memory::read_terminated_bytes;
use crate::kernel32::process::ExpandEnvironmentStringsW;
use crate::kernel32::string::{ctype1, C1_SPACE};
use crate::kernel32::sysinfo::{SYSTEM_DIR, WINDOWS_DIR};
use crate::strings::to_wide_z;
use crate::types::err::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, ERROR_NOT_ENOUGH_MEMORY, ERROR_SUCCESS,
};
use crate::types::{BOOL, FALSE, HANDLE, LPCWSTR, LPWSTR, TRUE};
use crate::ucrt::string::_wcsicmp;

use super::cfgmgr::accessible;
use super::set_err;
use super::strings::MyFree;

const MAX_WIDE_SCAN: usize = 32_768;
const MAX_TABLE_ENTRIES: usize = 65_536;
const MAX_DELIM_UNITS: usize = 1_048_576;
const MAX_DEVICE_PATH_BYTES: u32 = 1_048_576;
const MAX_PATH_CHARS: usize = 260;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;

const SEARCH_CONTROL_DEVICE_PATH: u32 = u32::MAX;
const SEARCH_CONTROL_INF_DIR_ONLY: u32 = u32::MAX - 1;
const INFINFO_DEFAULT_SEARCH: u32 = 3;
const INFINFO_REVERSE_DEFAULT_SEARCH: u32 = 4;

fn is_setup_whitespace(unit: u16) -> bool {
    (ctype1(unit) & C1_SPACE) != 0
}

unsafe fn read_wide_z(ptr: LPCWSTR) -> Option<Vec<u16>> {
    if ptr.is_null() {
        return None;
    }
    let raw = read_terminated_bytes::<2>(ptr as usize, MAX_WIDE_SCAN).ok()?;
    let mut units = Vec::with_capacity(raw.len() / 2 + 1);
    for pair in raw.chunks_exact(2) {
        units.push(u16::from_le_bytes([pair[0], pair[1]]));
    }
    units.push(0);
    Some(units)
}

fn delim_units_to_multisz(src: &[u16], delim: u16) -> (Vec<u16>, u32) {
    let mut out = Vec::with_capacity(src.len().saturating_add(2));
    let len = src.len();
    let mut r = 0usize;

    // Skip leading whitespace; stop on NUL.
    while r < len {
        let c = src[r];
        if c == 0 {
            out.push(0);
            out.push(0);
            return (out, 1);
        }
        if !is_setup_whitespace(c) {
            break;
        }
        r += 1;
    }
    if r >= len {
        out.push(0);
        out.push(0);
        return (out, 1);
    }

    let mut count = 0u32;
    let mut in_quotes = false;
    let mut cur_start = 0usize;
    let mut last_non_space: Option<usize> = None;

    while r < len {
        let c = src[r];
        if c == b'"' as u16 {
            in_quotes = !in_quotes;
            r += 1;
            continue;
        }
        if c == 0 || (!in_quotes && c == delim) {
            if let Some(last) = last_non_space.take() {
                out.truncate(last + 1);
                out.push(0);
                cur_start = out.len();
                count += 1;
            } else {
                out.truncate(cur_start);
            }
            if c == 0 {
                break;
            }
            // Skip whitespace immediately following the delimiter.
            r += 1;
            while r < len {
                let next = src[r];
                if next == 0 {
                    r = len;
                    break;
                }
                if !is_setup_whitespace(next) {
                    break;
                }
                r += 1;
            }
            continue;
        }
        let ws = is_setup_whitespace(c);
        let pos = out.len();
        out.push(c);
        if !ws {
            last_non_space = Some(pos);
        }
        r += 1;
    }

    if let Some(last) = last_non_space {
        out.truncate(last + 1);
        out.push(0);
        count += 1;
    } else if out.is_empty() {
        out.push(0);
        count += 1;
    }
    out.push(0);
    (out, count)
}

// ============================================================================
// FreeStringArray
// ============================================================================

/// Free a `MyMalloc`-owned array of `string_count` `MyMalloc`-owned UTF-16
/// strings (such as one returned by `QueryMultiSzValueToArray`) and then free
/// the array buffer itself.
pub unsafe extern "win64" fn FreeStringArray(string_array: *mut LPWSTR, string_count: u32) {
    if string_array.is_null() || string_count > 1_048_576 {
        return;
    }
    let Some(capacity) = crate::heap::size(string_array.cast()) else {
        return;
    };
    if string_count > 0 {
        let Some(ptr_bytes) = (string_count as usize).checked_mul(size_of::<LPWSTR>()) else {
            return;
        };
        if capacity < ptr_bytes || !accessible(string_array as usize, ptr_bytes, false) {
            return;
        }
        // Snapshot before freeing. A duplicate or self-reference must not
        // release storage used by the remainder of the scan.
        let mut entries = std::collections::HashSet::new();
        for i in 0..string_count as usize {
            let elem = string_array.add(i).read_unaligned();
            if !elem.is_null()
                && (elem == string_array.cast()
                    || !entries.insert(elem)
                    || !crate::heap::is_ours(elem.cast()))
            {
                return;
            }
        }
        for elem in entries {
            MyFree(elem.cast());
        }
    } else if !accessible(string_array as usize, 1, false) {
        return;
    }
    MyFree(string_array.cast());
}

// ============================================================================
// LookUpStringInTable
// ============================================================================

/// Look up `string` (case-insensitive `_wcsicmp`) in a NULL-terminated array of
/// Win64 `STRING_TO_DATA` records (`{ PCWSTR String; UINT_PTR Data; }`),
/// writing the matched 64-bit `Data` field to `data`.
pub unsafe extern "win64" fn LookUpStringInTable(
    table: *const u8,
    string: LPCWSTR,
    data: *mut usize,
) -> BOOL {
    if table.is_null() || string.is_null() || !accessible(data as usize, size_of::<usize>(), true) {
        return FALSE;
    }
    let Some(needle) = read_wide_z(string) else {
        return FALSE;
    };
    let stride = 2 * size_of::<usize>();
    for idx in 0..MAX_TABLE_ENTRIES {
        let Some(entry_addr) = (table as usize).checked_add(idx * stride) else {
            return FALSE;
        };
        if !accessible(entry_addr, stride, false) {
            return FALSE;
        }
        let entry_str = (entry_addr as *const LPCWSTR).read_unaligned();
        if entry_str.is_null() {
            return FALSE;
        }
        let Some(entry_w) = read_wide_z(entry_str) else {
            return FALSE;
        };
        if _wcsicmp(entry_w.as_ptr(), needle.as_ptr()) == 0 {
            let payload = ((entry_addr + size_of::<usize>()) as *const usize).read_unaligned();
            data.write_unaligned(payload);
            return TRUE;
        }
    }
    FALSE
}

// ============================================================================
// DelimStringToMultiSz
// ============================================================================

/// Convert a delimited UTF-16 string in place into a double-NUL-terminated
/// MultiSz, returning the number of strings (`1` for an empty `\0\0` result).
pub unsafe extern "win64" fn DelimStringToMultiSz(
    string: LPWSTR,
    string_size: u32,
    delim: u16,
) -> u32 {
    if string.is_null() {
        set_err(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let base = string as usize;
    let limit = (string_size as usize).min(MAX_DELIM_UNITS);
    let mut src = Vec::with_capacity(limit.min(1024));
    let mut last_page = usize::MAX;
    for i in 0..limit {
        let Some(addr) = base.checked_add(i * 2) else {
            set_err(ERROR_INVALID_PARAMETER);
            return 0;
        };
        let page = addr >> 12;
        if page != last_page || ((addr + 1) >> 12) != page {
            if !accessible(addr, 2, false) {
                set_err(ERROR_INVALID_PARAMETER);
                return 0;
            }
            last_page = page;
        }
        let u = string.add(i).read_unaligned();
        src.push(u);
        if u == 0 {
            break;
        }
    }

    let (out, count) = delim_units_to_multisz(&src, delim);
    let Some(out_bytes) = out.len().checked_mul(2) else {
        set_err(ERROR_INVALID_PARAMETER);
        return 0;
    };
    if !accessible(base, out_bytes, true) {
        set_err(ERROR_INVALID_PARAMETER);
        return 0;
    }
    for (i, &u) in out.iter().enumerate() {
        string.add(i).write_unaligned(u);
    }
    count
}

// ============================================================================
// MultiSzFromSearchControl
// ============================================================================

fn inf_directory_units() -> Vec<u16> {
    format!(r"{WINDOWS_DIR}\inf").encode_utf16().collect()
}

fn system_directory_units() -> Vec<u16> {
    SYSTEM_DIR.encode_utf16().collect()
}

unsafe fn write_multisz_units(
    out: &[u16],
    return_buffer: LPWSTR,
    return_buffer_size: u32,
    required_size: *mut u32,
) -> u32 {
    let Ok(req) = u32::try_from(out.len()) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    if !required_size.is_null() {
        required_size.write_unaligned(req);
    }
    if req > return_buffer_size {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    for (i, &u) in out.iter().enumerate() {
        return_buffer.add(i).write_unaligned(u);
    }
    ERROR_SUCCESS
}

fn build_multisz_from_items(items: &[Vec<u16>]) -> Vec<u16> {
    let mut out = Vec::new();
    for item in items {
        out.extend_from_slice(item);
        out.push(0);
    }
    out.push(0);
    out
}

unsafe fn query_device_path_multisz() -> Result<Option<Vec<u16>>, u32> {
    let subkey = to_wide_z(r"Software\Microsoft\Windows\CurrentVersion");
    let value_name = to_wide_z("DevicePath");
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
        return Ok(None);
    }

    let mut ty = 0u32;
    let mut cb_data = 0u32;
    let probe_rc = RegQueryValueExW(
        hkey,
        value_name.as_ptr(),
        null_mut(),
        &mut ty,
        null_mut(),
        &mut cb_data,
    );
    if probe_rc != ERROR_SUCCESS {
        RegCloseKey(hkey);
        return Ok(None);
    }
    if ty != REG_SZ && ty != REG_EXPAND_SZ {
        RegCloseKey(hkey);
        return Ok(None);
    }
    if cb_data > MAX_DEVICE_PATH_BYTES {
        RegCloseKey(hkey);
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }

    let mut raw = vec![0u8; cb_data as usize];
    let mut read_len = cb_data;
    let read_rc = RegQueryValueExW(
        hkey,
        value_name.as_ptr(),
        null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut read_len,
    );
    RegCloseKey(hkey);
    if read_rc != ERROR_SUCCESS || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
        return Ok(None);
    }

    let used = (read_len as usize).min(raw.len());
    let mut raw_units = Vec::with_capacity(used / 2);
    for pair in raw[..used].chunks_exact(2) {
        raw_units.push(u16::from_le_bytes([pair[0], pair[1]]));
    }

    let (split, _) = delim_units_to_multisz(&raw_units, b';' as u16);
    let mut expanded_entries: Vec<Vec<u16>> = Vec::new();
    let mut pos = 0usize;
    while pos < split.len() && split[pos] != 0 {
        let rel = split[pos..]
            .iter()
            .position(|&u| u == 0)
            .unwrap_or(split.len() - pos);
        let entry = &split[pos..pos + rel];
        pos += rel + 1;

        let mut units = if ty == REG_EXPAND_SZ {
            let mut entry_z = Vec::with_capacity(entry.len() + 1);
            entry_z.extend_from_slice(entry);
            entry_z.push(0);
            let mut exp_buf = [0u16; MAX_PATH_CHARS];
            let exp_len = ExpandEnvironmentStringsW(
                entry_z.as_ptr(),
                exp_buf.as_mut_ptr(),
                MAX_PATH_CHARS as u32,
            );
            if exp_len == 0 || exp_len as usize > MAX_PATH_CHARS {
                continue;
            }
            let end = exp_buf
                .iter()
                .position(|&u| u == 0)
                .unwrap_or((exp_len as usize).saturating_sub(1));
            exp_buf[..end].to_vec()
        } else {
            if entry.len() >= MAX_PATH_CHARS {
                continue;
            }
            entry.to_vec()
        };

        if units.len() > 1 && units.last() == Some(&(b'\\' as u16)) {
            units.pop();
        }
        if !units.is_empty() {
            expanded_entries.push(units);
        }
    }

    Ok(Some(build_multisz_from_items(&expanded_entries)))
}

/// Build a guest directory search list MultiSz for `search_control`:
/// - `0xFFFFFFFF`: `HKLM\Software\Microsoft\Windows\CurrentVersion\DevicePath`
///   (falling back to `C:\Windows\inf` when absent or non-string)
/// - `0xFFFFFFFE`: `[C:\Windows\inf]`
/// - `3` (`INFINFO_DEFAULT_SEARCH`): `[C:\Windows\inf, C:\Windows\system32]`
/// - `4` (`INFINFO_REVERSE_DEFAULT_SEARCH`): `[C:\Windows\system32, C:\Windows\inf]`
pub unsafe extern "win64" fn MultiSzFromSearchControl(
    search_control: u32,
    return_buffer: LPWSTR,
    return_buffer_size: u32,
    required_size: *mut u32,
) -> u32 {
    if return_buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !required_size.is_null() && !accessible(required_size as usize, size_of::<u32>(), true) {
        return ERROR_INVALID_PARAMETER;
    }
    if return_buffer_size > 0 {
        let Some(bytes) = (return_buffer_size as usize).checked_mul(2) else {
            return ERROR_INVALID_PARAMETER;
        };
        if !accessible(return_buffer as usize, bytes, true) {
            return ERROR_INVALID_PARAMETER;
        }
    }

    let out = match search_control {
        SEARCH_CONTROL_DEVICE_PATH => match query_device_path_multisz() {
            Ok(Some(units)) => units,
            Ok(None) => build_multisz_from_items(&[inf_directory_units()]),
            Err(code) => return code,
        },
        SEARCH_CONTROL_INF_DIR_ONLY => build_multisz_from_items(&[inf_directory_units()]),
        INFINFO_DEFAULT_SEARCH => {
            build_multisz_from_items(&[inf_directory_units(), system_directory_units()])
        }
        INFINFO_REVERSE_DEFAULT_SEARCH => {
            build_multisz_from_items(&[system_directory_units(), inf_directory_units()])
        }
        _ => return ERROR_INVALID_PARAMETER,
    };

    write_multisz_units(&out, return_buffer, return_buffer_size, required_size)
}

#[cfg(test)]
mod tests {
    use std::ptr::null;
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegSetValueExW};
    use crate::kernel32::process::SetEnvironmentVariableW;
    use crate::misc::setupapi::retail::{QueryMultiSzValueToArray, SetArrayToMultiSzValue};
    use crate::misc::setupapi::strings::{DuplicateString, MyMalloc};
    use crate::strings::from_wide;

    const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
    const KEY_WRITE: u32 = 0x0002_0006;

    fn unpack_multisz(units: &[u16]) -> Vec<String> {
        let mut items = Vec::new();
        let mut pos = 0usize;
        while pos < units.len() && units[pos] != 0 {
            let rel = units[pos..]
                .iter()
                .position(|&u| u == 0)
                .unwrap_or(units.len() - pos);
            items.push(String::from_utf16_lossy(&units[pos..pos + rel]));
            pos += rel + 1;
        }
        items
    }

    struct DevicePathGuard {
        saved: Option<(u32, Vec<u8>)>,
    }

    impl DevicePathGuard {
        unsafe fn save() -> Self {
            let subkey = to_wide_z(r"Software\Microsoft\Windows\CurrentVersion");
            let val_name = to_wide_z("DevicePath");
            let mut hkey: HANDLE = null_mut();
            let mut saved = None;
            if RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_READ, &mut hkey)
                == ERROR_SUCCESS
            {
                let mut ty = 0u32;
                let mut len = 0u32;
                if RegQueryValueExW(
                    hkey,
                    val_name.as_ptr(),
                    null_mut(),
                    &mut ty,
                    null_mut(),
                    &mut len,
                ) == ERROR_SUCCESS
                {
                    let mut buf = vec![0u8; len as usize];
                    let mut got = len;
                    if RegQueryValueExW(
                        hkey,
                        val_name.as_ptr(),
                        null_mut(),
                        &mut ty,
                        buf.as_mut_ptr(),
                        &mut got,
                    ) == ERROR_SUCCESS
                    {
                        buf.truncate(got as usize);
                        saved = Some((ty, buf));
                    }
                }
                RegCloseKey(hkey);
            }
            Self { saved }
        }

        unsafe fn set_raw(&self, ty: u32, bytes: &[u8]) {
            let subkey = to_wide_z(r"Software\Microsoft\Windows\CurrentVersion");
            let val_name = to_wide_z("DevicePath");
            let mut hkey: HANDLE = null_mut();
            let mut disp = 0u32;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    subkey.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_WRITE,
                    null_mut(),
                    &mut hkey,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    val_name.as_ptr(),
                    0,
                    ty,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                ),
                ERROR_SUCCESS
            );
            RegCloseKey(hkey);
        }

        unsafe fn delete(&self) {
            let subkey = to_wide_z(r"Software\Microsoft\Windows\CurrentVersion");
            let val_name = to_wide_z("DevicePath");
            let mut hkey: HANDLE = null_mut();
            if RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_WRITE, &mut hkey)
                == ERROR_SUCCESS
            {
                let _ = RegDeleteValueW(hkey, val_name.as_ptr());
                RegCloseKey(hkey);
            }
        }
    }

    impl Drop for DevicePathGuard {
        fn drop(&mut self) {
            unsafe {
                match &self.saved {
                    Some((ty, bytes)) => self.set_raw(*ty, bytes),
                    None => self.delete(),
                }
            }
        }
    }

    #[test]
    fn free_string_array_releases_queried_and_manual_arrays_and_ignores_invalid_pointers() {
        unsafe {
            // Null and unmapped pointers do not crash.
            FreeStringArray(null_mut(), 0);
            FreeStringArray(null_mut(), 4);
            FreeStringArray(0x1000usize as *mut LPWSTR, 0);
            FreeStringArray(0x1000usize as *mut LPWSTR, 2);

            // Round-trip with SetArrayToMultiSzValue + QueryMultiSzValueToArray.
            let sub = to_wide_z(&format!(r"Software\PortText71Free_{}", std::process::id()));
            let val = to_wide_z("Items");
            let missing = to_wide_z("MissingItems");
            let a = to_wide_z("Alpha");
            let b = to_wide_z("Beta");
            let elems = [a.as_ptr(), b.as_ptr()];
            assert_eq!(
                SetArrayToMultiSzValue(
                    HKEY_CURRENT_USER,
                    sub.as_ptr(),
                    val.as_ptr(),
                    elems.as_ptr(),
                    2
                ),
                ERROR_SUCCESS
            );

            let mut arr: *mut LPWSTR = null_mut();
            let mut count = 0u32;
            assert_eq!(
                QueryMultiSzValueToArray(
                    HKEY_CURRENT_USER,
                    sub.as_ptr(),
                    val.as_ptr(),
                    &mut arr,
                    &mut count,
                    TRUE,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(count, 2);
            assert_eq!(from_wide(arr.read_unaligned()), "Alpha");
            assert_eq!(from_wide(arr.add(1).read_unaligned()), "Beta");
            FreeStringArray(arr, count);

            // Empty 0-count array from FailIfNotPresent == FALSE.
            let mut empty_arr: *mut LPWSTR = null_mut();
            let mut empty_cnt = 7u32;
            assert_eq!(
                QueryMultiSzValueToArray(
                    HKEY_CURRENT_USER,
                    sub.as_ptr(),
                    missing.as_ptr(),
                    &mut empty_arr,
                    &mut empty_cnt,
                    FALSE,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(empty_cnt, 0);
            assert!(!empty_arr.is_null());
            FreeStringArray(empty_arr, empty_cnt);

            // Manual array containing a NULL entry mixed with DuplicateString entries.
            let manual = MyMalloc((3 * size_of::<LPWSTR>()) as u32).cast::<LPWSTR>();
            assert!(!manual.is_null());
            manual.write_unaligned(DuplicateString(a.as_ptr()));
            manual.add(1).write_unaligned(null_mut());
            manual.add(2).write_unaligned(DuplicateString(b.as_ptr()));
            let first = manual.read_unaligned();
            manual.add(1).write_unaligned(first);
            FreeStringArray(manual, 3);
            assert!(crate::heap::is_ours(first.cast()));
            manual.add(1).write_unaligned(null_mut());
            FreeStringArray(manual, 4);
            assert!(crate::heap::is_ours(manual.cast()));
            FreeStringArray(manual, 3);

            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, sub.as_ptr());
        }
    }

    #[test]
    fn lookup_string_in_table_matches_case_insensitively_and_handles_unaligned_io() {
        unsafe {
            let k1 = to_wide_z("UpperFilters");
            let k2 = to_wide_z("LowerFilters");
            let k3 = to_wide_z("DeviceType");

            // Build an unaligned (offset +1) 4-entry STRING_TO_DATA table.
            let mut raw_table = [0x5au8; 1 + 4 * 16 + 1];
            let tbl = raw_table.as_mut_ptr().add(1);
            let write_entry = |idx: usize, s: LPCWSTR, v: usize| {
                let base = tbl.add(idx * 16);
                base.cast::<LPCWSTR>().write_unaligned(s);
                base.add(8).cast::<usize>().write_unaligned(v);
            };
            write_entry(0, k1.as_ptr(), 0x1122_3344_5566_7788usize);
            write_entry(1, k2.as_ptr(), 0x8877_6655_4433_2211usize);
            write_entry(2, k3.as_ptr(), 0x0000_0000_DEAD_BEEFusize);
            write_entry(3, null(), 0);

            let mut out_raw = [0xa5u8; 10];
            let odd_out = out_raw.as_mut_ptr().add(1).cast::<usize>();
            odd_out.write_unaligned(0xCAFE_BABE_0000_0001usize);

            // Positive: case-insensitive match writes full 64-bit payload.
            let q = to_wide_z("lowerfilters");
            assert_eq!(LookUpStringInTable(tbl, q.as_ptr(), odd_out), TRUE);
            assert_eq!(odd_out.read_unaligned(), 0x8877_6655_4433_2211usize);
            assert_eq!((out_raw[0], out_raw[9]), (0xa5, 0xa5));

            // Miss leaves *data unchanged.
            let miss = to_wide_z("AbsentKey");
            assert_eq!(LookUpStringInTable(tbl, miss.as_ptr(), odd_out), FALSE);
            assert_eq!(odd_out.read_unaligned(), 0x8877_6655_4433_2211usize);

            // Negative: null/invalid pointers.
            assert_eq!(LookUpStringInTable(null(), q.as_ptr(), odd_out), FALSE);
            assert_eq!(LookUpStringInTable(tbl, null(), odd_out), FALSE);
            assert_eq!(LookUpStringInTable(tbl, q.as_ptr(), null_mut()), FALSE);
            assert_eq!(
                LookUpStringInTable(0x1000usize as *const u8, q.as_ptr(), odd_out),
                FALSE
            );
        }
    }

    #[test]
    fn delim_string_to_multisz_handles_quotes_whitespace_custom_delim_and_unaligned_buf() {
        unsafe {
            assert_eq!(DelimStringToMultiSz(null_mut(), 8, b';' as u16), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

            // Standard semicolon list with quotes, empty segments, and whitespace in odd-aligned buffer.
            let input = to_wide_z("  alpha ; \"beta;gamma\" ; ;  delta  ");
            let mut raw = vec![0xc3u8; 1 + (input.len() + 2) * 2 + 1];
            let odd = raw.as_mut_ptr().add(1).cast::<u16>();
            for (i, &u) in input.iter().enumerate() {
                odd.add(i).write_unaligned(u);
            }
            let cnt = DelimStringToMultiSz(odd, input.len() as u32, b';' as u16);
            assert_eq!(cnt, 3);
            assert_eq!((raw[0], *raw.last().unwrap()), (0xc3, 0xc3));
            let mut out_units = Vec::new();
            for i in 0..input.len() + 2 {
                out_units.push(odd.add(i).read_unaligned());
            }
            assert_eq!(
                unpack_multisz(&out_units),
                vec!["alpha", "beta;gamma", "delta"]
            );

            // Custom delimiter (comma) with quoted comma.
            let mut comma = to_wide_z(" one , \"two,three\" , four ");
            comma.push(0);
            let cnt2 = DelimStringToMultiSz(comma.as_mut_ptr(), comma.len() as u32, b',' as u16);
            assert_eq!(cnt2, 3);
            assert_eq!(unpack_multisz(&comma), vec!["one", "two,three", "four"]);

            // Empty / delimiters-only input yields "\0\0" and returns 1.
            let mut blank = to_wide_z("  ; ; \"\" ");
            blank.push(0);
            let cnt3 = DelimStringToMultiSz(blank.as_mut_ptr(), blank.len() as u32, b';' as u16);
            assert_eq!(cnt3, 1);
            assert_eq!(&blank[..2], &[0, 0]);
        }
    }

    #[test]
    fn multisz_from_search_control_resolves_defaults_and_device_path_expansion() {
        let _guard = unsafe { DevicePathGuard::save() };
        let env_name = to_wide_z("GUEST_DEVICE_PATH_ROOT");
        let env_val = to_wide_z(r"C:\GuestText71");
        unsafe {
            assert_eq!(
                SetEnvironmentVariableW(env_name.as_ptr(), env_val.as_ptr()),
                TRUE
            );

            // Negative: null ReturnBuffer and invalid SearchControl.
            let mut req = 0x5555u32;
            let mut dummy = [0u16; 8];
            assert_eq!(
                MultiSzFromSearchControl(INFINFO_DEFAULT_SEARCH, null_mut(), 8, &mut req),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                MultiSzFromSearchControl(5, dummy.as_mut_ptr(), 8, &mut req),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(req, 0x5555);

            // INFINFO_DEFAULT_SEARCH (3): probe then read.
            assert_eq!(
                MultiSzFromSearchControl(INFINFO_DEFAULT_SEARCH, dummy.as_mut_ptr(), 0, &mut req),
                ERROR_INSUFFICIENT_BUFFER
            );
            let expected_default = vec![format!(r"{WINDOWS_DIR}\inf"), SYSTEM_DIR.to_string()];
            let mut buf = vec![0u16; req as usize];
            assert_eq!(
                MultiSzFromSearchControl(
                    INFINFO_DEFAULT_SEARCH,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    &mut req,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(unpack_multisz(&buf), expected_default);

            // INFINFO_REVERSE_DEFAULT_SEARCH (4) with unaligned ReturnBuffer and RequiredSize.
            let mut raw_req = [0x77u8; 6];
            let odd_req = raw_req.as_mut_ptr().add(1).cast::<u32>();
            let mut raw_buf = vec![0x99u8; 1 + buf.len() * 2 + 1];
            let odd_buf = raw_buf.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                MultiSzFromSearchControl(
                    INFINFO_REVERSE_DEFAULT_SEARCH,
                    odd_buf,
                    buf.len() as u32,
                    odd_req,
                ),
                ERROR_SUCCESS
            );
            assert_eq!((raw_req[0], raw_req[5]), (0x77, 0x77));
            assert_eq!((raw_buf[0], *raw_buf.last().unwrap()), (0x99, 0x99));
            let got_len = odd_req.read_unaligned() as usize;
            let rev_units: Vec<u16> = (0..got_len)
                .map(|i| odd_buf.add(i).read_unaligned())
                .collect();
            assert_eq!(
                unpack_multisz(&rev_units),
                vec![SYSTEM_DIR.to_string(), format!(r"{WINDOWS_DIR}\inf")]
            );

            // 0xFFFFFFFE (-2): INF directory only.
            let mut inf_buf = [0u16; 128];
            assert_eq!(
                MultiSzFromSearchControl(
                    SEARCH_CONTROL_INF_DIR_ONLY,
                    inf_buf.as_mut_ptr(),
                    inf_buf.len() as u32,
                    &mut req,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                unpack_multisz(&inf_buf[..req as usize]),
                vec![format!(r"{WINDOWS_DIR}\inf")]
            );

            // 0xFFFFFFFF (-1) with REG_EXPAND_SZ DevicePath: splits, expands, strips trailing `\`.
            let exp_val = to_wide_z(
                r#"%GUEST_DEVICE_PATH_ROOT%\inf\; "%GUEST_DEVICE_PATH_ROOT%\a;b\" ; ; C:\Plain\"#,
            );
            let exp_bytes: Vec<u8> = exp_val.iter().flat_map(|u| u.to_le_bytes()).collect();
            _guard.set_raw(REG_EXPAND_SZ, &exp_bytes);
            let mut dev_buf = [0u16; 256];
            assert_eq!(
                MultiSzFromSearchControl(
                    SEARCH_CONTROL_DEVICE_PATH,
                    dev_buf.as_mut_ptr(),
                    dev_buf.len() as u32,
                    &mut req,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                unpack_multisz(&dev_buf[..req as usize]),
                vec![r"C:\GuestText71\inf", r"C:\GuestText71\a;b", r"C:\Plain",]
            );

            // Wrong type (REG_DWORD) falls back to [C:\Windows\inf].
            _guard.set_raw(4, &123u32.to_le_bytes());
            assert_eq!(
                MultiSzFromSearchControl(
                    SEARCH_CONTROL_DEVICE_PATH,
                    dev_buf.as_mut_ptr(),
                    dev_buf.len() as u32,
                    &mut req,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                unpack_multisz(&dev_buf[..req as usize]),
                vec![format!(r"{WINDOWS_DIR}\inf")]
            );

            // Missing DevicePath falls back to [C:\Windows\inf].
            _guard.delete();
            assert_eq!(
                MultiSzFromSearchControl(
                    SEARCH_CONTROL_DEVICE_PATH,
                    dev_buf.as_mut_ptr(),
                    dev_buf.len() as u32,
                    &mut req,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                unpack_multisz(&dev_buf[..req as usize]),
                vec![format!(r"{WINDOWS_DIR}\inf")]
            );

            let _ = SetEnvironmentVariableW(env_name.as_ptr(), null());
        }
    }
}
