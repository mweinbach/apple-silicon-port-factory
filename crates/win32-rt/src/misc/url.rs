// Ported from Wine 11.23 dlls/url/ (LGPL-2.1-or-later)
//! `url.dll`: Internet Shortcut & URL Translation Shell Extension DLL.
//!
//! Implements `InetIsOffline`, `TranslateURLA`/`TranslateURLW` (protocol guessing and default
//! protocol resolution with `LocalAlloc` output strings per Windows `intshcut.h`),
//! `MIMEAssociationDialogA/W`, `URLAssociationDialogA/W`, `AddMIMEFileTypesPS`, and safe
//! protocol handlers (`FileProtocolHandler*`, `OpenURL*`, `MailToProtocolHandler*`,
//! `NewsProtocolHandler*`, `TelnetProtocolHandler*`).

use crate::com::write_null_out;
use crate::kernel32::memory::LocalAlloc;
use crate::strings;
use crate::types::*;
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants (from intshcut.h)
// ---------------------------------------------------------------------------

pub const E_FLAGS: HRESULT = 0x8004_1000u32 as HRESULT;
pub const URL_E_INVALID_SYNTAX: HRESULT = 0x8004_1001u32 as HRESULT;
pub const URL_E_UNREGISTERED_PROTOCOL: HRESULT = 0x8004_1002u32 as HRESULT;

pub const TRANSLATEURL_FL_GUESS_PROTOCOL: u32 = 0x0000_0001;
pub const TRANSLATEURL_FL_USE_DEFAULT_PROTOCOL: u32 = 0x0000_0002;
const ALL_TRANSLATEURL_FLAGS: u32 =
    TRANSLATEURL_FL_GUESS_PROTOCOL | TRANSLATEURL_FL_USE_DEFAULT_PROTOCOL;

const LMEM_FIXED: u32 = 0x0000;

/// Translate a URL string according to `TRANSLATEURL_FL_*`.
/// Returns `Ok(Some(translated))` if translated, `Ok(None)` if no translation was needed (`S_FALSE`).
pub(crate) fn translate_url_str(input: &str, flags: u32) -> Result<Option<String>, HRESULT> {
    if (flags & !ALL_TRANSLATEURL_FLAGS) != 0 {
        return Err(E_FLAGS);
    }
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(URL_E_INVALID_SYNTAX);
    }
    // Check if an explicit URL scheme (RFC 3986: ALPHA *( ALPHA / DIGIT / "+" / "-" / "." ) ":") exists.
    if let Some(colon_idx) = trimmed.find(':') {
        let scheme = &trimmed[..colon_idx];
        let valid_scheme = !scheme.is_empty()
            && scheme.as_bytes()[0].is_ascii_alphabetic()
            && scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
        // Distinguish Windows drive letters ("C:\...") from real URL schemes (len >= 2).
        if valid_scheme && scheme.len() >= 2 {
            return Ok(None);
        }
        // Windows absolute drive path like "C:\foo" -> "file:///C:/foo" when guessing
        if scheme.len() == 1
            && trimmed.as_bytes().get(colon_idx + 1).is_some_and(|&b| b == b'\\' || b == b'/')
        {
            if (flags & TRANSLATEURL_FL_GUESS_PROTOCOL) != 0 {
                let normalized = trimmed.replace('\\', "/");
                return Ok(Some(format!("file:///{normalized}")));
            }
            return Ok(None);
        }
    }
    if trimmed.starts_with("\\\\") {
        if (flags & TRANSLATEURL_FL_GUESS_PROTOCOL) != 0 {
            let normalized = trimmed.trim_start_matches('\\').replace('\\', "/");
            return Ok(Some(format!("file://{normalized}")));
        }
        return Ok(None);
    }

    if (flags & TRANSLATEURL_FL_GUESS_PROTOCOL) != 0 {
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("ftp.") {
            return Ok(Some(format!("ftp://{trimmed}")));
        }
        if lower.starts_with("gopher.") {
            return Ok(Some(format!("gopher://{trimmed}")));
        }
        if lower.starts_with("www.") {
            return Ok(Some(format!("http://{trimmed}")));
        }
        if trimmed.contains('@') && !trimmed.contains('/') && !trimmed.contains('\\') {
            return Ok(Some(format!("mailto:{trimmed}")));
        }
        if (flags & TRANSLATEURL_FL_USE_DEFAULT_PROTOCOL) != 0 || trimmed.contains('.') {
            return Ok(Some(format!("http://{trimmed}")));
        }
        return Ok(None);
    }

    if (flags & TRANSLATEURL_FL_USE_DEFAULT_PROTOCOL) != 0 {
        return Ok(Some(format!("http://{trimmed}")));
    }

    Ok(None)
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn AddMIMEFileTypesPS(
    _unknown1: *mut c_void,
    _lppsh: *mut c_void,
) -> u32 {
    0
}

