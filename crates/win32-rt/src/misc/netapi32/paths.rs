//! LAN Manager path grammar from [MS-SRVS] 2.2.2.9, 3.1.1.9 and
//! 3.1.4.29-31. All operations are lexical, including UNC and device names.
//! No file, device, share or network connection is opened.

use super::{ERROR_INVALID_NAME, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED};
use crate::strings::{read_wide_units_z, wupper};
use crate::types::{DWORD, LPCWSTR};

pub(super) const UNC: DWORD = 4096;
const UNC_WITH_WILDCARD: DWORD = UNC | WILDCARD;
pub(super) const UNC_COMPUTER: DWORD = 4144;
const UNC_WILDCARD: DWORD = 4145;
const RELATIVE: DWORD = 8192;
const ROOTED: DWORD = 8194;
const ABSOLUTE: DWORD = 8198;
const DEVICE_DISK: DWORD = 16384;
const DEVICE_LPT: DWORD = 16400;
const DEVICE_COM: DWORD = 16416;
const WILDCARD: DWORD = 1;

const SLASH: u16 = b'\\' as u16;
const UNIX_SLASH: u16 = b'/' as u16;
const DOT: u16 = b'.' as u16;
const COLON: u16 = b':' as u16;
const STAR: u16 = b'*' as u16;
const QUESTION: u16 = b'?' as u16;
const MAX_PATH: usize = 260;

fn is_drive(path: &[u16]) -> bool {
    path.get(1) == Some(&COLON) && u8::try_from(path[0]).is_ok_and(|ch| ch.is_ascii_alphabetic())
}

fn prefix_is(path: &[u16], prefix: &[u8]) -> bool {
    path.len() >= prefix.len()
        && path
            .iter()
            .zip(prefix)
            .all(|(&u, &ch)| wupper(u) == u16::from(ch))
}

fn port_type(path: &[u16]) -> Option<DWORD> {
    let name = path.strip_suffix(&[COLON]).unwrap_or(path);
    if name.len() != 4 || !(u16::from(b'1')..=u16::from(b'9')).contains(&name[3]) {
        return None;
    }
    if prefix_is(name, b"COM") {
        Some(DEVICE_COM)
    } else if prefix_is(name, b"LPT") {
        Some(DEVICE_LPT)
    } else {
        None
    }
}

// [MS-CIFS] 2.2.1.1.1 limits individual long components to fewer than
// 255 characters. Separators and wildcard patterns are syntax here. A
// colon is valid only as part of a device name or drive specification.
fn valid_components(path: &[u16]) -> bool {
    if port_type(path).is_some() || (prefix_is(path, b"\\DEV\\") && port_type(&path[5..]).is_some())
    {
        return true;
    }
    let rest = path
        .strip_prefix(&[SLASH, SLASH, DOT, SLASH])
        .unwrap_or(path);
    let rest = if is_drive(rest) { &rest[2..] } else { rest };
    rest.split(|&u| matches!(u, SLASH | UNIX_SLASH))
        .all(|part| {
            part.len() < 255
                && !part
                    .iter()
                    .any(|&u| u < 32 || (u < 128 && b"\"[]:+|<>=;,".contains(&(u as u8))))
        })
}

// [MS-SRVS] 3.1.1.9 distinguishes a bare server from a full UNC path.
// The wildcard flag applies to the part after the computer name.
fn classify(path: &[u16]) -> Result<DWORD, DWORD> {
    if path.is_empty() || path.len() > MAX_PATH || !valid_components(path) {
        return Err(ERROR_INVALID_NAME);
    }
    let wildcard = |s: &[u16]| {
        if s.iter().any(|u| matches!(*u, STAR | QUESTION)) {
            WILDCARD
        } else {
            0
        }
    };
    if let Some(rest) = path.strip_prefix(&[SLASH, SLASH]) {
        if let Some(tail) = rest.strip_prefix(&[DOT, SLASH]) {
            return Ok(ABSOLUTE | wildcard(tail));
        }
        if rest == [STAR] {
            return Ok(UNC_WILDCARD);
        }
        let mut parts = rest.splitn(2, |&u| u == SLASH);
        let host = parts.next().unwrap_or_default();
        if host.is_empty() || host == [DOT] || wildcard(host) != 0 {
            return Err(ERROR_INVALID_NAME);
        }
        return match parts.next() {
            None => Ok(UNC_COMPUTER),
            Some(tail) if tail.is_empty() || tail.last() == Some(&SLASH) => Err(ERROR_INVALID_NAME),
            Some(tail) => Ok(UNC | wildcard(tail)),
        };
    }
    if path[0] == SLASH {
        if prefix_is(path, b"\\DEV\\") {
            return port_type(&path[5..]).ok_or(ERROR_INVALID_NAME);
        }
        if path.len() == 4 && prefix_is(path, b"\\DEV") {
            return Err(ERROR_INVALID_NAME);
        }
        return Ok(ROOTED | wildcard(path));
    }
    if is_drive(path) {
        return Ok(if path.len() == 2 {
            DEVICE_DISK
        } else {
            ABSOLUTE | wildcard(path)
        });
    }
    Ok(port_type(path).unwrap_or_else(|| RELATIVE | wildcard(path)))
}

