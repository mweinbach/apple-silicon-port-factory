//! URL utilities and HashData adapted from Wine 12.0-rc2
//! dlls/kernelbase/path.c (Copyright 2018 Nikolay Sivov and Zhiyi Zhang,
//! 2021-2023 Zebediah Figura). Test vectors from dlls/shlwapi/tests/url.c
//! (Copyright 2002 Matthew Mastracci, 2007-2010 Detlef Riekenberg).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::misc::shell32::{
    parse_shell_scheme, PathCreateFromUrlW, UrlEscapeW, URL_SCHEME_ABOUT, URL_SCHEME_FILE,
    URL_SCHEME_FTP, URL_SCHEME_GOPHER, URL_SCHEME_HTTP, URL_SCHEME_HTTPS, URL_SCHEME_JAVASCRIPT,
    URL_SCHEME_MAILTO, URL_SCHEME_NEWS, URL_SCHEME_NNTP, URL_SCHEME_SHELL, URL_SCHEME_SNEWS,
    URL_SCHEME_TELNET, URL_SCHEME_UNKNOWN, URL_SCHEME_VBSCRIPT,
};
use crate::strings::{cstr_slice, from_ansi, to_wide_z, wide_vec_unaligned};
use crate::types::*;
use std::ptr::{copy_nonoverlapping, null};

#[rustfmt::skip]
const HASH_LOOKUP: [u8; 256] = [
    0x01, 0x0e, 0x6e, 0x19, 0x61, 0xae, 0x84, 0x77, 0x8a, 0xaa, 0x7d, 0x76, 0x1b, 0xe9, 0x8c, 0x33,
    0x57, 0xc5, 0xb1, 0x6b, 0xea, 0xa9, 0x38, 0x44, 0x1e, 0x07, 0xad, 0x49, 0xbc, 0x28, 0x24, 0x41,
    0x31, 0xd5, 0x68, 0xbe, 0x39, 0xd3, 0x94, 0xdf, 0x30, 0x73, 0x0f, 0x02, 0x43, 0xba, 0xd2, 0x1c,
    0x0c, 0xb5, 0x67, 0x46, 0x16, 0x3a, 0x4b, 0x4e, 0xb7, 0xa7, 0xee, 0x9d, 0x7c, 0x93, 0xac, 0x90,
    0xb0, 0xa1, 0x8d, 0x56, 0x3c, 0x42, 0x80, 0x53, 0x9c, 0xf1, 0x4f, 0x2e, 0xa8, 0xc6, 0x29, 0xfe,
    0xb2, 0x55, 0xfd, 0xed, 0xfa, 0x9a, 0x85, 0x58, 0x23, 0xce, 0x5f, 0x74, 0xfc, 0xc0, 0x36, 0xdd,
    0x66, 0xda, 0xff, 0xf0, 0x52, 0x6a, 0x9e, 0xc9, 0x3d, 0x03, 0x59, 0x09, 0x2a, 0x9b, 0x9f, 0x5d,
    0xa6, 0x50, 0x32, 0x22, 0xaf, 0xc3, 0x64, 0x63, 0x1a, 0x96, 0x10, 0x91, 0x04, 0x21, 0x08, 0xbd,
    0x79, 0x40, 0x4d, 0x48, 0xd0, 0xf5, 0x82, 0x7a, 0x8f, 0x37, 0x69, 0x86, 0x1d, 0xa4, 0xb9, 0xc2,
    0xc1, 0xef, 0x65, 0xf2, 0x05, 0xab, 0x7e, 0x0b, 0x4a, 0x3b, 0x89, 0xe4, 0x6c, 0xbf, 0xe8, 0x8b,
    0x06, 0x18, 0x51, 0x14, 0x7f, 0x11, 0x5b, 0x5c, 0xfb, 0x97, 0xe1, 0xcf, 0x15, 0x62, 0x71, 0x70,
    0x54, 0xe2, 0x12, 0xd6, 0xc7, 0xbb, 0x0d, 0x20, 0x5e, 0xdc, 0xe0, 0xd4, 0xf7, 0xcc, 0xc4, 0x2b,
    0xf9, 0xec, 0x2d, 0xf4, 0x6f, 0xb6, 0x99, 0x88, 0x81, 0x5a, 0xd9, 0xca, 0x13, 0xa5, 0xe7, 0x47,
    0xe6, 0x8e, 0x60, 0xe3, 0x3e, 0xb3, 0xf6, 0x72, 0xa2, 0x35, 0xa0, 0xd7, 0xcd, 0xb4, 0x2f, 0x6d,
    0x2c, 0x26, 0x1f, 0x95, 0x87, 0x00, 0xd8, 0x34, 0x3f, 0x17, 0x25, 0x45, 0x27, 0x75, 0x92, 0xb8,
    0xa3, 0xc8, 0xde, 0xeb, 0xf8, 0xf3, 0xdb, 0x0a, 0x98, 0x83, 0x7b, 0xe5, 0xcb, 0x4c, 0x78, 0xd1,
];