pub unsafe extern "win64" fn AutodialHookCallback(_dw_flags: u32, _lpsz_entry: LPCSTR) {}

pub unsafe extern "win64" fn DummyEntryPoint() {}

pub unsafe extern "win64" fn DummyEntryPointA() {}

pub unsafe extern "win64" fn InetIsOffline(_flags: u32) -> BOOL {
    crate::misc::shdocvw::SHIsGlobalOffline()
}

pub unsafe extern "win64" fn FileProtocolHandlerA(
    _hwnd: HWND,
    _hinst: HINSTANCE,
    _psz_url: LPCSTR,
    _n_show_cmd: i32,
) {
    // Safely decline launching host external processes.
}

pub unsafe extern "win64" fn FileProtocolHandler(
    hwnd: HWND,
    hinst: HINSTANCE,
    psz_url: LPCSTR,
    n_show_cmd: i32,
) {
    FileProtocolHandlerA(hwnd, hinst, psz_url, n_show_cmd);
}

pub unsafe extern "win64" fn OpenURLA(
    _hwnd: HWND,
    _inst: HINSTANCE,
    _cmdline: LPCSTR,
    _show: i32,
) {
}

pub unsafe extern "win64" fn OpenURL(
    hwnd: HWND,
    inst: HINSTANCE,
    cmdline: LPCSTR,
    show: i32,
) {
    OpenURLA(hwnd, inst, cmdline, show);
}

pub unsafe extern "win64" fn MailToProtocolHandlerA(
    _hwnd: HWND,
    _hinst: HINSTANCE,
    _psz_url: LPCSTR,
    _n_show_cmd: i32,
) {
}

pub unsafe extern "win64" fn MailToProtocolHandler(
    hwnd: HWND,
    hinst: HINSTANCE,
    psz_url: LPCSTR,
    n_show_cmd: i32,
) {
    MailToProtocolHandlerA(hwnd, hinst, psz_url, n_show_cmd);
}

pub unsafe extern "win64" fn NewsProtocolHandlerA(
    _hwnd: HWND,
    _hinst: HINSTANCE,
    _psz_url: LPCSTR,
    _n_show_cmd: i32,
) {
}

pub unsafe extern "win64" fn NewsProtocolHandler(
    hwnd: HWND,
    hinst: HINSTANCE,
    psz_url: LPCSTR,
    n_show_cmd: i32,
) {
    NewsProtocolHandlerA(hwnd, hinst, psz_url, n_show_cmd);
}

pub unsafe extern "win64" fn TelnetProtocolHandlerA(_hwnd: HWND, _lp_str: LPSTR) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn TelnetProtocolHandler(hwnd: HWND, lp_str: LPSTR) -> HRESULT {
    TelnetProtocolHandlerA(hwnd, lp_str)
}

