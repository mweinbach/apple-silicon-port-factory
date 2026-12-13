//! URL canonicalization and combination adapted from Wine 12.0-rc2
//! dlls/kernelbase/path.c. Copyright 2018 Nikolay Sivov and Zhiyi Zhang,
//! 2021-2023 Zebediah Figura. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Retain UTF-16 units until the final ANSI conversion. Relative references,
//! opaque schemes and file URLs have different slash and dot-segment rules.

use super::urls::{ansi_transform, result_text};
use crate::misc::shell32::{
    parse_shell_scheme, UrlEscapeW, UrlUnescapeW, URL_SCHEME_ABOUT, URL_SCHEME_FILE,
    URL_SCHEME_FTP, URL_SCHEME_HTTP, URL_SCHEME_HTTPS, URL_SCHEME_INVALID, URL_SCHEME_JAVASCRIPT,
    URL_SCHEME_LOCAL, URL_SCHEME_MAILTO, URL_SCHEME_MK, URL_SCHEME_RES, URL_SCHEME_SHELL,
    URL_SCHEME_UNKNOWN, URL_SCHEME_VBSCRIPT, URL_SCHEME_WAIS,
};
use crate::strings::{from_ansi, to_wide_z, wide_vec_unaligned, wlower};
use crate::types::*;
use std::ptr::null_mut;

const WININET: u32 = 0x8000_0000;
const PLUGGABLE: u32 = 0x4000_0000;
const ESCAPE_UNSAFE: u32 = 0x2000_0000;
const UNESCAPE: u32 = 0x1000_0000;
const DONT_SIMPLIFY: u32 = 0x0800_0000;
const SPACES_ONLY: u32 = 0x0400_0000;
const DONT_ESCAPE_EXTRA: u32 = 0x0200_0000;
const UNESCAPE_INPLACE: u32 = 0x0010_0000;
const FILE_USE_PATHURL: u32 = 0x0001_0000;
const ESCAPE_PERCENT: u32 = 0x0000_1000;

const SLASH: u16 = b'/' as u16;
const BACKSLASH: u16 = b'\\' as u16;
const DOT: u16 = b'.' as u16;
const HASH: u16 = b'#' as u16;
const QUERY: u16 = b'?' as u16;
const COLON: u16 = b':' as u16;

fn slash(c: u16) -> bool {
    matches!(c, SLASH | BACKSLASH)
}

fn drive(s: &[u16]) -> bool {
    s.len() >= 2 && s[0] < 128 && (s[0] as u8).is_ascii_alphabetic() && matches!(s[1], COLON | 124)
}

fn ascii_eq(s: &[u16], expected: &[u8]) -> bool {
    s.len() == expected.len()
        && s.iter()
            .zip(expected)
            .all(|(&c, &b)| c < 128 && (c as u8).eq_ignore_ascii_case(&b))
}

fn opaque(scheme: u32) -> bool {
    matches!(
        scheme,
        URL_SCHEME_ABOUT
            | URL_SCHEME_JAVASCRIPT
            | URL_SCHEME_MAILTO
            | URL_SCHEME_SHELL
            | URL_SCHEME_VBSCRIPT
    )
}

fn unknown(scheme: u32) -> bool {
    matches!(scheme, URL_SCHEME_INVALID | URL_SCHEME_UNKNOWN)
}

fn preserves_slashes(scheme: u32) -> bool {
    unknown(scheme)
        || matches!(
            scheme,
            URL_SCHEME_FTP | URL_SCHEME_LOCAL | URL_SCHEME_MK | URL_SCHEME_RES | URL_SCHEME_WAIS
        )
}

fn separator(scheme: u32, c: u16) -> bool {
    c == SLASH || (c == BACKSLASH && !unknown(scheme))
}

fn hostname_length(scheme: u32, path_mode: bool, text: &[u16]) -> usize {
    text.iter()
        .position(|&c| match c {
            SLASH => true,
            BACKSLASH => !preserves_slashes(scheme),
            QUERY => scheme != URL_SCHEME_FILE || path_mode,
            HASH => scheme != URL_SCHEME_FILE,
            _ => false,
        })
        .unwrap_or(text.len())
}