pub unsafe extern "win64" fn HashData(src: *const u8, n: u32, dst: *mut u8, size: u32) -> HRESULT {
    if src.is_null() || dst.is_null() {
        return E_INVALIDARG;
    }
    if size == 0 {
        return S_OK;
    }
    // The original counts down from the end of each buffer. Raw byte
    // operations preserve the specified order even when the ranges overlap.
    for j in (0..size as usize).rev() {
        dst.add(j).write(j as u8);
    }
    for i in (0..n as usize).rev() {
        for j in (0..size as usize).rev() {
            let slot = dst.add(j);
            slot.write(HASH_LOOKUP[(src.add(i).read() ^ slot.read()) as usize]);
        }
    }
    S_OK
}

pub unsafe extern "win64" fn UrlHashA(url: LPCSTR, dst: *mut u8, size: u32) -> HRESULT {
    let len = crate::strings::strlen(url);
    let Ok(n) = u32::try_from(len) else {
        return E_INVALIDARG;
    };
    HashData(url, n, dst, size)
}

pub unsafe extern "win64" fn UrlHashW(url: LPCWSTR, dst: *mut u8, size: u32) -> HRESULT {
    if url.is_null() {
        return E_INVALIDARG;
    }
    let text = wide_vec_unaligned(url);
    let Ok((bytes, _)) = crate::kernel32::string::wide_to_mb(0, 0, &text, None) else {
        return E_INVALIDARG;
    };
    let Ok(n) = u32::try_from(bytes.len()) else {
        return E_INVALIDARG;
    };
    HashData(bytes.as_ptr(), n, dst, size)
}

fn without_slash<T: Copy + Into<u16>>(url: &[T], strip: BOOL) -> &[T] {
    if strip != FALSE && url.last().is_some_and(|&c| c.into() == b'/' as u16) {
        &url[..url.len() - 1]
    } else {
        url
    }
}

pub unsafe extern "win64" fn UrlCompareA(a: LPCSTR, b: LPCSTR, ignore_slash: BOOL) -> i32 {
    without_slash(cstr_slice(a), ignore_slash).cmp(without_slash(cstr_slice(b), ignore_slash))
        as i32
}

pub unsafe extern "win64" fn UrlCompareW(a: LPCWSTR, b: LPCWSTR, ignore_slash: BOOL) -> i32 {
    let a = wide_vec_unaligned(a);
    let b = wide_vec_unaligned(b);
    if ignore_slash == FALSE {
        let locale = crate::kernel32::string::GetThreadLocale();
        return crate::kernel32::string::CompareStringW(
            locale,
            0,
            a.as_ptr(),
            a.len() as i32,
            b.as_ptr(),
            b.len() as i32,
        ) - 2;
    }
    without_slash(&a, ignore_slash).cmp(without_slash(&b, ignore_slash)) as i32
}

fn location<T: Copy + Into<u16>>(text: &[T]) -> Option<usize> {
    let (n, _) = parse_shell_scheme(text)?;
    // UrlGetLocation uses a case-sensitive, at-most-four-character prefix
    // comparison, unlike URLIS_FILEURL which compares the entire scheme.
    if text[..n]
        .iter()
        .zip(b"file")
        .all(|(&a, &b)| a.into() == b as u16)
    {
        return None;
    }
    text[n + 1..]
        .iter()
        .position(|&c| c.into() == b'#' as u16)
        .map(|p| p + n + 1)
}

pub unsafe extern "win64" fn UrlGetLocationA(url: LPCSTR) -> LPCSTR {
    location(cstr_slice(url)).map_or(null(), |n| url.add(n))
}

pub unsafe extern "win64" fn UrlGetLocationW(url: LPCWSTR) -> LPCWSTR {
    location(&wide_vec_unaligned(url)).map_or(null(), |n| url.add(n))
}

const URLIS_URL: u32 = 0;
const URLIS_OPAQUE: u32 = 1;
const URLIS_NOHISTORY: u32 = 2;
const URLIS_FILEURL: u32 = 3;
const URLIS_DIRECTORY: u32 = 5;
const URLIS_HASQUERY: u32 = 6;

