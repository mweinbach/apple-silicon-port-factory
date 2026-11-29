// Ported from Wine 11.23 dlls/winbrand/ (LGPL-2.1-or-later)

//! `winbrand.dll`: Windows Branding Resources library.
//!
//! Exports all 15 functions from `winbrand.spec`, including `BrandingFormatString`
//! and `BrandingFormatStringForEdition` expanding `%WINDOWS_LONG%`, `%WINDOWS_SHORT%`,
//! `%WINDOWS_GENERIC%`, `%WINDOWS_COPYRIGHT%`, `%WINDOWS_PRODUCTNAME%`,
//! `%WINDOWS_EDITION%`, and `%MICROSOFT_COMPANYNAME%` into heap-allocated UTF-16
//! strings compatible with both `GlobalFree` and `HeapFree(GetProcessHeap(), ...)`.

use crate::strings::{from_wide_opt, write_wide_z};
use crate::types::{
    err, BOOL, DWORD, E_NOTIMPL, FALSE, HANDLE, HINSTANCE, HRESULT, LPCWSTR, LPWSTR, TRUE,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

fn resolve_brand_var(name: &str, edition_override: Option<&str>) -> Option<String> {
    let edition = edition_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Pro");
    let edition_display = match edition.to_ascii_lowercase().as_str() {
        "professional" | "pro" => "Pro",
        "enterprise" => "Enterprise",
        "core" | "home" => "Home",
        "education" => "Education",
        _ => edition,
    };
    match name.to_ascii_uppercase().as_str() {
        "WINDOWS_LONG" | "WINDOWS_PRODUCTNAME" => Some(format!("Windows 10 {edition_display}")),
        "WINDOWS_SHORT" => Some("Windows 10".to_string()),
        "WINDOWS_GENERIC" => Some("Windows".to_string()),
        "WINDOWS_COPYRIGHT" => Some("\u{00A9} Microsoft Corporation. All rights reserved.".to_string()),
        "WINDOWS_EDITION" => Some(edition_display.to_string()),
        "MICROSOFT_COMPANYNAME" => Some("Microsoft Corporation".to_string()),
        "MICROSOFT_COMPANYNAME_SHORT" => Some("Microsoft".to_string()),
        _ => None,
    }
}

/// Expand `%TOKEN%` branding variables in `format` with `RtlExpandEnvironmentStrings`
/// semantics: `%%` produces literal `%`, known tokens expand case-insensitively,
/// and unknown `%TOKEN%` sequences are preserved verbatim.
fn expand_branding_string(format: &str, edition_override: Option<&str>) -> String {
    let mut out = String::with_capacity(format.len() + 32);
    let mut rest = format;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after_first = &rest[start + 1..];
        let Some(end) = after_first.find('%') else {
            // Unterminated '%' -> emit remaining text literally.
            out.push('%');
            out.push_str(after_first);
            return out;
        };
        if end == 0 {
            out.push('%');
            rest = &after_first[1..];
            continue;
        }
        let token = &after_first[..end];
        if let Some(val) = resolve_brand_var(token, edition_override) {
            out.push_str(&val);
        } else {
            out.push('%');
            out.push_str(token);
            out.push('%');
        }
        rest = &after_first[end + 1..];
    }
    out.push_str(rest);
    out
}

unsafe fn alloc_wide_heap_string(s: &str) -> LPWSTR {
    let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let ptr = crate::heap::alloc(units.len() * 2, false) as *mut u16;
    if ptr.is_null() {
        crate::teb::set_last_error(err::ERROR_OUTOFMEMORY);
        return std::ptr::null_mut();
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(ptr.add(i), u);
    }
    crate::teb::set_last_error(err::ERROR_SUCCESS);
    ptr
}

// ============================================================================
// Exported Win64 APIs (winbrand.spec — all 15 exports)
// ============================================================================

