//! Additional verified `kernel32.dll` and `kernelbase.dll` NLS helpers.
//!
//! Prototypes and contracts follow public ReactOS
//! `dll/win32/kernel32/winnls/string/nls.c`, `dll/win32/kernel32/kernel32.spec`,
//! and MinGW-w64 `lib32/kernel32.def`:
//! - `kernel32.dll!GetNlsSectionName` (top-level export)
//! - `kernelbase.dll!GetCPFileNameFromRegistry` (`kernelbase` submodule)
//! - `kernelbase.dll!NlsGetCacheUpdateCount` (`kernelbase` submodule)
//!
//! All state stays process-local inside the guest runtime; no host registry or
//! host NLS files are inspected.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::guest;
use crate::types::{err, BOOL, LPCSTR, LPSTR, TRUE};
use std::sync::atomic::{AtomicU32, Ordering};

const MAX_BASE_NAME: usize = 512;
const MAX_PAD_WIDTH: u32 = 32;

static NLS_CACHE_UPDATE_COUNT: AtomicU32 = AtomicU32::new(1);

/// Advance the guest-local NLS cache update generation counter.
///
/// Intended to be invoked by `InvalidateNLSCache`, `SetLocaleInfoW`, and
/// `NtSetDefaultLocale` once wired into shared roots.
pub fn bump_cache_update_count() -> u32 {
    loop {
        let current = NLS_CACHE_UPDATE_COUNT.load(Ordering::Acquire);
        let next = current.wrapping_add(1).max(1);
        if NLS_CACHE_UPDATE_COUNT
            .compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return next;
        }
    }
}

/// Construct an ANSI NLS section name (`<BaseName><formatted CodePage>`).
///
/// Matches ReactOS `dll/win32/kernel32/winnls/string/nls.c` (`GetNlsSectionName`)
/// with support for `NlsConvertIntegerToString`'s minimum digit width (`unknown`).
pub unsafe extern "win64" fn GetNlsSectionName(
    code_page: u32,
    base: u32,
    unknown: u32,
    base_name: LPCSTR,
    result: LPSTR,
    result_size: u32,
) -> BOOL {
    if base_name.is_null() || result.is_null() || unknown > MAX_PAD_WIDTH {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    let raw = match base {
        2 => format!("{code_page:b}"),
        8 => format!("{code_page:o}"),
        0 | 10 => format!("{code_page}"),
        16 => format!("{code_page:X}"),
        _ => return guest::fail(err::ERROR_INVALID_PARAMETER),
    };
    let base_bytes = match guest::ansi(base_name, MAX_BASE_NAME) {
        Ok(bytes) => bytes,
        Err(code) => return guest::fail(code),
    };
    if result_size == 0 {
        return guest::fail(err::ERROR_INSUFFICIENT_BUFFER);
    }
    let pad = (unknown as usize).saturating_sub(raw.len());
    let total = match base_bytes
        .len()
        .checked_add(pad)
        .and_then(|n| n.checked_add(raw.len()))
        .and_then(|n| n.checked_add(1))
    {
        Some(n) => n,
        None => return guest::fail(err::ERROR_INSUFFICIENT_BUFFER),
    };
    if total > result_size as usize {
        return guest::fail(err::ERROR_INSUFFICIENT_BUFFER);
    }
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&base_bytes);
    out.resize(out.len() + pad, b'0');
    out.extend_from_slice(raw.as_bytes());
    out.push(0);
    if let Err(code) = guest::write(result, &out) {
        return guest::fail(code);
    }
    TRUE
}

/// `kernelbase.dll`-only NLS exports (indented so `build.rs` does not emit
/// them into `kernel32_exports.rs`; re-export in `misc/kernelbase.rs`).
pub mod kernelbase {
    use super::NLS_CACHE_UPDATE_COUNT;
    use crate::kernel32::{guest, string};
    use crate::strings::to_wide_z;
    use crate::types::{err, BOOL, FALSE, HANDLE, LPWSTR, TRUE};
    use std::sync::atomic::Ordering;

    const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
    const CP_REG_SUBKEY: &str = r"SYSTEM\CurrentControlSet\Control\Nls\CodePage";
    const RRF_RT_REG_SZ: u32 = 2;
    const CP_SYMBOL: u32 = 42;
    const MAX_REG_BYTES: u32 = 65536;

    enum RegistryLookup {
        Found(Vec<u16>),
        DisabledOrInvalid,
        Absent,
    }