// The old 128-byte mode requires DOS names. With no caller-specified OEM
// conversion table, restrict this mode to its unambiguous ASCII subset.
fn check_dos(path: &[u16], kind: DWORD) -> Result<(), DWORD> {
    if path.len() > 128 {
        return Err(ERROR_INVALID_NAME);
    }
    if path.iter().any(|&u| u > 127) {
        log::warn!("netapi32!NetpwPathType: non-ASCII legacy DOS input unsupported");
        return Err(ERROR_NOT_SUPPORTED);
    }
    if matches!(
        kind,
        DEVICE_DISK | DEVICE_COM | DEVICE_LPT | UNC_COMPUTER | UNC_WILDCARD
    ) {
        return Ok(());
    }
    let path = if is_drive(path) { &path[2..] } else { path };
    let skip = if matches!(kind, UNC | UNC_WITH_WILDCARD) {
        3
    } else {
        0
    };
    for part in path.split(|&u| matches!(u, SLASH | UNIX_SLASH)).skip(skip) {
        if part.is_empty() || part == [DOT] || part == [DOT, DOT] {
            continue;
        }
        let mut pieces = part.split(|&u| u == DOT);
        let stem = pieces.next().unwrap_or_default();
        let ext = pieces.next();
        if stem.is_empty()
            || stem.len() > 8
            || ext.is_some_and(|s| s.is_empty() || s.len() > 3)
            || pieces.next().is_some()
            || part.iter().any(|&u| b" +=,;[]:".contains(&(u as u8)))
        {
            return Err(ERROR_INVALID_NAME);
        }
    }
    Ok(())
}

unsafe fn read(path: LPCWSTR) -> Result<Vec<u16>, DWORD> {
    if path.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let units = read_wide_units_z(path, MAX_PATH + 1);
    if units.is_empty() || units.len() > MAX_PATH {
        return Err(ERROR_INVALID_NAME);
    }
    Ok(units)
}

pub(super) unsafe fn path_type(name: LPCWSTR, flags: DWORD) -> Result<DWORD, DWORD> {
    if flags > 1 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let units = read(name)?;
    let kind = classify(&units)?;
    if flags == 1 {
        check_dos(&units, kind)?;
    }
    Ok(kind)
}

// Keep the drive/UNC root separate so a parent component can never
// consume a drive, computer name or share name.
fn normalize(path: &[u16]) -> Vec<u16> {
    let (root_len, fixed_components) = if path.starts_with(&[SLASH, SLASH]) {
        (2, 2)
    } else if path[0] == SLASH {
        (1, 0)
    } else if is_drive(path) {
        (if path.get(2) == Some(&SLASH) { 3 } else { 2 }, 0)
    } else {
        (0, 0)
    };
    let root = &path[..root_len];
    let rooted = root.last() == Some(&SLASH);
    let mut parts: Vec<&[u16]> = Vec::new();
    for part in path[root_len..].split(|&unit| unit == SLASH) {
        if part.is_empty() {
            continue;
        }
        if parts.len() < fixed_components {
            parts.push(part);
        } else if part == [DOT] {
            continue;
        } else if part == [DOT, DOT] {
            if parts.len() > fixed_components && parts.last().is_some_and(|p| *p != [DOT, DOT]) {
                parts.pop();
            } else if !rooted {
                parts.push(part);
            }
        } else {
            parts.push(part);
        }
    }
    let mut out = root.to_vec();
    for (index, part) in parts.into_iter().enumerate() {
        if index != 0 {
            out.push(SLASH);
        }
        out.extend_from_slice(part);
    }
    if out.is_empty() {
        out.push(DOT);
    }
    out
}

pub(super) unsafe fn canonicalize(
    name: LPCWSTR,
    prefix: LPCWSTR,
    hint: DWORD,
) -> Result<(Vec<u16>, DWORD), DWORD> {
    let path = read(name)?;
    let kind = classify(&path)?;
    if hint != 0 && hint != kind {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut full = if prefix.is_null() {
        Vec::new()
    } else {
        read_wide_units_z(prefix, MAX_PATH + 1)
    };
    if !full.is_empty() {
        classify(&full)?;
        if !matches!(full.last(), Some(&SLASH | &UNIX_SLASH)) {
            full.push(SLASH);
        }
    }
    full.extend_from_slice(&path);
    for u in &mut full {
        if *u == UNIX_SLASH {
            *u = SLASH;
        }
    }
    let mut out = normalize(&full);
    let result_type = classify(&out)?;
    // Per [MS-SRVS] Appendix B <113>, preserve spelling and case of
    // ordinary paths. Only device names fold to uppercase.
    if matches!(result_type, DEVICE_DISK | DEVICE_LPT | DEVICE_COM) {
        for unit in &mut out {
            *unit = wupper(*unit);
        }
        if result_type != DEVICE_DISK && out.last() == Some(&COLON) {
            out.pop();
        }
    }
    Ok((out, result_type))
}

pub(super) unsafe fn compare(
    a: LPCWSTR,
    b: LPCWSTR,
    flags: DWORD,
) -> Result<std::cmp::Ordering, DWORD> {
    match flags {
        0 => {
            let (left, left_kind) = canonicalize(a, std::ptr::null(), 0)?;
            let (right, right_kind) = canonicalize(b, std::ptr::null(), 0)?;
            if left_kind != right_kind {
                return Ok(std::cmp::Ordering::Greater);
            }
            Ok(left.cmp(&right))
        }
        1 => Ok(read(a)?.cmp(&read(b)?)),
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}