fn dots(scheme: u32, path_mode: bool, s: &[u16]) -> usize {
    if s.first() != Some(&DOT) {
        return 0;
    }
    let n = if s.get(1) == Some(&DOT) { 2 } else { 1 };
    match s.get(n).copied() {
        None | Some(SLASH | QUERY) => n,
        Some(HASH) if scheme != URL_SCHEME_FILE || !path_mode => n,
        Some(BACKSLASH) if !unknown(scheme) && scheme != URL_SCHEME_MK => n,
        _ => 0,
    }
}

fn append_slash(out: &mut Vec<u16>, scheme: u32, path_mode: bool, original: Option<u16>) {
    let c = if let Some(c) = original.filter(|_| preserves_slashes(scheme)) {
        c
    } else if path_mode && scheme == URL_SCHEME_FILE && !out.contains(&HASH) {
        BACKSLASH
    } else {
        SLASH
    };
    out.push(c);
}

// File paths may contain literal '#' and '?'. An HTML fragment is special,
// even when the name being canonicalized is a filesystem path.
fn extra_parts(s: &[u16], scheme: u32, path_mode: bool) -> (Option<usize>, Option<usize>) {
    let find = |ch| s.iter().position(|&c| c == ch);
    if scheme != URL_SCHEME_FILE {
        return (find(QUERY), find(HASH));
    }
    let start = usize::from(s.first().is_some_and(|&c| slash(c)));
    let leading = |ch| (s.get(start) == Some(&ch)).then_some(start);
    let query = if path_mode {
        find(QUERY)
    } else {
        leading(QUERY)
    };
    let mut hash = if path_mode { None } else { leading(HASH) };
    if hash.is_none() {
        hash = (0..s.len())
            .rev()
            .find(|&n| s[n] == HASH && html_suffix(&s[..n]));
    }
    (query, hash)
}

fn html_suffix(s: &[u16]) -> bool {
    (s.len() >= 4 && ascii_eq(&s[s.len() - 4..], b".htm"))
        || (s.len() >= 5 && ascii_eq(&s[s.len() - 5..], b".html"))
}