    unsafe fn query_cp_registry(code_page: u32) -> RegistryLookup {
        let subkey = to_wide_z(CP_REG_SUBKEY);
        let value_name = to_wide_z(&code_page.to_string());
        let mut buf = vec![0u16; 260];
        let mut bytes = (buf.len() * 2) as u32;
        let mut rc = crate::advapi32::RegGetValueW(
            HKLM,
            subkey.as_ptr(),
            value_name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        );
        if rc == err::ERROR_MORE_DATA && bytes >= 2 && bytes <= MAX_REG_BYTES {
            buf.resize((bytes as usize).div_ceil(2), 0);
            bytes = (buf.len() * 2) as u32;
            rc = crate::advapi32::RegGetValueW(
                HKLM,
                subkey.as_ptr(),
                value_name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut bytes,
            );
        }
        match rc {
            err::ERROR_SUCCESS => {
                let units = (bytes as usize / 2).min(buf.len());
                let end = buf[..units].iter().position(|&u| u == 0).unwrap_or(units);
                if end == 0 {
                    RegistryLookup::DisabledOrInvalid
                } else {
                    RegistryLookup::Found(buf[..end].to_vec())
                }
            }
            err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND => RegistryLookup::Absent,
            _ => RegistryLookup::DisabledOrInvalid,
        }
    }

    // Matches `ntdll/language/pages.rs` and `sections.rs`: only real single-byte
    // and DBCS table-backed code pages map to `c_<cp>.nls`; virtual encodings
    // (UTF-7, UTF-8, Symbol) have no `.nls` file unless overridden in registry.
    unsafe fn default_cp_filename(code_page: u32) -> Option<Vec<u16>> {
        if !(4..=65535).contains(&code_page)
            || code_page == CP_SYMBOL
            || string::IsValidCodePage(code_page) == FALSE
        {
            return None;
        }
        let saved_err = crate::teb::last_error();
        let mut info = [0u8; 20];
        let ok = string::GetCPInfo(code_page, info.as_mut_ptr()) != FALSE;
        crate::teb::set_last_error(saved_err);
        if !ok {
            return None;
        }
        let max_bytes = u32::from_le_bytes([info[0], info[1], info[2], info[3]]);
        let ranges = info[6..18]
            .chunks_exact(2)
            .take_while(|r| r[0] != 0)
            .count();
        if matches!((max_bytes, ranges), (1, 0) | (2, 1..=6)) {
            Some(format!("c_{code_page:03}.nls").encode_utf16().collect())
        } else {
            None
        }
    }