fn url_is<T: Copy + Into<u16>>(text: &[T], selector: u32) -> BOOL {
    (match selector {
        URLIS_URL => parse_shell_scheme(text).is_some(),
        URLIS_OPAQUE => matches!(
            parse_shell_scheme(text),
            Some((
                _,
                URL_SCHEME_MAILTO
                    | URL_SCHEME_SHELL
                    | URL_SCHEME_JAVASCRIPT
                    | URL_SCHEME_VBSCRIPT
                    | URL_SCHEME_ABOUT
            ))
        ),
        // The SDK defines this in terms of navigation history. No browser
        // is involved here. Restrict it to built-in actions that execute in
        // the current document or pass control to an external application.
        URLIS_NOHISTORY => matches!(
            parse_shell_scheme(text),
            Some((
                _,
                URL_SCHEME_JAVASCRIPT | URL_SCHEME_VBSCRIPT | URL_SCHEME_MAILTO
            ))
        ),
        URLIS_FILEURL => matches!(parse_shell_scheme(text), Some((_, URL_SCHEME_FILE))),
        URLIS_DIRECTORY => text.last().is_some_and(|&c| matches!(c.into(), 47 | 92)),
        URLIS_HASQUERY => text
            .iter()
            .take_while(|&&c| c.into() != 35)
            .any(|&c| c.into() == 63),
        _ => {
            log::warn!("Unsupported UrlIs selector {selector}");
            false
        }
    }) as BOOL
}

pub unsafe extern "win64" fn UrlIsA(url: LPCSTR, selector: u32) -> BOOL {
    if url.is_null() {
        return FALSE;
    }
    url_is(cstr_slice(url), selector)
}

pub unsafe extern "win64" fn UrlIsW(url: LPCWSTR, selector: u32) -> BOOL {
    if url.is_null() {
        return FALSE;
    }
    url_is(&wide_vec_unaligned(url), selector)
}

pub unsafe extern "win64" fn UrlIsNoHistoryA(url: LPCSTR) -> BOOL {
    UrlIsA(url, URLIS_NOHISTORY)
}

pub unsafe extern "win64" fn UrlIsNoHistoryW(url: LPCWSTR) -> BOOL {
    UrlIsW(url, URLIS_NOHISTORY)
}

pub unsafe extern "win64" fn UrlIsOpaqueA(url: LPCSTR) -> BOOL {
    UrlIsA(url, URLIS_OPAQUE)
}

pub unsafe extern "win64" fn UrlIsOpaqueW(url: LPCWSTR) -> BOOL {
    UrlIsW(url, URLIS_OPAQUE)
}

pub unsafe extern "win64" fn PathIsURLA(url: LPCSTR) -> BOOL {
    UrlIsA(url, URLIS_URL)
}

pub unsafe extern "win64" fn PathIsURLW(url: LPCWSTR) -> BOOL {
    UrlIsW(url, URLIS_URL)
}

// Transforms stage their input so an in-place operation never aliases a Rust
// slice over the result buffer. Counts include NUL only for sizing failures.
pub(super) unsafe fn result_text<T: Copy + Default>(
    text: &[T],
    dst: *mut T,
    len: *mut u32,
    success: HRESULT,
) -> HRESULT {
    let Ok(n) = u32::try_from(text.len()) else {
        return E_OUTOFMEMORY;
    };
    if dst.is_null() || len.read_unaligned() <= n {
        let Some(required) = n.checked_add(1) else {
            return E_OUTOFMEMORY;
        };
        len.write_unaligned(required);
        return E_POINTER;
    }
    copy_nonoverlapping(
        text.as_ptr().cast::<u8>(),
        dst.cast(),
        std::mem::size_of_val(text),
    );
    dst.add(text.len()).write_unaligned(T::default());
    len.write_unaligned(n);
    success
}

pub(super) unsafe fn ansi_transform(
    dst: LPSTR,
    len: *mut u32,
    transform: impl Fn(LPWSTR, *mut u32) -> HRESULT,
) -> HRESULT {
    let mut buf = vec![0u16; 260];
    let mut n = buf.len() as u32;
    let mut hr = transform(buf.as_mut_ptr(), &mut n);
    if hr == E_POINTER && n as usize > buf.len() {
        if buf.try_reserve_exact(n as usize - buf.len()).is_err() {
            return E_OUTOFMEMORY;
        }
        buf.resize(n as usize, 0);
        hr = transform(buf.as_mut_ptr(), &mut n);
    }
    if hr < 0 {
        return hr;
    }
    let Ok((bytes, _)) = crate::kernel32::string::wide_to_mb(0, 0, &buf[..n as usize], None) else {
        return E_FAIL;
    };
    result_text(&bytes, dst, len, hr)
}