pub unsafe extern "win64" fn BrandingFormatString(format: LPCWSTR) -> LPWSTR {
    let Some(fmt) = from_wide_opt(format) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    };
    let expanded = expand_branding_string(&fmt, None);
    alloc_wide_heap_string(&expanded)
}

pub unsafe extern "win64" fn BrandingFormatStringForEdition(
    format: LPCWSTR,
    edition: LPCWSTR,
    _flags: DWORD,
) -> LPWSTR {
    let Some(fmt) = from_wide_opt(format) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    };
    let ed = from_wide_opt(edition);
    let expanded = expand_branding_string(&fmt, ed.as_deref());
    alloc_wide_heap_string(&expanded)
}

pub unsafe extern "win64" fn BrandingLoadString(
    _psz_module: LPCWSTR,
    u_id: u32,
    psz_buffer: LPWSTR,
    cch_buffer: i32,
) -> BOOL {
    if psz_buffer.is_null() || cch_buffer <= 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let text = match u_id {
        10 => "Windows 10 Pro",
        11 => "Windows 10",
        12 => "Windows",
        13 => "\u{00A9} Microsoft Corporation. All rights reserved.",
        _ => {
            crate::teb::set_last_error(err::ERROR_RESOURCE_NAME_NOT_FOUND);
            return FALSE;
        }
    };
    write_wide_z(psz_buffer, cch_buffer as usize, text);
    crate::teb::set_last_error(err::ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn BrandingLoadStringForEdition(
    psz_module: LPCWSTR,
    _psz_edition: LPCWSTR,
    u_id: u32,
    psz_buffer: LPWSTR,
    cch_buffer: i32,
) -> BOOL {
    BrandingLoadString(psz_module, u_id, psz_buffer, cch_buffer)
}

pub unsafe extern "win64" fn BrandingLoadNeutralStringForEdition(
    psz_module: LPCWSTR,
    _psz_edition: LPCWSTR,
    u_id: u32,
    psz_buffer: LPWSTR,
    cch_buffer: i32,
) -> BOOL {
    BrandingLoadString(psz_module, u_id, psz_buffer, cch_buffer)
}

pub unsafe extern "win64" fn BrandingLoadBitmap(
    _psz_module: LPCWSTR,
    _u_id: u32,
    _cx: i32,
    _cy: i32,
    _fu_load: u32,
) -> HANDLE {
    crate::teb::set_last_error(err::ERROR_RESOURCE_NAME_NOT_FOUND);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn BrandingLoadCursor(
    _psz_module: LPCWSTR,
    _u_id: u32,
    _cx: i32,
    _cy: i32,
    _fu_load: u32,
) -> HANDLE {
    crate::teb::set_last_error(err::ERROR_RESOURCE_NAME_NOT_FOUND);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn BrandingLoadIcon(
    _psz_module: LPCWSTR,
    _u_id: u32,
    _cx: i32,
    _cy: i32,
    _fu_load: u32,
) -> HANDLE {
    crate::teb::set_last_error(err::ERROR_RESOURCE_NAME_NOT_FOUND);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn BrandingLoadImage(
    _psz_module: LPCWSTR,
    _u_id: u32,
    _u_type: u32,
    _cx: i32,
    _cy: i32,
    _fu_load: u32,
) -> HANDLE {
    crate::teb::set_last_error(err::ERROR_RESOURCE_NAME_NOT_FOUND);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn GetHinstanceByNamespace(
    _psz_namespace: LPCWSTR,
    _psz_dll_name: LPCWSTR,
) -> HINSTANCE {
    crate::teb::set_last_error(err::ERROR_MOD_NOT_FOUND);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn GetEULAFile(
    _psz_path: LPWSTR,
    _cch_path: DWORD,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn GetEULAFileEx(
    _psz_edition: LPCWSTR,
    _psz_channel: LPCWSTR,
    _psz_path: LPWSTR,
    _cch_path: DWORD,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn GetEULAInCurrentUILanguage(
    _psz_path: LPWSTR,
    _cch_path: DWORD,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn GetInstalledEULAPath(
    _psz_path: LPWSTR,
    _cch_path: DWORD,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn InstallEULA(
    _psz_src_path: LPCWSTR,
    _psz_dst_path: LPCWSTR,
) -> HRESULT {
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_wide, to_wide_z};
    use std::ffi::c_void;

    #[test]
    fn exports_present_in_winbrand_table() {
        let required = [
            "BrandingFormatString",
            "BrandingFormatStringForEdition",
            "BrandingLoadBitmap",
            "BrandingLoadCursor",
            "BrandingLoadIcon",
            "BrandingLoadImage",
            "BrandingLoadNeutralStringForEdition",
            "BrandingLoadString",
            "BrandingLoadStringForEdition",
            "GetEULAFile",
            "GetEULAFileEx",
            "GetEULAInCurrentUILanguage",
            "GetHinstanceByNamespace",
            "GetInstalledEULAPath",
            "InstallEULA",
        ];
        assert_eq!(required.len(), 15);
        for sym in required {
            assert!(
                crate::lookup("winbrand.dll", sym).is_some(),
                "missing winbrand.dll!{sym}"
            );
        }
    }

    #[test]
    fn winbrand_expands_all_tokens_and_preserves_unknown() {
        unsafe {
            let fmt = to_wide_z(
                "%WINDOWS_LONG% | %WINDOWS_SHORT% | %WINDOWS_GENERIC% | %WINDOWS_COPYRIGHT% | %% | %UNKNOWN_VAR%",
            );
            let res = BrandingFormatString(fmt.as_ptr());
            assert!(!res.is_null());
            let s = from_wide(res);
            assert_eq!(
                s,
                "Windows 10 Pro | Windows 10 | Windows | \u{00A9} Microsoft Corporation. All rights reserved. | % | %UNKNOWN_VAR%"
            );
            // GlobalFree / HeapFree compatibility
            assert!(crate::kernel32::memory::GlobalFree(res as *mut c_void).is_null());

            // Case-insensitive & edition override
            let fmt2 = to_wide_z("OS: %windows_long%");
            let ed = to_wide_z("Enterprise");
            let res2 = BrandingFormatStringForEdition(fmt2.as_ptr(), ed.as_ptr(), 0);
            assert!(!res2.is_null());
            assert_eq!(from_wide(res2), "OS: Windows 10 Enterprise");
            assert!(crate::heap::free(res2 as *mut c_void));

            // Null input returns NULL with ERROR_INVALID_PARAMETER
            assert!(BrandingFormatString(std::ptr::null()).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // BrandingLoadString known vs unknown
            let mut buf = [0u16; 64];
            assert_eq!(BrandingLoadString(std::ptr::null(), 10, buf.as_mut_ptr(), 64), TRUE);
            assert_eq!(from_wide(buf.as_ptr()), "Windows 10 Pro");
            assert_eq!(BrandingLoadString(std::ptr::null(), 9999, buf.as_mut_ptr(), 64), FALSE);

            // Unaligned UTF-16 input string
            let raw_w = to_wide_z("%WINDOWS_SHORT%/%WINDOWS_GENERIC%");
            let mut unaligned_buf = vec![0u8; raw_w.len() * 2 + 4];
            let odd_ptr = unaligned_buf.as_mut_ptr().add(1);
            for (i, &u) in raw_w.iter().enumerate() {
                std::ptr::copy_nonoverlapping(u.to_le_bytes().as_ptr(), odd_ptr.add(i * 2), 2);
            }
            let res3 = BrandingFormatString(odd_ptr as LPCWSTR);
            assert!(!res3.is_null());
            assert_eq!(from_wide(res3), "Windows 10/Windows");
            assert!(crate::heap::free(res3 as *mut c_void));
        }
    }
}
