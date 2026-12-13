//! WinINet Netscape `cookies.txt` import/export for the process-local cookie
//! store (`#108`..`#111`, `-noname`).
//!
//! ABI from Wine 12.0-rc2 `dlls/wininet/wininet.spec` (#108..#111) and
//! WinSDK `Winineti.h` (`ImportCookieFileA/W`, `ExportCookieFileA/W`).
//! File I/O goes strictly through the guest Win32 VFS (`CreateFileW`).
//! Only process-local cookies are touched; no external network or host
//! browser stores are accessed.

use super::{canonical_host, fail, guest_text, Cookie, PROFILE, STORE_BYTES};
use crate::kernel32::file::{CreateFileW, ReadFile, SetFilePointerEx, WriteFile};
use crate::kernel32::threads::CloseHandle;
use crate::strings;
use crate::types::{
    err, now_filetime, BOOL, FALSE, HANDLE, INVALID_HANDLE_VALUE, LPCSTR, LPCWSTR, TRUE,
};
use std::ptr::null_mut;

const ERROR_WRITE_FAULT: u32 = 29;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const CREATE_ALWAYS: u32 = 2;
const OPEN_EXISTING: u32 = 3;
const OPEN_ALWAYS: u32 = 4;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
const FILE_END: u32 = 2;

/// 100-ns ticks between 1601-01-01 and 1970-01-01.
const UNIX_EPOCH_FILETIME: u64 = 116_444_736_000_000_000;
const TICKS_PER_SEC: u64 = 10_000_000;

struct FileHandle(HANDLE);

impl Drop for FileHandle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

fn filetime_to_unix_secs(ft: u64) -> Option<u64> {
    ft.checked_sub(UNIX_EPOCH_FILETIME)
        .map(|delta| delta / TICKS_PER_SEC)
}

fn unix_secs_to_filetime(secs: u64) -> Option<u64> {
    secs.checked_mul(TICKS_PER_SEC)?
        .checked_add(UNIX_EPOCH_FILETIME)
}

fn parse_bool_field(text: &str) -> Option<bool> {
    if text.eq_ignore_ascii_case("TRUE") {
        Some(true)
    } else if text.eq_ignore_ascii_case("FALSE") {
        Some(false)
    } else {
        None
    }
}

fn parse_netscape_line(line: &str, now: u64) -> Result<Option<(Cookie, bool)>, u32> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let check = trimmed.trim_start_matches([' ', '\t']);
    if check.is_empty() || check.starts_with('#') {
        return Ok(None);
    }
    let mut parts = trimmed.split('\t');
    let (Some(raw_domain), Some(raw_flag), Some(raw_path), Some(raw_secure), Some(raw_exp), Some(name), Some(value)) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(err::ERROR_INVALID_DATA);
    };
    if parts.next().is_some() {
        return Err(err::ERROR_INVALID_DATA);
    }
    let tail_match = parse_bool_field(raw_flag).ok_or(err::ERROR_INVALID_DATA)?;
    let secure = parse_bool_field(raw_secure).ok_or(err::ERROR_INVALID_DATA)?;
    let exp_secs: u64 = raw_exp.parse().map_err(|_| err::ERROR_INVALID_DATA)?;
    if raw_path.is_empty() || !raw_path.starts_with('/') || name.is_empty() {
        return Err(err::ERROR_INVALID_DATA);
    }
    let domain_input = raw_domain.strip_prefix('.').unwrap_or(raw_domain);
    let domain = canonical_host(domain_input)?;
    if !domain.contains('.') && domain.parse::<std::net::IpAddr>().is_err() {
        return Err(err::ERROR_INVALID_NAME);
    }
    let is_ip = domain.parse::<std::net::IpAddr>().is_ok();
    let host_only = is_ip || !tail_match;
    let expires = if exp_secs == 0 {
        None
    } else {
        let ft = unix_secs_to_filetime(exp_secs).ok_or(err::ERROR_INVALID_DATA)?;
        Some(ft)
    };
    let expired = expires.is_some_and(|ft| ft <= now);
    let cookie = Cookie {
        domain,
        host_only,
        path: raw_path.to_lowercase(),
        name: name.to_owned(),
        value: value.to_owned(),
        secure,
        http_only: false,
        third_party: false,
        restricted: false,
        policy: None,
        expires,
    };
    Ok(Some((cookie, expired)))
}

fn format_netscape_line(cookie: &Cookie, exp_secs: u64) -> String {
    let (domain_field, flag) = if cookie.host_only {
        (cookie.domain.clone(), "FALSE")
    } else {
        (format!(".{}", cookie.domain), "TRUE")
    };
    let secure = if cookie.secure { "TRUE" } else { "FALSE" };
    format!(
        "{domain_field}\t{flag}\t{}\t{secure}\t{exp_secs}\t{}\t{}\r\n",
        cookie.path, cookie.name, cookie.value
    )
}