pub unsafe extern "win64" fn UrlCombineA(
    base: LPCSTR,
    relative: LPCSTR,
    dst: LPSTR,
    len: *mut u32,
    flags: u32,
) -> HRESULT {
    if base.is_null() || relative.is_null() || len.is_null() {
        return E_INVALIDARG;
    }
    let base = to_wide_z(&from_ansi(base));
    let relative = to_wide_z(&from_ansi(relative));
    ansi_transform(dst, len, |buf, n| {
        super::UrlCombineW(base.as_ptr(), relative.as_ptr(), buf, n, flags)
    })
}

pub unsafe extern "win64" fn PathCreateFromUrlAlloc(
    url: LPCWSTR,
    dst: *mut LPWSTR,
    reserved: u32,
) -> HRESULT {
    if dst.is_null() {
        return E_INVALIDARG;
    }
    let mut path = [0u16; 260];
    let mut n = path.len() as u32;
    let hr = PathCreateFromUrlW(url, path.as_mut_ptr(), &mut n, reserved);
    if hr >= 0 {
        let allocated = super::StrDupW(path.as_ptr());
        if allocated.is_null() {
            return E_OUTOFMEMORY;
        }
        dst.write_unaligned(allocated);
    }
    hr
}

pub unsafe extern "win64" fn UrlCreateFromPathW(
    path: LPCWSTR,
    dst: LPWSTR,
    len: *mut u32,
    reserved: u32,
) -> HRESULT {
    if path.is_null() || dst.is_null() || len.is_null() || reserved != 0 {
        return E_INVALIDARG;
    }
    let path = wide_vec_unaligned(path);
    if parse_shell_scheme(&path).is_some() {
        return result_text(&path, dst, len, S_FALSE);
    }
    let drive = path.len() >= 2
        && path[0] <= 0x7f
        && (path[0] as u8).is_ascii_alphabetic()
        && path[1] == b':' as u16;
    let mut url: Vec<u16> = if drive { "file:///" } else { "file:" }
        .encode_utf16()
        .collect();
    url.extend_from_slice(&path);
    url.push(0);
    const URL_ESCAPE_PERCENT: u32 = 0x1000;
    UrlEscapeW(url.as_ptr(), dst, len, URL_ESCAPE_PERCENT)
}

pub unsafe extern "win64" fn UrlCreateFromPathA(
    path: LPCSTR,
    dst: LPSTR,
    len: *mut u32,
    reserved: u32,
) -> HRESULT {
    if path.is_null() || dst.is_null() || len.is_null() || reserved != 0 {
        return E_INVALIDARG;
    }
    let path = to_wide_z(&from_ansi(path));
    ansi_transform(dst, len, |buf, n| {
        UrlCreateFromPathW(path.as_ptr(), buf, n, reserved)
    })
}

const PART_SCHEME: u32 = 1;
const PART_HOSTNAME: u32 = 2;
const PART_USERNAME: u32 = 3;
const PART_PASSWORD: u32 = 4;
const PART_PORT: u32 = 5;
const PART_QUERY: u32 = 6;
const KEEP_SCHEME: u32 = 1;

fn split_once(units: &[u16], separator: u8) -> (&[u16], Option<&[u16]>) {
    match units.iter().position(|&c| c == separator as u16) {
        Some(n) => (&units[..n], Some(&units[n + 1..])),
        None => (units, None),
    }
}

// UrlGetPart is intentionally more permissive than IUri. It recognizes both
// slash directions, treats port text literally, and preserves the query tail.
fn url_part(input: &[u16], part: u32, flags: u32) -> Result<Vec<u16>, HRESULT> {
    let (n, mut scheme) = parse_shell_scheme(input).unwrap_or((0, URL_SCHEME_UNKNOWN));
    let prefix = &input[..n];
    if part == PART_SCHEME {
        return Ok(prefix
            .iter()
            .map(|&c| (c as u8).to_ascii_lowercase() as u16)
            .collect());
    }
    let rest = input.get(n + 1..).unwrap_or_default();
    let has_authority = n != 0 && matches!(rest, [47 | 92, 47 | 92, ..]);
    let after_slashes = if has_authority {
        &rest[2..]
    } else {
        if scheme != URL_SCHEME_FILE {
            scheme = URL_SCHEME_UNKNOWN;
        }
        &[]
    };
    if part == PART_QUERY {
        return Ok(split_once(after_slashes, b'?')
            .1
            .unwrap_or_default()
            .to_vec());
    }
    let end = after_slashes
        .iter()
        .position(|&c| matches!(c, 47 | 92 | 63 | 35))
        .unwrap_or(after_slashes.len());
    let authority = &after_slashes[..end];
    if scheme == URL_SCHEME_FILE {
        if part != PART_HOSTNAME {
            return Err(E_FAIL);
        }
        return Ok(if authority.get(1) == Some(&(b':' as u16)) {
            Vec::new()
        } else {
            authority.to_vec()
        });
    }
    if !matches!(
        scheme,
        URL_SCHEME_FTP
            | URL_SCHEME_GOPHER
            | URL_SCHEME_HTTP
            | URL_SCHEME_HTTPS
            | URL_SCHEME_TELNET
            | URL_SCHEME_NEWS
            | URL_SCHEME_NNTP
            | URL_SCHEME_SNEWS
    ) {
        return Err(E_FAIL);
    }
    let (first, after_at) = split_once(authority, b'@');
    let (user, pass, host_port) = match after_at {
        Some(host_port) => {
            let (user, pass) = split_once(first, b':');
            (Some(user), pass, host_port)
        }
        None => (None, None, first),
    };
    let (host, port) = split_once(host_port, b':');
    let value = match part {
        PART_HOSTNAME => host,
        PART_USERNAME => user.ok_or(E_INVALIDARG)?,
        PART_PASSWORD => pass.ok_or(E_INVALIDARG)?,
        PART_PORT => port.ok_or(E_INVALIDARG)?,
        _ => return Err(E_INVALIDARG),
    };
    let mut result = Vec::new();
    if flags == KEEP_SCHEME {
        result.extend_from_slice(prefix);
        result.push(b':' as u16);
    }
    result.extend_from_slice(value);
    Ok(result)
}

