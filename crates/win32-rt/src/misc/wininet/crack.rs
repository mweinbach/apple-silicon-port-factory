//! InternetCrackUrl for WinINet schemes outside the HTTP transport parser.
//!
//! Based on Wine 12.0-rc2 dlls/wininet/{internet.c,tests/url.c} and
//! include/wininet.h. Copyright 1999 Corel Corporation, 2002 CodeWeavers,
//! Jaco Greeff and TransGaming Technologies Inc., 2004 Mike McCormack.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! This splits text only. File names are converted to Windows syntax
//! using the shell utility. No files, resources or connections are opened.

use super::{fail, scheme_name, ICU_DECODE, ICU_ESCAPE, URL_COMPONENTSA, URL_COMPONENTSW};
use crate::misc::shlwapi::{PathCreateFromUrlW, UrlUnescapeW};
use crate::strings;
use crate::types::{err, BOOL, LPCSTR, LPCWSTR, S_OK, TRUE};
use std::borrow::Cow;
use std::mem::{offset_of, size_of};
use std::ops::Range;
use std::ptr::null_mut;

const ERROR_INTERNET_INVALID_URL: u32 = 12005;
const ERROR_INTERNET_UNRECOGNIZED_SCHEME: u32 = 12006;
const INTERNET_SCHEME_UNKNOWN: i32 = -1;
const INTERNET_SCHEME_FTP: i32 = 1;
const INTERNET_SCHEME_FILE: i32 = 5;
const INTERNET_SCHEME_RES: i32 = 11;

const _: () = {
    assert!(size_of::<URL_COMPONENTSW>() == 104);
    assert!(size_of::<URL_COMPONENTSA>() == 104);
    assert!(offset_of!(URL_COMPONENTSW, n_port) == 36);
    assert!(offset_of!(URL_COMPONENTSA, lpsz_user_name) == 40);
    assert!(offset_of!(URL_COMPONENTSW, dw_extra_info_length) == 96);
};

struct Parts {
    scheme: i32,
    port: u16,
    scheme_text: Range<usize>,
    user: Option<Range<usize>>,
    password: Option<Range<usize>>,
    host: Option<Range<usize>>,
    path: Range<usize>,
    extra: Option<Range<usize>>,
}

fn port(text: &str) -> Result<u16, u32> {
    if text.is_empty() {
        return Ok(0);
    }
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ERROR_INTERNET_INVALID_URL);
    }
    text.parse().map_err(|_| ERROR_INTERNET_INVALID_URL)
}

// The ranges refer to UTF-8 byte boundaries in our own copy. They are
// converted to offsets in the original ANSI or UTF-16 input only when a
// caller explicitly requests pointers instead of providing output buffers.
fn split(url: &str, want_extra: bool) -> Result<Parts, u32> {
    let colon = url.find(':').ok_or(ERROR_INTERNET_UNRECOGNIZED_SCHEME)?;
    let text = &url[..colon];
    if text.is_empty()
        || !text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'.'))
    {
        return Err(ERROR_INTERNET_UNRECOGNIZED_SCHEME);
    }
    let scheme = (1..=INTERNET_SCHEME_RES)
        .find(|&id| scheme_name(id).is_some_and(|s| s.eq_ignore_ascii_case(text)))
        .unwrap_or(INTERNET_SCHEME_UNKNOWN);
    let after = colon + 1;
    let extra = url[after..].find(['?', '#']).map(|offset| after + offset);
    let end = extra.unwrap_or(url.len());
    let mut path = after;
    let mut parts = Parts {
        scheme,
        port: 0,
        scheme_text: 0..colon,
        user: None,
        password: None,
        host: None,
        path: after..after,
        extra: extra.map(|offset| offset..url.len()),
    };
    if url[after..end].starts_with("//") {
        let start = after + 2;
        let stop = url[start..end]
            .find('/')
            .map_or(end, |offset| start + offset);
        let mut host = start;
        if let Some(at) = url[start..stop].find('@') {
            let at = start + at;
            let user = url[start..at]
                .rfind(':')
                .map_or(at, |offset| start + offset);
            parts.user = Some(start..user);
            if user + 1 < at {
                parts.password = Some(user + 1..at);
            }
            host = at + 1;
        }
        path = stop;
        let authority = &url[host..stop];
        if scheme == INTERNET_SCHEME_RES {
            // A module name such as C:\\dir\\module.dll includes its drive colon.
            parts.host = Some(host..stop);
        } else if scheme == INTERNET_SCHEME_FILE
            && authority.split(':').next().unwrap_or("").len() <= 1
        {
            // file://C:/path and file:///C:/path both have no authority,
            // but expose different source offsets and escaping behavior.
            path = host;
        } else {
            let separator = if authority.starts_with('[') {
                let close = authority.find(']').ok_or(ERROR_INTERNET_INVALID_URL)?;
                authority[1..close]
                    .parse::<std::net::Ipv6Addr>()
                    .map_err(|_| ERROR_INTERNET_INVALID_URL)?;
                match &authority[close + 1..] {
                    "" => None,
                    rest if rest.starts_with(':') => Some(close + 1),
                    _ => return Err(ERROR_INTERNET_INVALID_URL),
                }
            } else {
                authority.find(':')
            };
            if let Some(separator) = separator {
                parts.host = Some(host..host + separator);
                parts.port = port(&authority[separator + 1..])?;
            } else {
                parts.host = Some(host..stop);
                // Wine's Gopher crack tests return port zero if omitted.
                if scheme == INTERNET_SCHEME_FTP {
                    parts.port = 21;
                }
            }
        }
    }
    let path_end = if want_extra && extra.is_some() {
        end
    } else {
        url[path..]
            .find('\n')
            .map_or(url.len(), |offset| path + offset)
    };
    parts.path = path..path_end;
    Ok(parts)
}