unsafe fn read_guest_file(path: &str) -> Result<Vec<u8>, u32> {
    let wide = strings::to_wide_z(path);
    let handle = CreateFileW(
        wide.as_ptr(),
        GENERIC_READ,
        FILE_SHARE_READ,
        null_mut(),
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        null_mut(),
    );
    if handle == INVALID_HANDLE_VALUE {
        return Err(crate::teb::last_error());
    }
    let _guard = FileHandle(handle);
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let mut read = 0u32;
        if ReadFile(
            handle,
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
            &mut read,
            null_mut(),
        ) == FALSE
        {
            return Err(crate::teb::last_error());
        }
        if read == 0 {
            break;
        }
        let n = read as usize;
        if data.len().saturating_add(n) > STORE_BYTES {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        data.try_reserve(n)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        data.extend_from_slice(&buf[..n]);
    }
    Ok(data)
}

unsafe fn write_guest_file(path: &str, append: bool, payload: &[u8]) -> Result<(), u32> {
    let wide = strings::to_wide_z(path);
    let disposition = if append { OPEN_ALWAYS } else { CREATE_ALWAYS };
    let handle = CreateFileW(
        wide.as_ptr(),
        GENERIC_WRITE,
        FILE_SHARE_READ,
        null_mut(),
        disposition,
        FILE_ATTRIBUTE_NORMAL,
        null_mut(),
    );
    if handle == INVALID_HANDLE_VALUE {
        return Err(crate::teb::last_error());
    }
    let _guard = FileHandle(handle);
    let mut offset = 0i64;
    if append && SetFilePointerEx(handle, 0, &mut offset, FILE_END) == FALSE {
        return Err(crate::teb::last_error());
    }
    let mut written_total = 0usize;
    while written_total < payload.len() {
        let chunk = &payload[written_total..];
        let to_write = chunk.len().min(u32::MAX as usize) as u32;
        let mut written = 0u32;
        if WriteFile(
            handle,
            chunk.as_ptr().cast(),
            to_write,
            &mut written,
            null_mut(),
        ) == FALSE
        {
            return Err(crate::teb::last_error());
        }
        if written == 0 {
            return Err(ERROR_WRITE_FAULT);
        }
        written_total += written as usize;
    }
    Ok(())
}

unsafe fn import_impl(filename: *const u8, wide: bool) -> BOOL {
    let path = match guest_text(filename, wide) {
        Ok(p) if !p.is_empty() => p,
        Ok(_) => return fail(err::ERROR_INVALID_PARAMETER),
        Err(code) => return fail(code),
    };
    let bytes = match read_guest_file(&path) {
        Ok(data) => data,
        Err(code) => return fail(code),
    };
    let text = match std::str::from_utf8(&bytes) {
        Ok(s) => s,
        Err(_) => return fail(err::ERROR_INVALID_DATA),
    };
    let now = now_filetime();
    let mut parsed = Vec::new();
    for line in text.split('\n') {
        match parse_netscape_line(line, now) {
            Ok(Some(item)) => parsed.push(item),
            Ok(None) => {}
            Err(code) => return fail(code),
        }
    }
    let mut changed = false;
    {
        let mut profile = crate::thread::defer_lock(&PROFILE);
        let decisions_size = profile.decision_bytes;
        let cookies = &mut profile.cookies;
        cookies.retain(|c| c.expires.is_none_or(|date| date > now));
        for (cookie, expired) in parsed {
            let old = cookies.iter().position(|c| {
                c.domain == cookie.domain
                    && c.path == cookie.path
                    && c.name.eq_ignore_ascii_case(&cookie.name)
            });
            if let Some(i) = old {
                if cookies[i].http_only {
                    continue;
                }
            }
            if expired {
                if let Some(i) = old {
                    cookies.remove(i);
                    changed = true;
                }
                continue;
            }
            let used: usize = cookies.iter().map(Cookie::storage).sum::<usize>() + decisions_size;
            let replaced = old.map_or(0, |i| cookies[i].storage());
            if used - replaced + cookie.storage() > STORE_BYTES
                || (old.is_none() && cookies.try_reserve(1).is_err())
            {
                return fail(err::ERROR_NOT_ENOUGH_MEMORY);
            }
            if let Some(i) = old {
                cookies.remove(i);
            }
            cookies.push(cookie);
            changed = true;
        }
    }
    if changed {
        super::super::cache::containers::cookie_changed();
    }
    TRUE
}

unsafe fn export_impl(filename: *const u8, append: BOOL, wide: bool) -> BOOL {
    let path = match guest_text(filename, wide) {
        Ok(p) if !p.is_empty() => p,
        Ok(_) => return fail(err::ERROR_INVALID_PARAMETER),
        Err(code) => return fail(code),
    };
    let now = now_filetime();
    let lines: Vec<String> = {
        let mut profile = crate::thread::defer_lock(&PROFILE);
        profile
            .cookies
            .retain(|c| c.expires.is_none_or(|date| date > now));
        profile
            .cookies
            .iter()
            .filter_map(|c| {
                if c.http_only {
                    return None;
                }
                let exp = c.expires?;
                if exp <= now {
                    return None;
                }
                let secs = filetime_to_unix_secs(exp)?;
                Some(format_netscape_line(c, secs))
            })
            .collect()
    };
    let mut payload = String::new();
    if append == FALSE {
        payload.push_str("# Netscape HTTP Cookie File\r\n# Exported by WinINet\r\n\r\n");
    }
    for line in lines {
        payload.push_str(&line);
    }
    match write_guest_file(&path, append != FALSE, payload.as_bytes()) {
        Ok(()) => TRUE,
        Err(code) => fail(code),
    }
}