pub unsafe extern "win64" fn UrlGetPartW(
    url: LPCWSTR,
    dst: LPWSTR,
    len: *mut u32,
    part: u32,
    flags: u32,
) -> HRESULT {
    if url.is_null() || dst.is_null() || len.is_null() || len.read_unaligned() == 0 {
        return E_INVALIDARG;
    }
    match url_part(&wide_vec_unaligned(url), part, flags) {
        Ok(text) => result_text(&text, dst, len, S_OK),
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn UrlGetPartA(
    url: LPCSTR,
    dst: LPSTR,
    len: *mut u32,
    part: u32,
    flags: u32,
) -> HRESULT {
    if url.is_null() || dst.is_null() || len.is_null() || len.read_unaligned() == 0 {
        return E_INVALIDARG;
    }
    let input = to_wide_z(&from_ansi(url));
    let hr = ansi_transform(dst, len, |buf, n| {
        UrlGetPartW(input.as_ptr(), buf, n, part, flags)
    });
    if hr == S_OK && len.read_unaligned() == 0 {
        S_FALSE
    } else {
        hr
    }
}

// Prefixes are guest registry values. When a prefix key has never been
// installed, use the defaults in Wine 12.0-rc2 dlls/ieframe/ieframe.rgs.
unsafe fn scheme_prefix(input: &[u16], guess: bool) -> Option<Vec<u16>> {
    use crate::advapi32::{RegCloseKey, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW};
    use crate::strings::wlower;
    use std::ptr::null_mut;
    const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
    let branch = if guess { "Prefixes" } else { "DefaultPrefix" };
    let subkey = to_wide_z(&format!(
        r"Software\Microsoft\Windows\CurrentVersion\URL\{branch}"
    ));
    let matches = |key: &[u16]| {
        input.len() >= key.len() && key.iter().zip(input).all(|(&a, &b)| wlower(a) == wlower(b))
    };
    let mut key = null_mut();
    if RegOpenKeyExW(HKLM, subkey.as_ptr(), 0, 1, &mut key) != 0 {
        if !guess {
            return Some("http://".encode_utf16().collect());
        }
        return [
            ("ftp", "ftp://"),
            ("gopher", "gopher://"),
            ("home", "http://"),
            ("mosaic", "http://"),
            ("www", "http://"),
        ]
        .into_iter()
        .find_map(|(name, prefix)| {
            matches(&name.encode_utf16().collect::<Vec<_>>())
                .then(|| prefix.encode_utf16().collect())
        });
    }
    let mut result = None;
    let mut index = 0;
    loop {
        let mut name = [0u16; 260];
        let mut data = [0u16; 260];
        let mut name_len = name.len() as u32;
        let mut byte_len = std::mem::size_of_val(&data) as u32;
        let mut ty = 0u32;
        let rc = if guess {
            RegEnumValueW(
                key,
                index,
                name.as_mut_ptr(),
                &mut name_len,
                null_mut(),
                &mut ty,
                data.as_mut_ptr().cast(),
                &mut byte_len,
            )
        } else {
            RegQueryValueExW(
                key,
                null(),
                null_mut(),
                &mut ty,
                data.as_mut_ptr().cast(),
                &mut byte_len,
            )
        };
        if rc != 0 {
            break;
        }
        if ty == 1
            && byte_len % 2 == 0
            && byte_len <= 520
            && (!guess || (name_len <= 260 && matches(&name[..name_len as usize])))
        {
            let len = data.iter().position(|&c| c == 0).unwrap_or(data.len());
            result = Some(data[..len].to_vec());
            break;
        }
        if !guess || index == u32::MAX {
            break;
        }
        index += 1;
    }
    RegCloseKey(key);
    result
}

unsafe fn applied_url(
    mut input: Vec<u16>,
    flags: u32,
    try_drive: bool,
) -> Result<Vec<u16>, HRESULT> {
    const DEFAULT: u32 = 1;
    const GUESS_SCHEME: u32 = 2;
    const GUESS_FILE: u32 = 4;
    const FORCE: u32 = 8;
    if flags & GUESS_FILE != 0
        && ((try_drive && input.get(1) == Some(&(b':' as u16))) || input.starts_with(&[92, 92]))
    {
        input.push(0);
        let mut out = vec![0u16; 260];
        let mut len = out.len() as u32;
        let mut hr = UrlCreateFromPathW(input.as_ptr(), out.as_mut_ptr(), &mut len, 0);
        if hr == E_POINTER && len as usize > out.len() {
            out.resize(len as usize, 0);
            hr = UrlCreateFromPathW(input.as_ptr(), out.as_mut_ptr(), &mut len, 0);
        }
        if hr != S_OK {
            return Err(hr);
        }
        out.truncate(len as usize);
        return Ok(out);
    }
    let has_scheme = parse_shell_scheme(&input).is_some();
    let mut prefix = if !has_scheme && flags & GUESS_SCHEME != 0 {
        scheme_prefix(&input, true)
    } else {
        None
    };
    if prefix.is_none() && flags & DEFAULT != 0 && (!has_scheme || flags & FORCE != 0) {
        prefix = scheme_prefix(&input, false);
    }
    let mut full = prefix.ok_or(S_FALSE)?;
    full.extend(input);
    Ok(full)
}

pub unsafe extern "win64" fn UrlApplySchemeW(
    url: LPCWSTR,
    dst: LPWSTR,
    len: *mut u32,
    flags: u32,
) -> HRESULT {
    if url.is_null() || dst.is_null() || len.is_null() {
        return E_INVALIDARG;
    }
    match applied_url(wide_vec_unaligned(url), flags, len.read_unaligned() > 1) {
        Ok(out) => result_text(&out, dst, len, S_OK),
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn UrlApplySchemeA(
    url: LPCSTR,
    dst: LPSTR,
    len: *mut u32,
    flags: u32,
) -> HRESULT {
    if url.is_null() || dst.is_null() || len.is_null() {
        return E_INVALIDARG;
    }
    let Ok(input) = crate::kernel32::string::mb_to_wide(0, 0, cstr_slice(url)) else {
        return E_FAIL;
    };
    match applied_url(input, flags, true) {
        Ok(out) => match crate::kernel32::string::wide_to_mb(0, 0, &out, None) {
            Ok((bytes, _)) => result_text(&bytes, dst, len, S_OK),
            Err(_) => E_FAIL,
        },
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_wide, to_wide};
    use std::ptr::null_mut;

    #[test]
    fn no_history_uses_the_urlis_selector_for_both_encodings() {
        unsafe {
            assert_eq!(UrlIsNoHistoryW(null()), FALSE);
            assert_eq!(UrlIsNoHistoryA(null()), FALSE);
            for (url, expected) in [
                ("javascript:void(0)", TRUE),
                ("VBscript:", TRUE),
                ("MailTo:test@example.invalid", TRUE),
                ("https://example.invalid/mailto:", FALSE),
                ("file:///example", FALSE),
                ("javascript", FALSE),
                ("", FALSE),
            ] {
                let mut a = url.as_bytes().to_vec();
                a.push(0);
                let mut w = vec![0x71u8];
                for unit in to_wide_z(url) {
                    w.extend_from_slice(&unit.to_le_bytes());
                }
                let wide = w.as_ptr().add(1).cast();
                assert_eq!(UrlIsNoHistoryA(a.as_ptr()), expected, "{url:?}");
                assert_eq!(UrlIsNoHistoryW(wide), expected, "{url:?}");
                assert_eq!(UrlIsA(a.as_ptr(), 2), expected);
                assert_eq!(UrlIsW(wide, 2), expected);
            }
        }
    }

    #[test]
    fn scheme_selection_respects_force_file_guess_and_no_change() {
        unsafe {
            for (input, flags, expected) in [
                ("www.example", 2, Some("http://www.example")),
                ("FTP.example", 3, Some("ftp://FTP.example")),
                ("ftp.example", 1, Some("http://ftp.example")),
                ("example.org", 2, None),
                ("file:///c:/windows", 4, None),
                ("http://example.org", 3, None),
                ("http://example.org", 11, Some("http://http://example.org")),
                ("", 1, Some("http://")),
                (r"u:\windows", 4, Some("file:///u:/windows")),
                (r"\\server\share", 4, Some("file://server/share")),
            ] {
                let mut out = [0x55u16; 80];
                let mut length = 80;
                let hr = UrlApplySchemeW(
                    to_wide_z(input).as_ptr(),
                    out.as_mut_ptr(),
                    &mut length,
                    flags,
                );
                let mut bytes = [0x55u8; 80];
                let mut size = 80;
                let src = std::ffi::CString::new(input).unwrap();
                assert_eq!(
                    UrlApplySchemeA(src.as_ptr().cast(), bytes.as_mut_ptr(), &mut size, flags),
                    hr
                );
                assert_eq!(length, size);
                if let Some(value) = expected {
                    assert_eq!(hr, S_OK, "{input:?}");
                    assert_eq!(length as usize, value.len());
                    assert_eq!(&out[..=length as usize], &to_wide_z(value));
                    assert_eq!(&bytes[..size as usize], value.as_bytes());
                    assert_eq!(bytes[size as usize], 0);
                } else {
                    assert_eq!(hr, S_FALSE, "{input:?}");
                    assert_eq!(length, 80);
                    assert_eq!(out, [0x55u16; 80]);
                    assert_eq!(bytes, [0x55u8; 80]);
                }
            }
            let mut bytes = [0x55u8; 3];
            let mut size = 3;
            assert_eq!(
                UrlApplySchemeA(b"www.example\0".as_ptr(), bytes.as_mut_ptr(), &mut size, 2),
                E_POINTER
            );
            assert_eq!(size, 19);
            assert_eq!(bytes, [0x55; 3]);
        }
    }

    #[test]
    fn shell_hash_uses_binary_lengths_and_ansi_url_bytes() {
        unsafe {
            let input = [
                0x51, 0x33, 0x4f, 0xa7, 0x45, 0x15, 0xf0, 0x52, 0x90, 0x2b, 0xe7, 0xf5, 0xfd, 0xe1,
                0xa6, 0xa7,
            ];
            let expected = [
                0x54, 0x9c, 0x92, 0x55, 0xcd, 0x82, 0xff, 0xa1, 0x8e, 0x0f, 0xcf, 0x93, 0x14, 0xaa,
                0xe3, 0x2d,
            ];
            let mut out = [0xcc; 17];
            assert_eq!(HashData(input.as_ptr(), 16, out.as_mut_ptr(), 16), S_OK);
            assert_eq!(out[..16], expected);
            assert_eq!(out[16], 0xcc);
            assert_eq!(HashData(input.as_ptr(), 0, out.as_mut_ptr(), 4), S_OK);
            assert_eq!(&out[..4], &[0, 1, 2, 3]);
            assert_eq!(HashData(null(), 0, out.as_mut_ptr(), 0), E_INVALIDARG);
            let mut other = [0; 16];
            assert_eq!(
                UrlHashW(
                    to_wide_z("https://example.test/café").as_ptr(),
                    other.as_mut_ptr(),
                    16
                ),
                S_OK
            );
            assert_eq!(
                UrlHashA("https://example.test/café\0".as_ptr(), out.as_mut_ptr(), 16),
                S_OK
            );
            assert_eq!(out[..16], other);
        }
    }

    #[test]
    fn url_selectors_and_fragment_pointers_preserve_guest_offsets() {
        unsafe {
            let a = b"custom://host/p?q#f\0".as_ptr();
            let w = to_wide_z("https://host/🚀#end");
            assert_eq!(PathIsURLA(a), TRUE);
            assert_eq!(PathIsURLW(to_wide_z(r"C:\folder").as_ptr()), FALSE);
            assert_eq!(UrlGetLocationA(a), a.add(17));
            assert_eq!(UrlGetLocationW(w.as_ptr()), w.as_ptr().add(15));
            assert!(UrlGetLocationA(b"file:///name#part\0".as_ptr()).is_null());
            assert_eq!(UrlIsOpaqueW(to_wide_z("about:blank").as_ptr()), TRUE);
            assert_eq!(UrlIsOpaqueA(a), FALSE);
            assert_eq!(UrlIsA(b"FiLe:/abc\0".as_ptr(), URLIS_FILEURL), TRUE);
            assert_eq!(UrlIsA(a, URLIS_HASQUERY), TRUE);
            assert_eq!(UrlIsW(null(), URLIS_DIRECTORY), FALSE);
            assert_eq!(UrlCompareA(b"abc/\0".as_ptr(), b"abc\0".as_ptr(), TRUE), 0);
            assert_ne!(
                UrlCompareW(to_wide_z("abc//").as_ptr(), to_wide_z("abc").as_ptr(), TRUE),
                0
            );
        }
    }

    #[test]
    fn parts_preserve_scheme_case_and_distinguish_an_absent_field() {
        unsafe {
            let url = to_wide_z("HTTP://me:pwd@EXAMPLE.test:80/a?q=2#f");
            for (part, flags, expected) in [
                (PART_SCHEME, KEEP_SCHEME, "http"),
                (PART_HOSTNAME, KEEP_SCHEME, "HTTP:EXAMPLE.test"),
                (PART_USERNAME, 0, "me"),
                (PART_PASSWORD, 0, "pwd"),
                (PART_PORT, 0, "80"),
                (PART_QUERY, KEEP_SCHEME, "q=2#f"),
            ] {
                let mut buffer = [0xccu8; 80];
                let dst = buffer.as_mut_ptr().add(1).cast::<u16>();
                let mut n = 1;
                assert_eq!(
                    UrlGetPartW(url.as_ptr(), dst, &mut n, part, flags),
                    E_POINTER
                );
                assert_eq!(n as usize, expected.len() + 1);
                assert_eq!(buffer[1], 0xcc);
                assert_eq!(UrlGetPartW(url.as_ptr(), dst, &mut n, part, flags), S_OK);
                assert_eq!(from_wide(dst), expected);
                assert_eq!(n as usize, expected.len());
                assert_eq!(buffer[1 + (expected.len() + 1) * 2], 0xcc);
            }
            let mut a = [0xcc; 40];
            let mut n = 40;
            let url = b"http://example.test\0".as_ptr();
            assert_eq!(
                UrlGetPartA(url, a.as_mut_ptr(), &mut n, PART_USERNAME, 0),
                E_INVALIDARG
            );
            assert_eq!((a[0], n), (0xcc, 40));
            assert_eq!(
                UrlGetPartA(url, a.as_mut_ptr(), &mut n, PART_QUERY, 0),
                S_FALSE
            );
            assert_eq!((a[0], n), (0, 0));
            assert_eq!(
                url_part(&to_wide("file://c:/x"), PART_HOSTNAME, 0),
                Ok(Vec::new())
            );
            assert_eq!(
                url_part(&to_wide("custom://h"), PART_HOSTNAME, 0),
                Err(E_FAIL)
            );
        }
    }

    #[test]
    fn file_urls_escape_relative_and_drive_paths_and_allocate_with_localalloc() {
        unsafe {
            for (input, expected, hr) in [
                (r"foo\bar", "file:foo/bar", S_OK),
                (r"\foo\bar", "file:///foo/bar", S_OK),
                (r"c:\foo/b a%r", "file:///c:/foo/b%20a%25r", S_OK),
                (r"xx:c:\foo\bar", r"xx:c:\foo\bar", S_FALSE),
            ] {
                let input = format!("{input}\0");
                let mut buf = [0xcc; 64];
                let mut n = 1;
                assert_eq!(
                    UrlCreateFromPathA(input.as_ptr(), buf.as_mut_ptr(), &mut n, 0),
                    E_POINTER
                );
                assert_eq!(buf[0], 0xcc);
                assert_eq!(n as usize, expected.len() + 1);
                assert_eq!(
                    UrlCreateFromPathA(input.as_ptr(), buf.as_mut_ptr(), &mut n, 0),
                    hr
                );
                assert_eq!(n as usize, expected.len());
                assert_eq!(from_ansi(buf.as_ptr()), expected);
            }
            let mut path = null_mut();
            let url = to_wide_z("file:///c:/foo/b%20a%25r");
            assert_eq!(PathCreateFromUrlAlloc(url.as_ptr(), &mut path, 0), S_OK);
            assert_eq!(from_wide(path), r"c:\foo\b a%r");
            crate::kernel32::memory::LocalFree(path.cast());
        }
    }

    #[test]
    fn ansi_combine_measures_bytes_and_terminator_separately() {
        unsafe {
            let base = b"https://example.test/a/b\0".as_ptr();
            let rel = b"../c\0".as_ptr();
            let mut n = 0;
            assert_eq!(UrlCombineA(base, rel, null_mut(), &mut n, 0), E_POINTER);
            let mut buf = vec![0xcc; n as usize + 1];
            assert_eq!(UrlCombineA(base, rel, buf.as_mut_ptr(), &mut n, 0), S_OK);
            assert_eq!(from_ansi(buf.as_ptr()), "https://example.test/c");
            assert_eq!((buf[n as usize], buf[n as usize + 1]), (0, 0xcc));
        }
    }
}
