//! WinINet security metadata and noninteractive error handling.
//!
//! Error-dialog selection and HTTPS lookup behavior adapted from Wine
//! 12.0-rc2 dlls/wininet/{dialogs,internet}.c and tests/internet.c.
//! Copyright 1999 Corel Corporation, 2002 CodeWeavers Inc., Jaco Greeff
//! and TransGaming Technologies Inc., 2003–2004 Mike McCormack for
//! CodeWeavers. LGPL-2.1-or-later. See LICENSE-LGPL-2.1.
//! Additional ABI definitions come from WinSDK Winineti.h
//! https://github.com/microsoft/win32metadata/blob/main/generation/WinSDK/RecompiledIdlHeaders/um/Winineti.h
//! and Wine include/{wininet,schannel}.h.

use super::{fail, guest_text};
use crate::misc::crypt32;
use crate::misc::cryptui::{CryptUIDlgViewCertificateW, CryptUiViewCertificateStructW};
use crate::misc::winhttp::{wininet_peer_certificates, wininet_request_status};
use crate::strings;
use crate::types::{err, BOOL, FILETIME, HWND, LPCSTR, LPCWSTR, LPSTR, LPWSTR, SYSTEMTIME, TRUE};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};

const ERROR_CANCELLED: u32 = 1223;
const ERROR_INTERNET_ITEM_NOT_FOUND: u32 = 12028;
const X509_ASN_ENCODING: u32 = 1;

pub unsafe extern "win64" fn InternetErrorDlg(
    parent: HWND,
    handle: usize,
    error: u32,
    flags: u32,
    _data: *mut *mut c_void,
) -> u32 {
    let no_ui = flags & 8 != 0;
    let filter = flags & 1 != 0;
    if parent.is_null() && !no_ui {
        return err::ERROR_INVALID_HANDLE;
    }
    let status = if handle == 0 {
        None
    } else {
        match wininet_request_status(handle) {
            Ok(Some(s)) => Some(s),
            Ok(None) => return 0, // a session or connection has no response to filter
            Err(code) => return code,
        }
    };
    match error {
        0 if !filter => 0,
        0 | 12014 => match status {
            None => err::ERROR_INVALID_PARAMETER,
            Some(401 | 407) => ERROR_CANCELLED,
            _ => 0,
        },
        12044 | 12053 if status.is_none() => err::ERROR_INVALID_PARAMETER,
        12037
        | 12038
        | 12041
        | 12044
        | 12045
        | 12052
        | 12053
        | 12055
        | 12057
        | 12062
        | 12166..=12168
        | 12170 => ERROR_CANCELLED,
        12161 if no_ui => 12162, // ERROR_HTTP_COOKIE_DECLINED
        12161 => ERROR_CANCELLED,
        12040 | 12042 if no_ui => 0,
        12040 | 12042 => ERROR_CANCELLED,
        12039 | 12043 => 0,
        _ if filter => 0,
        _ => ERROR_CANCELLED,
    }
}

unsafe fn get_security_info(
    url: *const u8,
    out: *mut *mut c_void,
    flags: *mut u32,
    wide: bool,
) -> BOOL {
    if url.is_null() || out.is_null() && flags.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let Ok(url) = guest_text(url, wide) else {
        return fail(ERROR_INTERNET_ITEM_NOT_FOUND);
    };
    // The request owns only the public DER chain on a strictly verified
    // connection. The result is a separate Crypt32 chain owned by the caller.
    let Some(certs) = wininet_peer_certificates(&url) else {
        return fail(ERROR_INTERNET_ITEM_NOT_FOUND);
    };
    if !out.is_null() {
        let leaf =
            crypt32::register_peer_cert_chain(&certs, crypt32::PeerCertVerifyResult::default());
        if leaf.is_null() {
            return fail(err::ERROR_INVALID_DATA);
        }
        let mut result = null_mut();
        let ok = crypt32::CertGetCertificateChain(
            null_mut(),
            leaf,
            null(),
            null_mut(),
            null(),
            4,
            null_mut(),
            &mut result,
        );
        let status = crate::teb::last_error();
        crypt32::CertFreeCertificateContext(leaf);
        if ok != TRUE || result.is_null() {
            return fail(if status == 0 {
                err::ERROR_INVALID_DATA
            } else {
                status
            });
        }
        out.write_unaligned(result);
    }
    if !flags.is_null() {
        // No ignored verification errors can reach this path.
        flags.write_unaligned(0);
    }
    TRUE
}