fn rewrite(url: &[u16], flags: &mut u32) -> Vec<u16> {
    let path_mode = *flags & (WININET | FILE_USE_PATHURL) != 0;
    let mut out = Vec::with_capacity(url.len() + 12);
    let mut text = url;
    let mut scheme = URL_SCHEME_INVALID;
    let mut host = None;
    let mut initial_slash = false;
    let mut relative = false;
    if let Some((n, code)) = parse_shell_scheme(url) {
        scheme = code;
        out.extend(url[..=n].iter().copied().map(wlower));
        text = &url[n + 1..];
    } else if drive(url) || url.starts_with(&[BACKSLASH, BACKSLASH]) {
        scheme = URL_SCHEME_FILE;
        out.extend("file:".encode_utf16());
        if !path_mode && *flags & UNESCAPE == 0 {
            *flags |= ESCAPE_UNSAFE | ESCAPE_PERCENT;
        }
    }

    let skip_slash = |s: &mut &[u16]| {
        if s.first().is_some_and(|&c| slash(c)) {
            *s = &s[1..];
            true
        } else {
            false
        }
    };
    if drive(url) {
        out.extend([SLASH, SLASH]);
        host = Some(&text[..0]);
    } else if scheme == URL_SCHEME_MK {
        if text.first() == Some(&(b'@' as u16)) {
            let end = text.iter().position(|&c| c == SLASH).unwrap_or(text.len());
            out.extend_from_slice(&text[..end]);
            out.push(SLASH);
            text = &text[(end + 1).min(text.len())..];
            relative = dots(scheme, path_mode, text) != 0;
        }
    } else if !opaque(scheme)
        && text.len() >= 2
        && separator(scheme, text[0])
        && separator(scheme, text[1])
    {
        if preserves_slashes(scheme) {
            out.extend_from_slice(&text[..2]);
        } else {
            out.extend([SLASH, SLASH]);
        }
        text = &text[2..];
        if scheme == URL_SCHEME_FILE && text.len() >= 2 && slash(text[0]) && slash(text[1]) {
            while skip_slash(&mut text) {}
        }
        let len = hostname_length(scheme, path_mode, text);
        host = Some(&text[..len]);
        text = &text[len..];
        initial_slash = true;
    } else if text.first().is_some_and(|&c| separator(scheme, c)) {
        initial_slash = true;
        if unknown(scheme) {
            out.push(text[0]);
            text = &text[1..];
            if text.first() == Some(&BACKSLASH) {
                text = &text[1..];
            }
        } else if scheme == URL_SCHEME_FILE {
            text = &text[1..];
            out.extend([SLASH, SLASH]);
            host = Some(&text[..0]);
        }
    } else if scheme == URL_SCHEME_FILE {
        if drive(text) || *flags & FILE_USE_PATHURL != 0 {
            out.extend([SLASH, SLASH]);
        }
        if drive(text) {
            host = Some(&text[..0]);
        }
    }

    if scheme == URL_SCHEME_FILE && *flags & FILE_USE_PATHURL != 0 {
        *flags |= UNESCAPE;
    }
    let always_relative = unknown(scheme) || (scheme == URL_SCHEME_FILE && path_mode);
    if let Some(mut hostname) = host {
        if scheme == URL_SCHEME_FILE {
            if drive(hostname) {
                // A drive immediately after file:// is the start of the path.
                text = &url[url.len() - text.len() - hostname.len()..];
                hostname = &[];
            } else {
                skip_slash(&mut text);
            }
            if path_mode && ascii_eq(hostname, b"localhost") {
                hostname = &[];
                skip_slash(&mut text);
            }
            let has_drive = drive(text);
            if !path_mode {
                out.extend_from_slice(hostname);
                out.push(SLASH);
            } else if !has_drive {
                if !hostname.is_empty() {
                    out.extend([BACKSLASH, BACKSLASH]);
                    out.extend_from_slice(hostname);
                }
                if (!text.is_empty() && text[0] != QUERY) || *flags & WININET != 0 {
                    append_slash(&mut out, scheme, path_mode, None);
                }
            }
            if has_drive {
                let len = if path_mode {
                    hostname_length(scheme, path_mode, text)
                } else {
                    2
                };
                out.extend_from_slice(&text[..len]);
                text = &text[len..];
                if skip_slash(&mut text) {
                    out.push(if path_mode { BACKSLASH } else { SLASH });
                }
            }
        } else {
            if unknown(scheme) {
                out.extend_from_slice(hostname);
            } else {
                out.extend(hostname.iter().copied().map(wlower));
            }
            let slash = text.first().copied().filter(|&c| slash(c));
            append_slash(&mut out, scheme, path_mode, slash);
            if slash.is_some() {
                text = &text[1..];
            }
        }
        relative = !always_relative && dots(scheme, path_mode, text) != 0;
    }
    if opaque(scheme) {
        out.extend_from_slice(text);
        return out;
    }

    let mut root = out.len();
    let (query, hash) = extra_parts(text, scheme, path_mode);
    let end = query.unwrap_or(text.len()).min(hash.unwrap_or(text.len()));
    let unknown_relative = scheme == URL_SCHEME_UNKNOWN && !initial_slash;
    let keep_dots = *flags & DONT_SIMPLIFY != 0 || unknown_relative;
    let mut pos = if unknown_relative && *flags & DONT_SIMPLIFY == 0 && text[..end] == [DOT] {
        1
    } else {
        0
    };
    while pos < end {
        let rest = &text[pos..];
        let dot_count = if relative {
            0
        } else {
            dots(scheme, path_mode, rest)
        };
        if dot_count != 0 && !keep_dots {
            pos += dot_count;
            let original = text.get(pos).copied().filter(|&c| slash(c));
            pos += usize::from(original.is_some());
            if dot_count == 2 {
                if out.len() == root && always_relative {
                    out.extend([DOT, DOT]);
                    append_slash(&mut out, scheme, path_mode, original);
                    root = out.len();
                } else if out.len() > root {
                    out.pop();
                    while out.len() > root && !separator(scheme, out[out.len() - 1]) {
                        out.pop();
                    }
                }
            }
            continue;
        }
        let stop = (pos..end)
            .find(|&i| separator(scheme, text[i]))
            .unwrap_or(end);
        out.extend_from_slice(&text[pos..stop]);
        pos = stop;
        if pos < end {
            append_slash(&mut out, scheme, path_mode, Some(text[pos]));
            pos += 1;
        } else if dot_count != 0 && always_relative && !unknown_relative {
            append_slash(&mut out, scheme, path_mode, None);
        }
    }
    if out.is_empty() && end != 0 {
        out.push(SLASH);
    }
    if unknown(scheme) || (scheme == URL_SCHEME_FILE && *flags & FILE_USE_PATHURL == 0) {
        for (at, other) in [(query, hash), (hash, query)] {
            if let Some(at) = at {
                let stop = other.filter(|&n| n > at).unwrap_or(text.len());
                out.extend_from_slice(&text[at..stop]);
            }
        }
    } else if scheme != URL_SCHEME_FILE {
        out.extend_from_slice(&text[end..]);
    }
    out
}

