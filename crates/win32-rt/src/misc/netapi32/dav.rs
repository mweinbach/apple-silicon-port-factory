// Adapted from Wine 12.0-rc2 dlls/netapi32/{netapi32.c,tests/access.c},
// Copyright 2001 Mike McCormack, 2002 Andriy Palamarchuk, 2003 Juan Lang,
// 2005-2006 Paul Vriens, 2006 Robert Reif, 2013 Hans Leidekker for CodeWeavers,
// 2020 Dmitry Timoshkov and the Wine project authors.
// LGPL-2.1-or-later.
//! Parse WebDAV path syntax locally. Preserve UTF-16 code units and include
//! the terminating NUL in both successful and insufficient-buffer lengths.

use super::{
    DEFAULT_MAX_STR_LEN, ERROR_BAD_NETPATH, ERROR_BAD_NET_NAME, ERROR_INSUFFICIENT_BUFFER,
    ERROR_INVALID_PARAMETER, ERROR_SUCCESS,
};
use crate::strings::read_wide_units_z;
use crate::types::{DWORD, LPCWSTR, LPWSTR};

const SLASH: u16 = b'/' as u16;
const BACKSLASH: u16 = b'\\' as u16;
const COLON: u16 = b':' as u16;
const AT: u16 = b'@' as u16;
const DOT: u16 = b'.' as u16;

fn ascii_eq(s: &[u16], literal: &[u8]) -> bool {
    s.len() == literal.len()
        && s.iter()
            .zip(literal)
            .all(|(&u, &b)| u8::try_from(u).is_ok_and(|ch| ch.eq_ignore_ascii_case(&b)))
}

fn port_number(s: &[u16]) -> Option<u16> {
    let number = s.iter().try_fold(0u16, |n, &u| {
        let digit = u.checked_sub(u16::from(b'0')).filter(|d| *d <= 9)?;
        n.checked_mul(10)?.checked_add(digit)
    })?;
    (number > 0).then_some(number)
}

fn default_port(secure: bool) -> u16 {
    if secure {
        443
    } else {
        80
    }
}

pub(super) fn http(unc: &[u16]) -> Result<Vec<u16>, DWORD> {
    let rest = unc
        .strip_prefix(&[BACKSLASH, BACKSLASH])
        .or_else(|| unc.strip_prefix(&[SLASH, SLASH]))
        .ok_or(ERROR_BAD_NET_NAME)?;
    let separator = |u: u16| matches!(u, SLASH | BACKSLASH);
    if rest.contains(&COLON) || rest.windows(2).any(|w| separator(w[0]) && separator(w[1])) {
        return Err(ERROR_BAD_NET_NAME);
    }
    let mut parts = rest.splitn(2, |&u| separator(u));
    let mut host = parts.next().unwrap_or_default().split(|&u| u == AT);
    let server = host.next().unwrap_or_default();
    if server.is_empty() || server == [DOT] {
        return Err(ERROR_BAD_NET_NAME);
    }
    // The SSL tag must precede the optional port. A second SSL tag,
    // another port, or an empty tag makes the path invalid.
    let first = host.next();
    let secure = first.is_some_and(|s| ascii_eq(s, b"SSL"));
    let port = if secure { host.next() } else { first };
    if host.next().is_some() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let scheme = if secure { "https://" } else { "http://" };
    let mut out: Vec<_> = scheme.encode_utf16().collect();
    out.extend_from_slice(server);
    if let Some(raw) = port {
        let port = port_number(raw).ok_or(ERROR_INVALID_PARAMETER)?;
        if port != default_port(secure) {
            out.push(COLON);
            out.extend(port.to_string().encode_utf16());
        }
    }
    let mut tail = parts.next().unwrap_or_default();
    if tail.last().is_some_and(|&u| separator(u)) {
        tail = &tail[..tail.len() - 1];
    }
    if !tail.is_empty() {
        out.push(SLASH);
        out.extend(tail.iter().map(|&u| if u == BACKSLASH { SLASH } else { u }));
    }
    Ok(out)
}

pub(super) fn unc(url: &[u16]) -> Result<Vec<u16>, DWORD> {
    let mut split = url.splitn(2, |&u| u == COLON);
    let scheme = split.next().unwrap_or_default();
    let secure = ascii_eq(scheme, b"https");
    if !secure && !ascii_eq(scheme, b"http") {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let rest = split
        .next()
        .ok_or(ERROR_INVALID_PARAMETER)?
        .strip_prefix(&[SLASH, SLASH])
        .ok_or(ERROR_BAD_NET_NAME)?;
    let mut parts = rest.splitn(2, |&u| u == SLASH);
    let mut host = parts.next().unwrap_or_default().splitn(2, |&u| u == COLON);
    let server = host.next().unwrap_or_default();
    if server.is_empty() {
        return Err(ERROR_BAD_NETPATH);
    }
    let mut out = vec![BACKSLASH, BACKSLASH];
    out.extend_from_slice(server);
    if secure {
        out.extend("@SSL".encode_utf16());
    }
    if let Some(raw) = host.next() {
        let port = port_number(raw).ok_or(ERROR_BAD_NETPATH)?;
        if port != default_port(secure) {
            out.push(AT);
            out.extend(port.to_string().encode_utf16());
        }
    }
    out.extend("\\DavWWWRoot".encode_utf16());
    let mut tail = parts.next().unwrap_or_default();
    while let Some(shorter) = tail.strip_suffix(&[SLASH]) {
        tail = shorter;
    }
    if tail.first() == Some(&SLASH) || tail.windows(2).any(|w| w == [SLASH, SLASH]) {
        return Err(ERROR_BAD_NET_NAME);
    }
    if !tail.is_empty() {
        out.push(BACKSLASH);
        out.extend(tail.iter().map(|&u| if u == SLASH { BACKSLASH } else { u }));
    }
    Ok(out)
}

pub(super) unsafe fn convert(
    path: LPCWSTR,
    buf: LPWSTR,
    size: *mut DWORD,
    parse: fn(&[u16]) -> Result<Vec<u16>, DWORD>,
) -> DWORD {
    if path.is_null() || size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let units = read_wide_units_z(path, DEFAULT_MAX_STR_LEN);
    if units.len() == DEFAULT_MAX_STR_LEN {
        return ERROR_BAD_NET_NAME;
    }
    let out = match parse(&units) {
        Ok(out) => out,
        Err(status) => return status,
    };
    let Ok(required) = DWORD::try_from(out.len() + 1) else {
        return ERROR_BAD_NET_NAME;
    };
    let capacity = size.read_unaligned();
    size.write_unaligned(required);
    if buf.is_null() || required > capacity {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    for (i, unit) in out.into_iter().chain([0]).enumerate() {
        buf.add(i).write_unaligned(unit);
    }
    ERROR_SUCCESS
}