pub unsafe extern "win64" fn InternetGetSecurityInfoByURLA(
    url: LPCSTR,
    out: *mut *mut c_void,
    flags: *mut u32,
) -> BOOL {
    get_security_info(url, out, flags, false)
}

pub unsafe extern "win64" fn InternetGetSecurityInfoByURLW(
    url: LPCWSTR,
    out: *mut *mut c_void,
    flags: *mut u32,
) -> BOOL {
    get_security_info(url.cast(), out, flags, true)
}

unsafe fn cert_name_a(cert: *mut c_void, flags: u32) -> String {
    // Prefer CERT_NAME_RDN_TYPE (2); fall back to CERT_NAME_SIMPLE_DISPLAY_TYPE (4).
    for ty in [2u32, 4u32] {
        let required = crypt32::CertGetNameStringA(cert, ty, flags, null_mut(), null_mut(), 0);
        if required > 1 {
            let mut buf = vec![0u8; required as usize];
            let written = crypt32::CertGetNameStringA(
                cert,
                ty,
                flags,
                null_mut(),
                buf.as_mut_ptr(),
                required,
            );
            if written > 1 {
                let end = (written as usize).saturating_sub(1).min(buf.len());
                if let Ok(s) = std::str::from_utf8(&buf[..end]) {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        return trimmed.to_string();
                    }
                }
            }
        }
    }
    String::new()
}

unsafe fn format_filetime_utc(ft_u64: u64) -> String {
    let ft = FILETIME::from_u64(ft_u64);
    let mut st: SYSTEMTIME = std::mem::zeroed();
    if crate::kernel32::time::FileTimeToSystemTime(&ft, &mut st) == TRUE {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
        )
    } else {
        "(unknown)".to_string()
    }
}

unsafe fn format_cert_text(der: &[u8]) -> Result<String, u32> {
    let cert = Cert::from_der(der.as_ptr(), der.len() as u32)?;
    let subject = cert_name_a(cert.0, 0);
    let issuer = cert_name_a(cert.0, 1); // CERT_NAME_ISSUER_FLAG
    let cc = std::ptr::read_unaligned(cert.0.cast::<crate::misc::wintrust::CertContext>());
    let (effective, expiration) = if cc.p_cert_info.is_null() {
        ("(unknown)".to_string(), "(unknown)".to_string())
    } else {
        let ci = std::ptr::read_unaligned(cc.p_cert_info);
        (
            format_filetime_utc(ci.not_before),
            format_filetime_utc(ci.not_after),
        )
    };
    // Layout follows Wine 12 dlls/wininet/http.c INTERNET_OPTION_SECURITY_CERTIFICATE.
    Ok(format!(
        "Subject:\r\n{subject}\r\n\
         Issuer:\r\n{issuer}\r\n\
         Effective Date:\t{effective}\r\n\
         Expiration Date:\t{expiration}"
    ))
}