unsafe fn canonical(input: &[u16], mut flags: u32) -> Result<Vec<u16>, HRESULT> {
    if flags & FILE_USE_PATHURL != 0 {
        flags &= !WININET;
    }
    let start = input.iter().position(|&c| c > 32).unwrap_or(input.len());
    let end = input.iter().rposition(|&c| c > 32).map_or(start, |n| n + 1);
    let text: Vec<u16> = input[start..end]
        .iter()
        .copied()
        .filter(|c| !matches!(c, 9 | 10 | 13))
        .collect();
    let mut result = rewrite(&text, &mut flags);
    if flags & UNESCAPE != 0 {
        result.push(0);
        let hr = UrlUnescapeW(
            result.as_mut_ptr(),
            null_mut(),
            null_mut(),
            UNESCAPE_INPLACE,
        );
        if hr < 0 {
            return Err(hr);
        }
        result.truncate(result.iter().position(|&c| c == 0).unwrap_or(result.len()));
    }
    let escape_flags = flags & (ESCAPE_UNSAFE | SPACES_ONLY | ESCAPE_PERCENT | DONT_ESCAPE_EXTRA);
    if escape_flags != 0 {
        result.push(0);
        let mut n = u32::try_from(result.len()).map_err(|_| E_OUTOFMEMORY)?;
        let mut escaped = vec![0u16; n as usize];
        let mut hr = UrlEscapeW(
            result.as_ptr(),
            escaped.as_mut_ptr(),
            &mut n,
            escape_flags & !ESCAPE_UNSAFE,
        );
        if hr == E_POINTER {
            escaped.resize(n as usize, 0);
            hr = UrlEscapeW(
                result.as_ptr(),
                escaped.as_mut_ptr(),
                &mut n,
                escape_flags & !ESCAPE_UNSAFE,
            );
        }
        if hr < 0 {
            return Err(hr);
        }
        escaped.truncate(n as usize);
        result = escaped;
    }
    Ok(result)
}