fn unescape(text: &str, wide: bool) -> Result<String, u32> {
    const URL_UNESCAPE_AS_UTF8: u32 = 0x0004_0000;
    let mut raw = strings::to_wide_z(text);
    let mut out = vec![0u16; raw.len()];
    let mut count = out.len() as u32;
    if unsafe {
        UrlUnescapeW(
            raw.as_mut_ptr(),
            out.as_mut_ptr(),
            &mut count,
            if wide { URL_UNESCAPE_AS_UTF8 } else { 0 },
        )
    } != S_OK
        || out[..count as usize].contains(&0)
    {
        return Err(ERROR_INTERNET_INVALID_URL);
    }
    String::from_utf16(&out[..count as usize]).map_err(|_| ERROR_INTERNET_INVALID_URL)
}

fn file_path(url: &str, span: &Range<usize>, decode: bool, wide: bool) -> Result<String, u32> {
    let raw = &url[span.clone()];
    let mut path = if raw.starts_with('/') {
        if raw.contains("%00") {
            return Err(ERROR_INTERNET_INVALID_URL);
        }
        let source = strings::to_wide_z(&url[..span.end]);
        let mut out = vec![0u16; source.len() + 2];
        let mut size = out.len() as u32;
        if unsafe { PathCreateFromUrlW(source.as_ptr(), out.as_mut_ptr(), &mut size, 0) } != S_OK {
            return Err(ERROR_INTERNET_INVALID_URL);
        }
        String::from_utf16(&out[..size as usize]).map_err(|_| ERROR_INTERNET_INVALID_URL)?
    } else if decode {
        unescape(raw, wide)?.replace('/', "\\")
    } else {
        raw.replace('/', "\\")
    };
    if path.ends_with("\\.") || path.ends_with("\\..") {
        path.push('\\');
    }
    Ok(path)
}

fn units(text: &str, wide: bool) -> usize {
    if wide {
        text.encode_utf16().count()
    } else {
        text.chars().count()
    }
}