    /// Resolve a code page's `.nls` file name from the guest registry
    /// (`HKLM\SYSTEM\CurrentControlSet\Control\Nls\CodePage`) or the runtime's
    /// built-in table-backed code page set.
    ///
    /// Signature matches ReactOS `dll/win32/kernel32/winnls/string/nls.c` and
    /// MinGW-w64 `lib32/kernel32.def` (`GetCPFileNameFromRegistry@12`).
    pub unsafe extern "win64" fn GetCPFileNameFromRegistry(
        code_page: u32,
        file_name: LPWSTR,
        file_name_size: u32,
    ) -> BOOL {
        if code_page == 0 {
            return FALSE;
        }
        let units = match query_cp_registry(code_page) {
            RegistryLookup::Found(v) => v,
            RegistryLookup::DisabledOrInvalid => return FALSE,
            RegistryLookup::Absent => match default_cp_filename(code_page) {
                Some(v) => v,
                None => return FALSE,
            },
        };
        if file_name.is_null() {
            return TRUE;
        }
        if file_name_size == 0 {
            return guest::fail(err::ERROR_INSUFFICIENT_BUFFER);
        }
        let copy_len = units.len().min((file_name_size as usize).saturating_sub(1));
        let mut bytes = Vec::with_capacity((copy_len + 1) * 2);
        for &u in &units[..copy_len] {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
        if let Err(code) = guest::write(file_name, &bytes) {
            return guest::fail(code);
        }
        TRUE
    }

    /// Return the guest-local NLS cache update generation counter.
    ///
    /// Signature matches ReactOS `dll/win32/kernel32/winnls/string/nls.c` and
    /// MinGW-w64 `lib32/kernel32.def` (`NlsGetCacheUpdateCount@0`).
    pub unsafe extern "win64" fn NlsGetCacheUpdateCount() -> u32 {
        NLS_CACHE_UPDATE_COUNT.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::kernelbase::{GetCPFileNameFromRegistry, NlsGetCacheUpdateCount};
    use super::*;
    use crate::strings::to_wide_z;
    use crate::teb;
    use crate::types::{FALSE, HANDLE, LPWSTR};
    use std::ptr::{null, null_mut};

    const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
    const CP_REG_SUBKEY: &str = r"SYSTEM\CurrentControlSet\Control\Nls\CodePage";

    fn read_unaligned_cstr(ptr: *const u8) -> String {
        let mut out = Vec::new();
        let mut i = 0usize;
        loop {
            let b = unsafe { ptr.add(i).read() };
            if b == 0 {
                break;
            }
            out.push(b);
            i += 1;
        }
        String::from_utf8(out).unwrap()
    }

    fn read_unaligned_wide(ptr: LPWSTR) -> String {
        let mut units = Vec::new();
        let mut i = 0usize;
        loop {
            let u = unsafe { ptr.add(i).read_unaligned() };
            if u == 0 {
                break;
            }
            units.push(u);
            i += 1;
        }
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn get_nls_section_name_formats_radices_padding_and_unaligned_buffers() {
        unsafe {
            let _: unsafe extern "win64" fn(u32, u32, u32, LPCSTR, LPSTR, u32) -> BOOL =
                GetNlsSectionName;

            let mut src_raw = [0xAAu8; 40];
            let base = b"\\Nls\\NlsSectionCP\0";
            src_raw[1..1 + base.len()].copy_from_slice(base);
            let base_ptr = src_raw.as_ptr().add(1);

            let mut dst_raw = [0xCCu8; 64];
            let dst_ptr = dst_raw.as_mut_ptr().add(1);

            assert_eq!(GetNlsSectionName(1252, 10, 0, base_ptr, dst_ptr, 32), TRUE);
            assert_eq!(read_unaligned_cstr(dst_ptr), r"\Nls\NlsSectionCP1252");
            assert_eq!(dst_raw[0], 0xCC);

            // Base 0 defaults to decimal (matching RtlIntegerToChar).
            assert_eq!(GetNlsSectionName(437, 0, 0, base_ptr, dst_ptr, 32), TRUE);
            assert_eq!(read_unaligned_cstr(dst_ptr), r"\Nls\NlsSectionCP437");

            // Base 16 uppercase + zero-padded width via `unknown`.
            let sort_base = b"\\NLS\\NlsSectionSORTKEY\0";
            assert_eq!(
                GetNlsSectionName(0x409, 16, 8, sort_base.as_ptr(), dst_ptr, 40),
                TRUE
            );
            assert_eq!(
                read_unaligned_cstr(dst_ptr),
                r"\NLS\NlsSectionSORTKEY00000409"
            );

            // Base 2 and base 8 formatting.
            assert_eq!(GetNlsSectionName(10, 2, 0, b"B\0".as_ptr(), dst_ptr, 16), TRUE);
            assert_eq!(read_unaligned_cstr(dst_ptr), "B1010");
            assert_eq!(GetNlsSectionName(64, 8, 0, b"O\0".as_ptr(), dst_ptr, 16), TRUE);
            assert_eq!(read_unaligned_cstr(dst_ptr), "O100");

            // Exact-fit succeeds; 1-byte-short fails without mutating buffer.
            let exact = br"\Nls\NlsSectionCP1252".len() as u32 + 1;
            dst_raw.fill(0xEE);
            assert_eq!(
                GetNlsSectionName(1252, 10, 0, base_ptr, dst_ptr, exact - 1),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert!(dst_raw.iter().all(|&b| b == 0xEE));
            assert_eq!(
                GetNlsSectionName(1252, 10, 0, base_ptr, dst_ptr, exact),
                TRUE
            );
            assert_eq!(read_unaligned_cstr(dst_ptr), r"\Nls\NlsSectionCP1252");
            assert_eq!(dst_raw[0], 0xEE);
            assert_eq!(dst_raw[1 + exact as usize], 0xEE);

            // Validation failures.
            assert_eq!(GetNlsSectionName(1252, 3, 0, base_ptr, dst_ptr, 32), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetNlsSectionName(1252, 10, 33, base_ptr, dst_ptr, 32), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetNlsSectionName(1252, 10, 0, null(), dst_ptr, 32), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetNlsSectionName(1252, 10, 0, base_ptr, null_mut(), 32), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetNlsSectionName(1252, 10, 0, base_ptr, dst_ptr, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(
                GetNlsSectionName(1252, 10, 0, usize::MAX as LPCSTR, dst_ptr, 32),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
        }
    }

    #[test]
    fn get_cp_filename_from_registry_resolves_builtins_overrides_and_unaligned_output() {
        unsafe {
            let _: unsafe extern "win64" fn(u32, LPWSTR, u32) -> BOOL =
                GetCPFileNameFromRegistry;

            // Presence queries (NULL output).
            assert_eq!(GetCPFileNameFromRegistry(1252, null_mut(), 0), TRUE);
            assert_eq!(GetCPFileNameFromRegistry(932, null_mut(), 0), TRUE);
            assert_eq!(GetCPFileNameFromRegistry(0, null_mut(), 0), FALSE);
            assert_eq!(GetCPFileNameFromRegistry(42, null_mut(), 0), FALSE);
            assert_eq!(GetCPFileNameFromRegistry(65000, null_mut(), 0), FALSE);
            assert_eq!(GetCPFileNameFromRegistry(65001, null_mut(), 0), FALSE);
            assert_eq!(GetCPFileNameFromRegistry(999_999, null_mut(), 0), FALSE);

            // Odd-aligned output buffer preserves guard bytes.
            let mut raw = [0xDDu8; 66];
            let odd = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(GetCPFileNameFromRegistry(1252, odd, 32), TRUE);
            assert_eq!(read_unaligned_wide(odd), "c_1252.nls");
            assert_eq!(raw[0], 0xDD);
            assert_eq!(raw[65], 0xDD);

            // 3-digit zero-padded built-in and DBCS code pages.
            assert_eq!(GetCPFileNameFromRegistry(37, odd, 32), TRUE);
            assert_eq!(read_unaligned_wide(odd), "c_037.nls");
            assert_eq!(GetCPFileNameFromRegistry(932, odd, 32), TRUE);
            assert_eq!(read_unaligned_wide(odd), "c_932.nls");

            // Truncated output stays NUL-terminated; zero capacity fails.
            assert_eq!(GetCPFileNameFromRegistry(1252, odd, 5), TRUE);
            assert_eq!(read_unaligned_wide(odd), "c_12");
            assert_eq!(GetCPFileNameFromRegistry(1252, odd, 0), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(
                GetCPFileNameFromRegistry(1252, usize::MAX as LPWSTR, 16),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // Guest registry overrides: custom REG_SZ, empty disable, and non-REG_SZ rejection.
            let subkey = to_wide_z(CP_REG_SUBKEY);
            let cp_custom = to_wide_z("54321");
            let custom_val = to_wide_z("c_54321.nls");
            assert_eq!(
                crate::advapi32::RegSetKeyValueW(
                    HKLM,
                    subkey.as_ptr(),
                    cp_custom.as_ptr(),
                    1, // REG_SZ
                    custom_val.as_ptr().cast(),
                    (custom_val.len() * 2) as u32,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(GetCPFileNameFromRegistry(54321, odd, 32), TRUE);
            assert_eq!(read_unaligned_wide(odd), "c_54321.nls");

            let empty_val = [0u16; 1];
            assert_eq!(
                crate::advapi32::RegSetKeyValueW(
                    HKLM,
                    subkey.as_ptr(),
                    cp_custom.as_ptr(),
                    1, // REG_SZ
                    empty_val.as_ptr().cast(),
                    2,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(GetCPFileNameFromRegistry(54321, odd, 32), FALSE);

            let dword_val = 1234u32;
            assert_eq!(
                crate::advapi32::RegSetKeyValueW(
                    HKLM,
                    subkey.as_ptr(),
                    cp_custom.as_ptr(),
                    4, // REG_DWORD
                    (&dword_val as *const u32).cast(),
                    4,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(GetCPFileNameFromRegistry(54321, odd, 32), FALSE);

            let _ = crate::advapi32::RegDeleteKeyValueW(HKLM, subkey.as_ptr(), cp_custom.as_ptr());
            assert_eq!(GetCPFileNameFromRegistry(54321, odd, 32), FALSE);
        }
    }

    #[test]
    fn nls_cache_update_count_is_positive_and_monotonic() {
        unsafe {
            let _: unsafe extern "win64" fn() -> u32 = NlsGetCacheUpdateCount;

            let c0 = NlsGetCacheUpdateCount();
            assert!(c0 >= 1);
            assert_eq!(NlsGetCacheUpdateCount(), c0);
            let bumped = bump_cache_update_count();
            assert_eq!(bumped, c0.wrapping_add(1).max(1));
            assert_eq!(NlsGetCacheUpdateCount(), bumped);
        }
    }
}