pub unsafe extern "win64" fn UrlCanonicalizeW(
    src: LPCWSTR,
    dst: LPWSTR,
    len: *mut u32,
    flags: u32,
) -> HRESULT {
    if src.is_null() || dst.is_null() || len.is_null() || len.read_unaligned() == 0 {
        return E_INVALIDARG;
    }
    if src.read_unaligned() == 0 {
        dst.write_unaligned(0);
        return S_OK;
    }
    match canonical(&wide_vec_unaligned(src), flags) {
        Ok(text) => result_text(&text, dst, len, S_OK),
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn UrlCanonicalizeA(
    src: LPCSTR,
    dst: LPSTR,
    len: *mut u32,
    flags: u32,
) -> HRESULT {
    if src.is_null() || dst.is_null() || len.is_null() || len.read_unaligned() == 0 {
        return E_INVALIDARG;
    }
    if src.read() == 0 {
        dst.write(0);
        return S_OK;
    }
    let text = to_wide_z(&from_ansi(src));
    ansi_transform(dst, len, |out, n| {
        UrlCanonicalizeW(text.as_ptr(), out, n, flags)
    })
}

fn join(base: &[u16], relative: &[u16], flags: u32) -> Vec<u16> {
    let Some((n, scheme)) = parse_shell_scheme(base) else {
        return relative.to_vec();
    };
    let mut start = n + 1;
    if scheme == URL_SCHEME_MK {
        if let Some(pos) = base[start..].windows(2).position(|s| s == [COLON, COLON]) {
            start += pos + 2;
        }
    }
    let location = if base[start..].starts_with(&[SLASH, SLASH]) && scheme != URL_SCHEME_MK {
        base[start + 2..]
            .iter()
            .position(|&c| c == SLASH)
            .map_or(base.len(), |n| n + start + 2)
    } else {
        start
    };
    let mut end = base.len();
    if let Some(pos) = base[location..]
        .iter()
        .position(|&c| matches!(c, HASH | QUERY))
    {
        let i = location + pos;
        if base[i] == QUERY
            || matches!(scheme, URL_SCHEME_HTTP | URL_SCHEME_HTTPS)
            || html_suffix(&base[..i])
        {
            end = i;
        }
    }
    let directory = base[location..end]
        .iter()
        .rposition(|&c| c == SLASH)
        .map_or(location, |i| location + i + 1);
    let mut rest = relative;
    let mut use_base_dir = base.get(start) == Some(&SLASH) || scheme == URL_SCHEME_MK;
    if let Some((other, _)) = parse_shell_scheme(relative) {
        if other + 1 != start
            || !base[..other]
                .iter()
                .zip(relative)
                .all(|(&a, &b)| wlower(a) == wlower(b))
        {
            return relative.to_vec();
        }
        rest = &relative[other + 1..];
        if !use_base_dir && rest.first() != Some(&SLASH) {
            return relative.to_vec();
        }
    } else if relative.first() == Some(&COLON) {
        if flags & PLUGGABLE == 0 {
            return relative.to_vec();
        }
        use_base_dir = true;
    } else if drive(relative) && relative[1] == COLON {
        return "file:///"
            .encode_utf16()
            .chain(relative.iter().copied())
            .collect();
    } else if relative.first() == Some(&HASH) {
        let cut = base[directory..]
            .iter()
            .position(|&c| c == HASH)
            .map_or(base.len(), |i| directory + i);
        return [&base[..cut], relative].concat();
    }
    let mut out = if rest.len() >= 2 && slash(rest[0]) && slash(rest[1]) {
        base[..start].to_vec()
    } else if rest.first().is_some_and(|&c| slash(c)) {
        let mut v = base[..location].to_vec();
        if flags & PLUGGABLE != 0 {
            v.push(SLASH);
        }
        v
    } else if use_base_dir {
        let mut v = base[..directory].to_vec();
        if v.last() != Some(&SLASH) {
            v.push(SLASH);
        }
        v
    } else {
        base[..start].to_vec()
    };
    out.extend_from_slice(rest);
    out
}

pub(super) unsafe fn combine(
    base: LPCWSTR,
    relative: LPCWSTR,
    dst: LPWSTR,
    len: *mut u32,
    flags: u32,
) -> HRESULT {
    if base.is_null() || relative.is_null() || len.is_null() {
        return E_INVALIDARG;
    }
    let base = match canonical(
        &wide_vec_unaligned(base),
        flags & (DONT_SIMPLIFY | UNESCAPE),
    ) {
        Ok(text) => text,
        Err(hr) => return hr,
    };
    let preliminary = join(&base, &wide_vec_unaligned(relative), flags);
    match canonical(&preliminary, flags & !FILE_USE_PATHURL) {
        Ok(text) => result_text(&text, dst, len, S_OK),
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_wide, to_wide};

    #[test]
    fn canonicalization_handles_native_wininet_flag_combinations() {
        unsafe {
            let input = b"http://www.example.test/%27/ /./>/#>  \0";
            for (extra, expected) in [
                (0, "http://www.example.test/%27/%20/%3E/#>"),
                (DONT_ESCAPE_EXTRA, "http://www.example.test/%27/%20/%3E/#>"),
                (UNESCAPE, "http://www.example.test/'/%20/%3E/#>"),
                (ESCAPE_PERCENT, "http://www.example.test/%2527/%20/%3E/#>"),
                (SPACES_ONLY, "http://www.example.test/%27/%20/>/#>"),
                (DONT_SIMPLIFY, "http://www.example.test/%27/%20/./%3E/#>"),
            ] {
                let mut output = [0xccu8; 64];
                let mut n = output.len() as u32;
                let flags = WININET | ESCAPE_UNSAFE | extra;
                assert_eq!(
                    UrlCanonicalizeA(input.as_ptr(), output.as_mut_ptr(), &mut n, flags),
                    S_OK
                );
                assert_eq!(from_ansi(output.as_ptr()), expected);
                assert_eq!(n as usize, expected.len());
                assert_eq!(output[n as usize + 1], 0xcc);
            }
        }
    }

    #[test]
    fn opaque_and_hierarchical_schemes_preserve_different_parts() {
        unsafe {
            for (input, flags, expected) in [
                ("  HT\tTP://SITE/dir/../a#b?c  ", 0, "http://site/a#b?c"),
                (
                    "custom://SITE/dir/../a#b?c",
                    FILE_USE_PATHURL,
                    "custom://SITE/a?c#b",
                ),
                ("ABOUT:A/../B?X", 0, "about:A/../B?X"),
                ("file://C:/a%20b/c", FILE_USE_PATHURL, r"file://C:\a b\c"),
                (r"C:\a b\..\c%2F", 0, "file:///C:/c%252F"),
                ("http://host/../a/../b", 0, "http://host/../a/../b"),
                ("https://HOST", 0, "https://host/"),
            ] {
                let units = canonical(&to_wide(input), flags).unwrap();
                assert_eq!(String::from_utf16_lossy(&units), expected, "{input:?}");
            }
        }
    }

    #[test]
    fn canonicalize_and_combine_size_failures_do_not_touch_the_output() {
        unsafe {
            let src = to_wide_z("https://HOST/path/item");
            let rel = to_wide_z("../name");
            let mut packed = [0xccu8; 64];
            let out = packed.as_mut_ptr().add(1).cast::<u16>();
            let n = packed.as_mut_ptr().add(57).cast::<u32>();
            n.write_unaligned(0);
            assert_eq!(UrlCanonicalizeW(src.as_ptr(), out, n, 0), E_INVALIDARG);
            n.write_unaligned(1);
            assert_eq!(UrlCanonicalizeW(src.as_ptr(), out, n, 0), E_POINTER);
            assert_eq!(n.read_unaligned() as usize, src.len());
            assert_eq!(out.read_unaligned(), 0xcccc);
            assert_eq!(
                combine(src.as_ptr(), rel.as_ptr(), null_mut(), n, 0),
                E_POINTER
            );
            let cap = n.read_unaligned();
            assert_eq!(combine(src.as_ptr(), rel.as_ptr(), out, n, 0), S_OK);
            assert_eq!(from_wide(out), "https://host/name");
            assert_eq!(n.read_unaligned() + 1, cap);
            assert_eq!(
                (packed[0], packed[1 + cap as usize * 2], packed[61]),
                (0xcc, 0xcc, 0xcc)
            );
        }
    }
}