unsafe fn fill(
    raw: *const u8,
    url: &str,
    flags: u32,
    components: *mut URL_COMPONENTSW,
    wide: bool,
) -> Result<(), u32> {
    if url.is_empty() || flags & !(ICU_DECODE | ICU_ESCAPE) != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    // Microsoft Learn InternetCrackUrl documents both flags as expanding
    // escape sequences, exclusively in caller-provided destination buffers.
    let decode = flags & (ICU_DECODE | ICU_ESCAPE) != 0;
    let mut c = components.read_unaligned();
    let parts = split(url, c.dw_extra_info_length != 0)?;
    c.n_scheme = parts.scheme;
    c.n_port = parts.port;
    let mut copies = Vec::with_capacity(6);
    let fields = [
        (
            &mut c.lpsz_scheme,
            &mut c.dw_scheme_length,
            Some(parts.scheme_text),
            false,
        ),
        (
            &mut c.lpsz_host_name,
            &mut c.dw_host_name_length,
            parts.host,
            false,
        ),
        (
            &mut c.lpsz_user_name,
            &mut c.dw_user_name_length,
            parts.user,
            false,
        ),
        (
            &mut c.lpsz_password,
            &mut c.dw_password_length,
            parts.password,
            false,
        ),
        (
            &mut c.lpsz_url_path,
            &mut c.dw_url_path_length,
            Some(parts.path),
            c.n_scheme == INTERNET_SCHEME_FILE,
        ),
        (
            &mut c.lpsz_extra_info,
            &mut c.dw_extra_info_length,
            parts.extra,
            false,
        ),
    ];
    for (pointer, count, range, file) in fields {
        if *count == 0 {
            if !pointer.is_null() {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            continue;
        }
        if pointer.is_null() {
            if decode {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            if let Some(span) = range {
                let offset = units(&url[..span.start], wide);
                *pointer = raw.add(offset * if wide { 2 } else { 1 }).cast_mut().cast();
                *count = units(&url[span], wide) as u32;
            } else {
                *pointer = null_mut();
                *count = 0;
            }
            continue;
        }
        let value = match range {
            Some(span) if file => Cow::Owned(file_path(url, &span, decode, wide)?),
            Some(span) if decode => Cow::Owned(unescape(&url[span], wide)?),
            Some(span) => Cow::Borrowed(&url[span]),
            None => Cow::Borrowed(""),
        };
        if !wide && value.chars().any(|c| c as u32 > 255) {
            return Err(ERROR_INTERNET_INVALID_URL);
        }
        let len = units(&value, wide);
        if len >= *count as usize {
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
        *count = len as u32;
        copies.push((*pointer, len + 1, value));
    }
    // A late shortage or malformed component cannot modify earlier buffers.
    for (pointer, capacity, value) in copies {
        if wide {
            strings::write_wide_z(pointer, capacity, &value);
        } else {
            let out = pointer.cast::<u8>();
            for (index, ch) in value.chars().enumerate() {
                out.add(index).write_unaligned(ch as u8);
            }
            out.add(capacity - 1).write_unaligned(0);
        }
    }
    components.write_unaligned(c);
    Ok(())
}

unsafe fn crack(
    raw: *const u8,
    len: u32,
    flags: u32,
    components: *mut URL_COMPONENTSW,
    wide: bool,
) -> Option<BOOL> {
    if raw.is_null()
        || components.is_null()
        || components.cast::<u32>().read_unaligned() as usize != size_of::<URL_COMPONENTSW>()
    {
        return Some(fail(err::ERROR_INVALID_PARAMETER));
    }
    let limit = if len == 0 {
        strings::DEFAULT_MAX_STR_LEN
    } else {
        (len as usize).min(strings::DEFAULT_MAX_STR_LEN)
    };
    // Keep HTTP(S) on the shared URL implementation. Do not decode, read
    // beyond a counted prefix or materialize the full input twice.
    let mut prefix = [0u8; 6];
    for (i, byte) in prefix.iter_mut().take(limit).enumerate() {
        let unit = if wide {
            raw.cast::<u16>().add(i).read_unaligned()
        } else {
            u16::from(raw.add(i).read_unaligned())
        };
        if unit == 0 || unit > 127 {
            break;
        }
        *byte = (unit as u8).to_ascii_lowercase();
    }
    if prefix.starts_with(b"http:") || &prefix == b"https:" {
        return None;
    }
    let read = || -> Result<String, u32> {
        if wide {
            let units = strings::read_wide_units_z(raw.cast(), limit);
            if units.len() == strings::DEFAULT_MAX_STR_LEN && len as usize != limit {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            String::from_utf16(&units).map_err(|_| err::ERROR_INVALID_PARAMETER)
        } else {
            let bytes = strings::read_ansi_bytes_z(raw, limit);
            if bytes.len() == strings::DEFAULT_MAX_STR_LEN && len as usize != limit {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            // Map each octet reversibly into one scalar. URL delimiters
            // are ASCII, so this preserves even non-UTF-8 byte offsets and
            // copied data without changing the caller's encoding.
            Ok(bytes.into_iter().map(char::from).collect())
        }
    };
    Some(
        match read().and_then(|text| fill(raw, &text, flags, components, wide)) {
            Ok(()) => TRUE,
            Err(code) => fail(code),
        },
    )
}

pub(in crate::misc) unsafe fn crack_other_url_a(
    url: LPCSTR,
    len: u32,
    flags: u32,
    components: *mut URL_COMPONENTSA,
) -> Option<BOOL> {
    crack(url, len, flags, components.cast(), false)
}

pub(in crate::misc) unsafe fn crack_other_url_w(
    url: LPCWSTR,
    len: u32,
    flags: u32,
    components: *mut URL_COMPONENTSW,
) -> Option<BOOL> {
    crack(url.cast(), len, flags, components, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::wininet::{InternetCrackUrlA, InternetCrackUrlW, InternetCreateUrlA};
    use crate::types::FALSE;
    use std::ffi::CString;

    fn components() -> URL_COMPONENTSA {
        let mut c: URL_COMPONENTSA = unsafe { std::mem::zeroed() };
        c.dw_struct_size = size_of::<URL_COMPONENTSA>() as u32;
        c
    }

    fn components_w() -> URL_COMPONENTSW {
        let mut c: URL_COMPONENTSW = unsafe { std::mem::zeroed() };
        c.dw_struct_size = size_of::<URL_COMPONENTSW>() as u32;
        c
    }

    #[test]
    fn borrowed_components_point_into_the_counted_source_and_recompose() {
        unsafe {
            let raw = "FtP://guest:tag@archive.invalid:2121/π🌏?a=1#end";
            let source = format!("{raw}ignored");
            let p = source.as_ptr();
            let len = raw.len() as u32;
            let mut c = components();
            c.dw_scheme_length = 1;
            c.dw_user_name_length = 1;
            c.dw_password_length = 1;
            c.dw_host_name_length = 1;
            c.dw_url_path_length = 1;
            c.dw_extra_info_length = 1;
            let mut storage = [0x33u8; 106];
            let out = storage.as_mut_ptr().add(1).cast::<URL_COMPONENTSA>();
            out.write_unaligned(c);
            assert_eq!(InternetCrackUrlA(p, len, 0, out), TRUE);
            let c = out.read_unaligned();
            assert_eq!((c.n_scheme, c.n_port), (1, 2121));
            for (pointer, size, text) in [
                (c.lpsz_scheme, c.dw_scheme_length, "FtP"),
                (c.lpsz_user_name, c.dw_user_name_length, "guest"),
                (c.lpsz_password, c.dw_password_length, "tag"),
                (c.lpsz_host_name, c.dw_host_name_length, "archive.invalid"),
                (c.lpsz_url_path, c.dw_url_path_length, "/π🌏"),
                (c.lpsz_extra_info, c.dw_extra_info_length, "?a=1#end"),
            ] {
                assert_eq!(pointer.cast_const(), p.add(raw.find(text).unwrap()));
                assert_eq!(size as usize, text.len());
            }
            assert_eq!((storage[0], storage[105]), (0x33, 0x33));
            let mut result = [0xeeu8; 128];
            let mut size = 128;
            assert_eq!(
                InternetCreateUrlA(out, 0, result.as_mut_ptr(), &mut size),
                TRUE
            );
            assert_eq!(size, len);
            assert_eq!(strings::read_ansi_z(result.as_ptr(), 128), raw);

            let mut w = components_w();
            w.dw_host_name_length = 1;
            w.dw_url_path_length = 1;
            w.dw_extra_info_length = 1;
            let mut aligned = [0x44u8; 256];
            let p = aligned.as_mut_ptr().add(1).cast::<u16>();
            strings::write_wide_z(p, 127, &source);
            let count = raw.encode_utf16().count() as u32;
            assert_eq!(InternetCrackUrlW(p, count, 0, &mut w), TRUE);
            assert_eq!((w.n_scheme, w.n_port), (1, 2121));
            assert_eq!(w.dw_url_path_length, 4);
            assert_eq!(w.lpsz_extra_info, w.lpsz_url_path.add(4));
            assert_eq!(w.dw_extra_info_length, 8);
            assert_eq!(strings::read_wide_len(w.lpsz_extra_info, 8), "?a=1#end");
            assert_eq!((aligned[0], aligned[255]), (0x44, 0x44));
        }
    }

    #[test]
    fn wininet_schemes_recognize_opaque_paths_and_resource_module_names() {
        unsafe {
            for (text, scheme, port, host, path) in [
                ("ftp://files.invalid/a#x", 1, 21, "files.invalid", "/a#x"),
                (
                    "gopher://menu.invalid/path#id",
                    2,
                    0,
                    "menu.invalid",
                    "/path#id",
                ),
                ("news:list.name", 6, 0, "", "list.name"),
                (
                    "mailto:person@address.invalid",
                    7,
                    0,
                    "",
                    "person@address.invalid",
                ),
                ("socks://[::1]:1080", 8, 1080, "[::1]", ""),
                ("javascript:void(0)", 9, 0, "", "void(0)"),
                ("vbscript:example", 10, 0, "", "example"),
                (
                    r"res://C:\dir\lib.dll/info",
                    11,
                    0,
                    r"C:\dir\lib.dll",
                    "/info",
                ),
                ("about:blank", -1, 0, "", "blank"),
                (r"C:\file.txt", -1, 0, "", r"\file.txt"),
                ("app+x://host:65535/a\nrest", -1, 65535, "host", "/a"),
            ] {
                let source = CString::new(text).unwrap();
                let mut c = components();
                let mut out = [0xccu8; 64];
                let mut server = [0xeeu8; 32];
                c.lpsz_host_name = server.as_mut_ptr();
                c.dw_host_name_length = 32;
                c.lpsz_url_path = out.as_mut_ptr();
                c.dw_url_path_length = 64;
                assert_eq!(
                    InternetCrackUrlA(source.as_ptr().cast(), 0, 0, &mut c),
                    TRUE,
                    "{text}"
                );
                assert_eq!((c.n_scheme, c.n_port), (scheme, port));
                assert_eq!(strings::read_ansi_z(server.as_ptr(), 32), host);
                assert_eq!(strings::read_ansi_z(out.as_ptr(), 64), path);
                assert_eq!(c.dw_url_path_length as usize, path.len());
                assert_eq!(c.dw_host_name_length as usize, host.len());
            }
        }
    }

    #[test]
    fn file_borrows_keep_the_url_text_and_copies_convert_paths() {
        unsafe {
            for (text, path) in [
                ("file:///C:/A%20B/path", r"C:\A B\path"),
                ("file://C:/A%20B/path", r"C:\A%20B\path"),
                ("file:///C:/A%20B/..", r"C:\A B\..\"),
                ("file://C:/A%20B/.", r"C:\A%20B\.\"),
                ("file://#fragment", ""),
                ("file://?q", ""),
            ] {
                let source = strings::to_wide_z(text);
                let mut w = components_w();
                w.dw_host_name_length = 1;
                w.dw_url_path_length = 1;
                w.dw_extra_info_length = 1;
                assert_eq!(InternetCrackUrlW(source.as_ptr(), 0, 0, &mut w), TRUE);
                assert_eq!(w.n_scheme, 5);
                assert!(w.lpsz_host_name.is_null());
                assert_eq!(w.lpsz_url_path.cast_const(), source.as_ptr().add(7));
                let mut output = [0x44u8; 130];
                let mut extra = [0u16; 16];
                let mut copy = components_w();
                copy.lpsz_url_path = output.as_mut_ptr().add(1).cast();
                copy.dw_url_path_length = 64;
                copy.lpsz_extra_info = extra.as_mut_ptr();
                copy.dw_extra_info_length = 16;
                assert_eq!(InternetCrackUrlW(source.as_ptr(), 0, 0, &mut copy), TRUE);
                assert_eq!(strings::read_wide_z(copy.lpsz_url_path, 64), path);
                assert_eq!(
                    copy.dw_url_path_length as usize,
                    path.encode_utf16().count()
                );
                assert_eq!((output[0], output[129]), (0x44, 0x44));
            }
        }
    }

    #[test]
    fn ansi_pointer_offsets_and_copy_lengths_count_original_octets() {
        unsafe {
            let input = b"ftp://t\xe9st.invalid/\xff%F1#x\0ignored";
            let mut c = components();
            c.dw_host_name_length = 1;
            c.dw_url_path_length = 1;
            c.dw_extra_info_length = 1;
            assert_eq!(
                InternetCrackUrlA(input.as_ptr(), input.len() as u32, 0, &mut c),
                TRUE
            );
            assert_eq!(c.lpsz_host_name.cast_const(), input.as_ptr().add(6));
            assert_eq!(c.dw_host_name_length, 12);
            assert_eq!(c.lpsz_url_path.cast_const(), input.as_ptr().add(18));
            assert_eq!(c.dw_url_path_length, 5);
            assert_eq!(c.lpsz_extra_info.cast_const(), input.as_ptr().add(23));
            assert_eq!(c.dw_extra_info_length, 2);
            let mut recomposed = [0x55u8; 48];
            let mut bytes = 47;
            assert_eq!(
                InternetCreateUrlA(&c, 0, recomposed.as_mut_ptr(), &mut bytes),
                TRUE
            );
            assert_eq!(&recomposed[..=bytes as usize], &input[..26]);
            assert_eq!(recomposed[26], 0x55);
            bytes = 47;
            assert_eq!(
                InternetCreateUrlA(&c, ICU_ESCAPE, recomposed.as_mut_ptr(), &mut bytes),
                TRUE
            );
            assert_eq!(
                &recomposed[..=bytes as usize],
                b"ftp://t\xe9st.invalid/%FF%25F1%23x\0"
            );
            let mut storage = [0x33u8; 10];
            let mut copy = components();
            copy.lpsz_url_path = storage.as_mut_ptr().add(1);
            copy.dw_url_path_length = 8;
            assert_eq!(
                InternetCrackUrlA(input.as_ptr(), 0, ICU_ESCAPE, &mut copy),
                TRUE
            );
            assert_eq!(copy.dw_url_path_length, 5);
            assert_eq!(&storage[..8], b"3/\xff\xf1#x\x003");
        }
    }

    #[test]
    fn wide_decode_counts_surrogate_pairs_and_rejects_embedded_terminators() {
        unsafe {
            let mut storage = [0x71u8; 14];
            let mut c = components_w();
            c.lpsz_url_path = storage.as_mut_ptr().add(1).cast();
            c.dw_url_path_length = 4;
            let input = strings::to_wide_z("ftp://host/%F0%9F%9A%A2");
            assert_eq!(
                InternetCrackUrlW(input.as_ptr(), 0, ICU_DECODE, &mut c),
                TRUE
            );
            assert_eq!(c.dw_url_path_length, 3);
            assert_eq!(strings::read_wide_z(c.lpsz_url_path, 4), "/🚢");
            assert_eq!((storage[0], storage[9]), (0x71, 0x71));

            let saved = storage;
            for value in ["ftp://host/%00x", "file:///C:/%00name"] {
                let invalid = strings::to_wide_z(value);
                c.dw_url_path_length = 6;
                assert_eq!(
                    InternetCrackUrlW(invalid.as_ptr(), 0, ICU_ESCAPE, &mut c),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), ERROR_INTERNET_INVALID_URL);
                assert_eq!(storage, saved);
                assert_eq!(c.dw_url_path_length, 6);
            }
        }
    }

    #[test]
    fn transforms_require_buffers_and_shortages_are_atomic() {
        unsafe {
            let source = c"ftp://host.invalid/a%20b?x".as_ptr().cast();
            let mut c = components();
            c.dw_url_path_length = 1;
            assert_eq!(InternetCrackUrlA(source, 0, ICU_DECODE, &mut c), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert!(c.lpsz_url_path.is_null());
            let mut path = [0x33u8; 12];
            let mut host = [0x22u8; 32];
            c.lpsz_host_name = host.as_mut_ptr();
            c.dw_host_name_length = 32;
            c.lpsz_url_path = path.as_mut_ptr();
            c.dw_url_path_length = 6;
            assert_eq!(InternetCrackUrlA(source, 0, ICU_DECODE, &mut c), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(path, [0x33; 12]);
            assert_eq!(host, [0x22; 32]);
            assert_eq!(c.dw_host_name_length, 32);
            c.dw_url_path_length = 7;
            assert_eq!(InternetCrackUrlA(source, 0, ICU_DECODE, &mut c), TRUE);
            assert_eq!(strings::read_ansi_z(path.as_ptr(), 12), "/a b?x");
            assert_eq!(c.dw_url_path_length, 6);
            let mut c = components();
            for text in ["ftp://host:65536", "socks://[broken]", "ftp://host:no"] {
                let text = CString::new(text).unwrap();
                assert_eq!(InternetCrackUrlA(text.as_ptr().cast(), 0, 0, &mut c), FALSE);
                assert_eq!(crate::teb::last_error(), ERROR_INTERNET_INVALID_URL);
            }
            assert_eq!(
                InternetCrackUrlA(c"relative".as_ptr().cast(), 0, 0, &mut c),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INTERNET_UNRECOGNIZED_SCHEME);
            assert!(crack_other_url_a(c"hTtPs://host".as_ptr().cast(), 0, 0, &mut c).is_none());
            let text = strings::to_wide_z("HTTP://host");
            assert!(crack_other_url_w(text.as_ptr(), 0, 0, &mut components_w()).is_none());
        }
    }
}