pub unsafe extern "win64" fn TranslateURLA(
    pcsz_url: LPCSTR,
    dw_in_flags: u32,
    ppsz_translated_url: *mut LPSTR,
) -> HRESULT {
    if ppsz_translated_url.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppsz_translated_url);
    let Some(s) = strings::from_ansi_opt(pcsz_url) else {
        return E_INVALIDARG;
    };
    match translate_url_str(&s, dw_in_flags) {
        Ok(Some(translated)) => {
            let bytes = translated.as_bytes();
            let mem = LocalAlloc(LMEM_FIXED, bytes.len() + 1) as *mut u8;
            if mem.is_null() {
                return E_OUTOFMEMORY;
            }
            if !bytes.is_empty() {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), mem, bytes.len());
            }
            std::ptr::write_unaligned(mem.add(bytes.len()), 0u8);
            std::ptr::write_unaligned(ppsz_translated_url, mem);
            S_OK
        }
        Ok(None) => S_FALSE,
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn TranslateURLW(
    pcsz_url: LPCWSTR,
    dw_in_flags: u32,
    ppsz_translated_url: *mut LPWSTR,
) -> HRESULT {
    if ppsz_translated_url.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppsz_translated_url);
    let Some(s) = strings::from_wide_opt(pcsz_url) else {
        return E_INVALIDARG;
    };
    match translate_url_str(&s, dw_in_flags) {
        Ok(Some(translated)) => {
            let wide = strings::to_wide_z(&translated);
            let byte_len = wide.len() * 2;
            let mem = LocalAlloc(LMEM_FIXED, byte_len) as *mut u8;
            if mem.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, mem, byte_len);
            std::ptr::write_unaligned(ppsz_translated_url, mem as LPWSTR);
            S_OK
        }
        Ok(None) => S_FALSE,
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn MIMEAssociationDialogA(
    _hwnd_parent: HWND,
    _dw_in_flags: u32,
    pcsz_file: LPCSTR,
    pcsz_mime_content_type: LPCSTR,
    psz_app_buf: LPSTR,
    uc_app_buf_len: u32,
) -> HRESULT {
    if pcsz_file.is_null() || pcsz_mime_content_type.is_null() {
        return E_INVALIDARG;
    }
    if !psz_app_buf.is_null() && uc_app_buf_len > 0 {
        std::ptr::write_unaligned(psz_app_buf, 0u8);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn MIMEAssociationDialogW(
    _hwnd_parent: HWND,
    _dw_in_flags: u32,
    pcsz_file: LPCWSTR,
    pcsz_mime_content_type: LPCWSTR,
    psz_app_buf: LPWSTR,
    uc_app_buf_len: u32,
) -> HRESULT {
    if pcsz_file.is_null() || pcsz_mime_content_type.is_null() {
        return E_INVALIDARG;
    }
    if !psz_app_buf.is_null() && uc_app_buf_len > 0 {
        std::ptr::write_unaligned(psz_app_buf, 0u16);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn URLAssociationDialogA(
    _hwnd_parent: HWND,
    _dw_in_flags: u32,
    pcsz_file: LPCSTR,
    pcsz_url: LPCSTR,
    psz_app_buf: LPSTR,
    uc_app_buf_len: u32,
) -> HRESULT {
    if pcsz_file.is_null() || pcsz_url.is_null() {
        return E_INVALIDARG;
    }
    if !psz_app_buf.is_null() && uc_app_buf_len > 0 {
        std::ptr::write_unaligned(psz_app_buf, 0u8);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn URLAssociationDialogW(
    _hwnd_parent: HWND,
    _dw_in_flags: u32,
    pcsz_file: LPCWSTR,
    pcsz_url: LPCWSTR,
    psz_app_buf: LPWSTR,
    uc_app_buf_len: u32,
) -> HRESULT {
    if pcsz_file.is_null() || pcsz_url.is_null() {
        return E_INVALIDARG;
    }
    if !psz_app_buf.is_null() && uc_app_buf_len > 0 {
        std::ptr::write_unaligned(psz_app_buf, 0u16);
    }
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::LocalFree;

    #[test]
    fn url_translate_and_dialogs() {
        unsafe {
            assert_eq!(InetIsOffline(0), FALSE);
            assert_eq!(AddMIMEFileTypesPS(std::ptr::null_mut(), std::ptr::null_mut()), 0);
            assert_eq!(TelnetProtocolHandlerA(std::ptr::null_mut(), std::ptr::null_mut()), E_NOTIMPL);

            // TranslateURLA: guess http, ftp, mailto, already-qualified returns S_FALSE
            let mut out_a: LPSTR = std::ptr::null_mut();
            assert_eq!(
                TranslateURLA(
                    b"www.example.com/test\0".as_ptr(),
                    TRANSLATEURL_FL_GUESS_PROTOCOL,
                    &mut out_a
                ),
                S_OK
            );
            assert_eq!(strings::from_ansi(out_a), "http://www.example.com/test");
            LocalFree(out_a as *mut c_void);

            let mut out_ftp: LPSTR = std::ptr::null_mut();
            assert_eq!(
                TranslateURLA(
                    b"ftp.gnu.org/gnu\0".as_ptr(),
                    TRANSLATEURL_FL_GUESS_PROTOCOL,
                    &mut out_ftp
                ),
                S_OK
            );
            assert_eq!(strings::from_ansi(out_ftp), "ftp://ftp.gnu.org/gnu");
            LocalFree(out_ftp as *mut c_void);

            let mut out_mail: LPSTR = std::ptr::null_mut();
            assert_eq!(
                TranslateURLA(
                    b"user@example.org\0".as_ptr(),
                    TRANSLATEURL_FL_GUESS_PROTOCOL,
                    &mut out_mail
                ),
                S_OK
            );
            assert_eq!(strings::from_ansi(out_mail), "mailto:user@example.org");
            LocalFree(out_mail as *mut c_void);

            let mut out_noop: LPSTR = 0x1usize as LPSTR;
            assert_eq!(
                TranslateURLA(
                    b"https://already.qualified/\0".as_ptr(),
                    TRANSLATEURL_FL_GUESS_PROTOCOL,
                    &mut out_noop
                ),
                S_FALSE
            );
            assert!(out_noop.is_null());

            // Invalid flags -> E_FLAGS
            assert_eq!(
                TranslateURLA(b"example.com\0".as_ptr(), 0x80, &mut out_noop),
                E_FLAGS
            );

            // TranslateURLW with USE_DEFAULT_PROTOCOL
            let inp_w = strings::to_wide_z("intranet/page");
            let mut out_w: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                TranslateURLW(inp_w.as_ptr(), TRANSLATEURL_FL_USE_DEFAULT_PROTOCOL, &mut out_w),
                S_OK
            );
            assert_eq!(strings::from_wide(out_w), "http://intranet/page");
            LocalFree(out_w as *mut c_void);

            // Association dialogs validate args and honestly return E_NOTIMPL
            let mut app_buf = [b'X'; 16];
            assert_eq!(
                MIMEAssociationDialogA(
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null(),
                    b"text/plain\0".as_ptr(),
                    app_buf.as_mut_ptr(),
                    16
                ),
                E_INVALIDARG
            );
            assert_eq!(
                MIMEAssociationDialogA(
                    std::ptr::null_mut(),
                    0,
                    b"doc.txt\0".as_ptr(),
                    b"text/plain\0".as_ptr(),
                    app_buf.as_mut_ptr(),
                    16
                ),
                E_NOTIMPL
            );
            assert_eq!(app_buf[0], 0);

            let f_w = strings::to_wide_z("link.url");
            let u_w = strings::to_wide_z("https://example.com");
            let mut app_w = [b'X' as u16; 16];
            assert_eq!(
                URLAssociationDialogW(
                    std::ptr::null_mut(),
                    0,
                    f_w.as_ptr(),
                    u_w.as_ptr(),
                    app_w.as_mut_ptr(),
                    16
                ),
                E_NOTIMPL
            );
            assert_eq!(app_w[0], 0);
        }
    }
}