pub(in super::super) unsafe extern "win64" fn import_cookie_file_a(filename: LPCSTR) -> BOOL {
    import_impl(filename, false)
}

pub(in super::super) unsafe extern "win64" fn import_cookie_file_w(filename: LPCWSTR) -> BOOL {
    import_impl(filename.cast(), true)
}

pub(in super::super) unsafe extern "win64" fn export_cookie_file_a(
    filename: LPCSTR,
    append: BOOL,
) -> BOOL {
    export_impl(filename, append, false)
}

pub(in super::super) unsafe extern "win64" fn export_cookie_file_w(
    filename: LPCWSTR,
    append: BOOL,
) -> BOOL {
    export_impl(filename.cast(), append, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{InternetGetCookieExA, InternetSetCookieExA};
    use std::ptr::null;

    #[test]
    fn netscape_cookie_line_round_trip_and_rejection() {
        let now = now_filetime();
        let future_secs = filetime_to_unix_secs(now).unwrap() + 86_400;
        let line = format!(".example.invalid\tTRUE\t/app\tTRUE\t{future_secs}\tsid\tabc123\r\n");
        let (cookie, expired) = parse_netscape_line(&line, now).unwrap().unwrap();
        assert!(!expired);
        assert_eq!(cookie.domain, "example.invalid");
        assert!(!cookie.host_only);
        assert_eq!(cookie.path, "/app");
        assert!(cookie.secure);
        assert_eq!(cookie.name, "sid");
        assert_eq!(cookie.value, "abc123");
        assert_eq!(format_netscape_line(&cookie, future_secs), line);

        // Comments and blank lines are skipped.
        assert!(parse_netscape_line("# Netscape HTTP Cookie File\r\n", now)
            .unwrap()
            .is_none());
        assert!(parse_netscape_line("   \r\n", now).unwrap().is_none());

        // Malformed lines fail cleanly.
        assert_eq!(
            parse_netscape_line("only\ttwo\tcolumns", now).err().expect("malformed cookie line must fail"),
            err::ERROR_INVALID_DATA
        );
        assert_eq!(
            parse_netscape_line("example.invalid\tMAYBE\t/\tFALSE\t0\ta\tb", now).err().expect("malformed cookie line must fail"),
            err::ERROR_INVALID_DATA
        );
        assert_eq!(
            parse_netscape_line("example.invalid\tFALSE\trelative\tFALSE\t0\ta\tb", now)
                .err().expect("malformed cookie line must fail"),
            err::ERROR_INVALID_DATA
        );
    }

    #[test]
    fn import_export_cookie_file_rejects_null_and_round_trips_in_vfs() {
        let _mount = crate::path::tests::temp_mount(r"C:\Temp");
        unsafe {
            assert_eq!(import_cookie_file_a(null()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(export_cookie_file_w(null(), FALSE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let url = c"https://cookie-io.invalid/app/".as_ptr().cast();
            assert_ne!(
                InternetSetCookieExA(
                    url,
                    null(),
                    c"persist=val42; path=/app; secure; expires=Fri, 31 Dec 2038 23:59:59 GMT"
                        .as_ptr()
                        .cast(),
                    0,
                    0
                ),
                0
            );
            let file_a = c"C:\\Temp\\wininet_cookies_test.txt".as_ptr().cast();
            let _ = crate::kernel32::file::CreateDirectoryA(c"C:\\Temp".as_ptr().cast(), null_mut());
            assert_eq!(export_cookie_file_a(file_a, FALSE), TRUE);

            // Clear cookie by expiring it, then re-import via wide path on odd alignment.
            assert_ne!(
                InternetSetCookieExA(
                    url,
                    null(),
                    c"persist=; path=/app; secure; expires=Thu, 01 Jan 1970 00:00:00 GMT"
                        .as_ptr()
                        .cast(),
                    0,
                    0
                ),
                0
            );
            let mut raw = [0x55u8; 128];
            let wide_unaligned = raw.as_mut_ptr().add(1).cast::<u16>();
            strings::write_wide_z(wide_unaligned, 63, "C:\\Temp\\wininet_cookies_test.txt");
            assert_eq!(import_cookie_file_w(wide_unaligned), TRUE);
            assert_eq!(raw[0], 0x55);

            let mut out = [0u8; 128];
            let mut len = out.len() as u32;
            assert_eq!(
                InternetGetCookieExA(url, null(), out.as_mut_ptr(), &mut len, 0, null_mut()),
                TRUE
            );
            let got = strings::read_ansi_z(out.as_ptr(), out.len());
            assert!(got.contains("persist=val42"), "got={got}");
            let _ = crate::kernel32::file::DeleteFileA(file_a);
        }
    }
}