unsafe fn write_cert_text(der: &[u8], out: LPSTR, capacity: u32) -> BOOL {
    let text = match format_cert_text(der) {
        Ok(text) => text,
        Err(code) => return fail(code),
    };
    let bytes = text.as_bytes();
    if (capacity as usize) < bytes.len() + 1 {
        return fail(err::ERROR_INSUFFICIENT_BUFFER);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    out.add(bytes.len()).write_unaligned(0);
    TRUE
}

/// Formats the verified peer leaf certificate for `url` into `out` (ANSI,
/// NUL-terminated) when `capacity` (in bytes) is sufficient.
///
/// WinSDK `Winineti.h` comment (lines 284–288):
/// `BOOLAPI InternetGetCertByURL(_In_ LPSTR lpszURL, _Inout_updates_bytes_(dwcbCertText) LPSTR lpszCertText, _Inout_ DWORD dwcbCertText);`
/// MinGW-w64 `lib32/wininet.def`: `InternetGetCertByURL@12`, `InternetGetCertByURLA@12`.
pub unsafe extern "win64" fn InternetGetCertByURLA(
    url: LPCSTR,
    out: LPSTR,
    capacity: u32,
) -> BOOL {
    if url.is_null()
        || out.is_null()
        || capacity == 0
        || crate::kernel32::memory::inaccessible(url as usize, 1, false).is_some()
        || crate::kernel32::memory::inaccessible(out as usize, capacity as usize, true).is_some()
    {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let Ok(url) = guest_text(url, false) else {
        return fail(ERROR_INTERNET_ITEM_NOT_FOUND);
    };
    // Strictly process-local verified peer certificates; no host keychain or
    // external network fetches are performed.
    let Some(chain) = wininet_peer_certificates(&url) else {
        return fail(ERROR_INTERNET_ITEM_NOT_FOUND);
    };
    let Some(leaf) = chain.first() else {
        return fail(err::ERROR_INVALID_DATA);
    };
    write_cert_text(leaf, out, capacity)
}

unsafe fn view(parent: HWND, leaf: *const c_void) -> u32 {
    if leaf.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let mut info: CryptUiViewCertificateStructW = std::mem::zeroed();
    info.dw_size = size_of::<CryptUiViewCertificateStructW>() as u32;
    info.hwnd_parent = parent;
    info.p_cert_context = leaf;
    if CryptUIDlgViewCertificateW(
        (&info as *const CryptUiViewCertificateStructW).cast(),
        null_mut(),
    ) == TRUE
    {
        0
    } else {
        crate::teb::last_error()
    }
}

struct Cert(*mut c_void);

impl Cert {
    unsafe fn from_der(data: *const u8, length: u32) -> Result<Self, u32> {
        if data.is_null()
            || length == 0
            || crate::kernel32::memory::inaccessible(data as usize, length as usize, false)
                .is_some()
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let cert = crypt32::CertCreateCertificateContext(X509_ASN_ENCODING, data, length);
        if cert.is_null() {
            Err(crate::teb::last_error())
        } else {
            Ok(Self(cert))
        }
    }
}

impl Drop for Cert {
    fn drop(&mut self) {
        unsafe {
            crypt32::CertFreeCertificateContext(self.0);
        }
    }
}

pub unsafe extern "win64" fn ShowX509EncodedCertificate(
    parent: HWND,
    data: *const u8,
    length: u32,
) -> u32 {
    match Cert::from_der(data, length) {
        Ok(cert) => view(parent, cert.0),
        Err(code) => code,
    }
}

pub unsafe extern "win64" fn ShowSecurityInfo(parent: HWND, info: *const u8) -> u32 {
    // INTERNET_SECURITY_INFO begins with dwSize and the leaf context. Only
    // read this common Win64 prefix. CryptUI handles the headless result.
    if info.is_null() || info.cast::<u32>().read_unaligned() < 16 {
        return err::ERROR_INVALID_PARAMETER;
    }
    view(parent, info.add(8).cast::<*const c_void>().read_unaligned())
}

unsafe fn show(url: *const u8, parent: HWND, wide: bool) -> BOOL {
    if url.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let Ok(url) = guest_text(url, wide) else {
        return fail(ERROR_INTERNET_ITEM_NOT_FOUND);
    };
    let Some(chain) = wininet_peer_certificates(&url) else {
        return fail(ERROR_INTERNET_ITEM_NOT_FOUND);
    };
    let Some(leaf) = chain.first() else {
        return fail(err::ERROR_INVALID_DATA);
    };
    match ShowX509EncodedCertificate(parent, leaf.as_ptr(), leaf.len() as u32) {
        0 => TRUE,
        code => fail(code),
    }
}

pub unsafe extern "win64" fn InternetShowSecurityInfoByURLA(url: LPCSTR, parent: HWND) -> BOOL {
    show(url, parent, false)
}

pub unsafe extern "win64" fn InternetShowSecurityInfoByURLW(url: LPCWSTR, parent: HWND) -> BOOL {
    show(url.cast(), parent, true)
}

pub unsafe extern "win64" fn ParseX509EncodedCertificateForListBoxEntry(
    data: *const u8,
    length: u32,
    display: LPSTR,
    count: *mut u32,
) -> u32 {
    if count.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let cert = match Cert::from_der(data, length) {
        Ok(cert) => cert,
        Err(error) => return error,
    };
    // Use the leaf's simple display name. No host certificate database,
    // private keys or certificate-selection UI are consulted.
    let required = crypt32::CertGetNameStringA(cert.0, 4, 0, null_mut(), null_mut(), 0);
    if required <= 1 {
        return err::ERROR_INVALID_DATA;
    }
    let capacity = count.read_unaligned();
    count.write_unaligned(required);
    if display.is_null() || capacity < required {
        return err::ERROR_INSUFFICIENT_BUFFER;
    }
    if crypt32::CertGetNameStringA(cert.0, 4, 0, null_mut(), display, required) == required {
        0
    } else {
        err::ERROR_INVALID_DATA
    }
}

pub unsafe extern "win64" fn ShowClientAuthCerts(parent: HWND) -> u32 {
    if !parent.is_null() && crate::user32::window::IsWindow(parent) != TRUE {
        return err::ERROR_INVALID_WINDOW_HANDLE;
    }
    // CERT_STORE_PROV_SYSTEM_W, current user's read-only MY store. This
    // is the guest's personal store, never the host keychain or a trust
    // store. The headless CryptUI selector reports cancellation.
    let name = strings::to_wide_z("MY");
    let store = crypt32::CertOpenStore(10usize as LPCSTR, 0, 0, 0x0001_8000, name.as_ptr().cast());
    if store.is_null() {
        return crate::teb::last_error();
    }
    let selected = crate::misc::cryptui::CryptUIDlgSelectCertificateFromStore(
        store, parent, null(), null(), 0, 0, null_mut(),
    );
    let status = if selected.is_null() {
        match crate::teb::last_error() {
            0 => ERROR_CANCELLED,
            code => code,
        }
    } else {
        crypt32::CertFreeCertificateContext(selected.cast());
        0
    };
    crypt32::CertCloseStore(store, 0);
    status
}

pub unsafe extern "win64" fn InternetQueryFortezzaStatus(
    status: *mut u32,
    reserved: usize,
) -> BOOL {
    if status.is_null() || reserved != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    // FORTSTAT_INSTALLED and FORTSTAT_LOGGEDON both remain clear. The guest
    // provider has no Fortezza reader.
    status.write_unaligned(0);
    TRUE
}

pub unsafe extern "win64" fn InternetFortezzaCommand(
    command: u32,
    _parent: HWND,
    reserved: usize,
) -> BOOL {
    if !(1..=3).contains(&command) || reserved != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    fail(err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn CreateMD5SSOHash(
    challenge: LPCWSTR,
    _realm: LPCWSTR,
    _target: LPCWSTR,
    output: *mut u8,
) -> BOOL {
    // https://learn.microsoft.com/windows/win32/api/wininet/nf-wininet-createmd5ssohash
    // Realm and target are optional, including the default-realm case.
    // The guest has no Microsoft Passport account provider. The documented
    // no-account outcome is FALSE. Leave the entire caller buffer untouched
    // and do not probe account names, challenge text or host credentials.
    if challenge.is_null() || output.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    fail(err::ERROR_NOT_SUPPORTED)
}

unsafe fn output(text: &str, data: *mut u8, length: *mut u32, wide: bool) -> BOOL {
    let count = if wide {
        text.encode_utf16().count()
    } else {
        text.len()
    };
    let capacity = length.read_unaligned() as usize;
    length.write_unaligned((count + 1) as u32);
    if data.is_null() || capacity <= count {
        return fail(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if wide {
        strings::write_wide_z(data.cast(), capacity, text);
    } else {
        strings::write_ansi_z(data, capacity, text);
    }
    TRUE
}

unsafe fn algorithm(alg: u32, data: *mut u8, length: *mut u32, reserved: u32, wide: bool) -> BOOL {
    if alg == 0 || reserved != 0 || length.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let info = crypt32::CryptFindOIDInfo(3, (&alg as *const u32).cast(), 0); // CRYPT_OID_INFO_ALGID_KEY
    if info.is_null() {
        return fail(err::ERROR_NOT_FOUND);
    }
    // Win64 CRYPT_OID_INFO.pwszName at offset 16.
    let name = info.cast::<u8>().add(16).cast::<LPCWSTR>().read_unaligned();
    let Some(label) = strings::read_wide_z_opt(name, 1024) else {
        return fail(err::ERROR_NOT_FOUND);
    };
    output(&label, data, length, wide)
}

pub unsafe extern "win64" fn InternetAlgIdToStringA(
    alg: u32,
    data: LPSTR,
    length: *mut u32,
    reserved: u32,
) -> BOOL {
    algorithm(alg, data, length, reserved, false)
}

pub unsafe extern "win64" fn InternetAlgIdToStringW(
    alg: u32,
    data: LPWSTR,
    length: *mut u32,
    reserved: u32,
) -> BOOL {
    algorithm(alg, data.cast(), length, reserved, true)
}

unsafe fn protocol(value: u32, data: *mut u8, length: *mut u32, reserved: u32, wide: bool) -> BOOL {
    if length.is_null() || reserved != 0 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    // Each Schannel SP_PROT_* family has adjacent client/server bits.
    let label = match value {
        0x0001..=0x0003 => "PCT 1.0",
        0x0004 | 0x0008 | 0x000c => "SSL 2.0",
        0x0010 | 0x0020 | 0x0030 => "SSL 3.0",
        0x0040 | 0x0080 | 0x00c0 => "TLS 1.0",
        0x0100 | 0x0200 | 0x0300 => "TLS 1.1",
        0x0400 | 0x0800 | 0x0c00 => "TLS 1.2",
        0x1000 | 0x2000 | 0x3000 => "TLS 1.3",
        _ => return fail(err::ERROR_NOT_FOUND),
    };
    output(label, data, length, wide)
}

pub unsafe extern "win64" fn InternetSecurityProtocolToStringA(
    value: u32,
    data: LPSTR,
    length: *mut u32,
    reserved: u32,
) -> BOOL {
    protocol(value, data, length, reserved, false)
}

pub unsafe extern "win64" fn InternetSecurityProtocolToStringW(
    value: u32,
    data: LPWSTR,
    length: *mut u32,
    reserved: u32,
) -> BOOL {
    protocol(value, data.cast(), length, reserved, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::secur32::tests::TEST_LEAF_DER;
    use crate::types::FALSE;

    #[test]
    fn guest_certificate_selection_cancels_and_absent_passport_preserves_outputs() {
        unsafe {
            assert_eq!(ShowClientAuthCerts(null_mut()), ERROR_CANCELLED);
            assert_eq!(ShowClientAuthCerts(usize::MAX as HWND), err::ERROR_INVALID_WINDOW_HANDLE);
            let text = [0u16];
            let mut output = [0xdau8; 35];
            let out = output.as_mut_ptr().add(1);
            for (realm, target) in [(null(), null()), (text.as_ptr(), null()), (null(), text.as_ptr())] {
                assert_eq!(CreateMD5SSOHash(text.as_ptr(), realm, target, out), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
                assert_eq!(output, [0xda; 35]);
            }
            assert_eq!(CreateMD5SSOHash(null(), null(), null(), out), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(output, [0xda; 35]);
        }
    }

    #[test]
    fn noninteractive_dialog_filters_status_and_respects_cancellation() {
        unsafe {
            for (error, expected) in [
                (12014, 87),
                (12037, 1223),
                (12038, 1223),
                (12039, 0),
                (12040, 0),
                (12041, 1223),
                (12042, 0),
                (12043, 0),
                (12044, 87),
                (12045, 1223),
                (12053, 87),
                (12161, 12162),
                (12168, 1223),
                (12170, 1223),
            ] {
                assert_eq!(
                    InternetErrorDlg(null_mut(), 0, error, 8, null_mut()),
                    expected
                );
            }
            assert_eq!(InternetErrorDlg(null_mut(), 0, 0, 0, null_mut()), 6);
            assert_eq!(
                InternetErrorDlg(null_mut(), 0, 0xdeadbeef, 9, null_mut()),
                0
            );
            assert_eq!(
                InternetErrorDlg(null_mut(), usize::MAX, 0xdeadbeef, 9, null_mut()),
                6
            );
        }
    }

    #[test]
    fn public_leaf_display_name_respects_capacity_and_headless_viewer() {
        unsafe {
            let der = TEST_LEAF_DER;
            let len = der.len() as u32;
            let mut capacity = 0;
            assert_eq!(
                ParseX509EncodedCertificateForListBoxEntry(
                    der.as_ptr(),
                    len,
                    null_mut(),
                    &mut capacity
                ),
                122
            );
            assert!(capacity > 1 && capacity < 4096);
            let mut out = vec![0xaa; capacity as usize + 1];
            let mut short = capacity - 1;
            assert_eq!(
                ParseX509EncodedCertificateForListBoxEntry(
                    der.as_ptr(),
                    len,
                    out.as_mut_ptr(),
                    &mut short
                ),
                122
            );
            assert_eq!(short, capacity);
            assert!(out.iter().all(|n| *n == 0xaa));
            assert_eq!(
                ParseX509EncodedCertificateForListBoxEntry(
                    der.as_ptr(),
                    len,
                    out.as_mut_ptr(),
                    &mut capacity
                ),
                0
            );
            assert_eq!(&out[capacity as usize - 1..], &[0, 0xaa]);
            assert_eq!(
                ShowX509EncodedCertificate(null_mut(), der.as_ptr(), len),
                ERROR_CANCELLED
            );
            assert_ne!(
                ShowX509EncodedCertificate(null_mut(), b"bad".as_ptr(), 3),
                0
            );
        }
    }

    #[test]
    fn unknown_origins_and_unsupported_algorithms_preserve_outputs() {
        unsafe {
            let mut flags = 0xfeed;
            let mut chain = 1usize as *mut c_void;
            assert_eq!(
                InternetGetSecurityInfoByURLA(
                    b"https://offline.invalid/\0".as_ptr(),
                    &mut chain,
                    &mut flags
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INTERNET_ITEM_NOT_FOUND);
            assert_eq!((flags, chain as usize), (0xfeed, 1));
            let mut out = [0xabu8; 19];
            let mut n = 0;
            let text = out.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                InternetSecurityProtocolToStringW(0x0800, text, &mut n, 0),
                FALSE
            );
            assert_eq!((n, out), (8, [0xab; 19]));
            assert_eq!(
                InternetSecurityProtocolToStringW(0x0800, text, &mut n, 0),
                TRUE
            );
            assert_eq!(strings::read_wide_z(text, 8), "TLS 1.2");
            assert_eq!(out[17], 0xab);
            n = out.len() as u32;
            assert_eq!(
                InternetAlgIdToStringA(0x800c, out.as_mut_ptr(), &mut n, 0),
                TRUE
            );
            assert_eq!(&out[..n as usize], b"sha256\0");
            let before = out;
            assert_eq!(
                InternetAlgIdToStringA(0xdeadbeef, out.as_mut_ptr(), &mut n, 0),
                FALSE
            );
            assert_eq!(out, before);
        }
    }

    #[test]
    fn cert_by_url_formats_leaf_text_and_validates_buffers_and_unknown_origins() {
        unsafe {
            let formatted = format_cert_text(TEST_LEAF_DER).expect("leaf cert text");
            assert!(formatted.contains("Subject:\r\n"));
            assert!(formatted.contains("test.example.com"));
            assert!(formatted.contains("Issuer:\r\n"));
            assert!(formatted.contains("PortFactory Test CA"));
            assert!(formatted.contains("Effective Date:\t2020-01-01 00:00:00 UTC"));
            assert!(formatted.contains("Expiration Date:\t2095-01-01 00:00:00 UTC"));

            let needed = formatted.len() + 1;
            let mut raw = vec![0xaa; needed + 2];
            let dst = raw.as_mut_ptr().add(1);
            // Short buffer must fail and leave output untouched.
            assert_eq!(write_cert_text(TEST_LEAF_DER, dst, formatted.len() as u32), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert!(raw.iter().all(|&b| b == 0xaa));

            // Exact unaligned capacity writes NUL-terminated text without touching guards.
            assert_eq!(write_cert_text(TEST_LEAF_DER, dst, needed as u32), TRUE);
            assert_eq!(raw[0], 0xaa);
            assert_eq!(raw[needed + 1], 0xaa);
            assert_eq!(strings::from_ansi(dst), formatted);

            // Corrupt DER fails without overwriting output.
            raw.fill(0x55);
            assert_eq!(write_cert_text(b"bad", dst, needed as u32), FALSE);
            assert!(raw.iter().all(|&b| b == 0x55));

            // Parameter validation and unknown/offline URLs preserve output buffer.
            let mut out = [0x77u8; 64];
            let p = out.as_mut_ptr().add(1);
            assert_eq!(InternetGetCertByURLA(null(), p, 60), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                InternetGetCertByURLA(b"https://offline.invalid/\0".as_ptr(), null_mut(), 60),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                InternetGetCertByURLA(b"https://offline.invalid/\0".as_ptr(), p, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(InternetGetCertByURLA(usize::MAX as LPCSTR, p, 60), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                InternetGetCertByURLA(
                    b"https://offline.invalid/\0".as_ptr(),
                    usize::MAX as LPSTR,
                    16
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let mut url_raw = [0u8; 40];
            let u = b"https://offline.invalid/\0";
            url_raw[1..1 + u.len()].copy_from_slice(u);
            assert_eq!(InternetGetCertByURLA(url_raw.as_ptr().add(1), p, 60), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INTERNET_ITEM_NOT_FOUND);
            assert!(out.iter().all(|&b| b == 0x77));
        }
    }
}
