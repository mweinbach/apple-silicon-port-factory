//! DOS path parsing, byte-counted path operations and short-name checks.
//! Adapted from Wine 12.0-rc2 dlls/ntdll/path.c and dlls/ntdll/tests/path.c.
//! Copyright 2002-2004 Alexandre Julliard, 2003 Eric Pouech.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Path normalization stays in UTF-16 until a VFS operation is requested.
//! NT paths must not interpolate %variables% or reinterpret a UNC share as
//! a directory on the current drive. No host Unix namespace is exposed.

use super::{
    RtlUpcaseUnicodeStringToCountedOemString, ANSI_STRING, STATUS_ACCESS_DENIED,
    STATUS_INVALID_PARAMETER, STATUS_NOT_A_DIRECTORY, STATUS_OBJECT_NAME_INVALID,
    STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_PATH_NOT_FOUND, STATUS_SUCCESS, UNICODE_STRING,
};
use crate::kernel32::file;
use crate::strings::{read_wide_slice, to_wide, wide_vec_unaligned};
use crate::types::{err, LPCWSTR, LPWSTR, NTSTATUS};
use crate::{path, teb};
use std::ptr::null_mut;

const UNC: u32 = 1;
const DRIVE: u32 = 2;
const DRIVE_RELATIVE: u32 = 3;
const ROOTED: u32 = 4;
const RELATIVE: u32 = 5;
const DEVICE: u32 = 6;
const ROOT_DEVICE: u32 = 7;
const SEP: u16 = b'\\' as u16;
const DOT: u16 = b'.' as u16;
const SPACE: u16 = b' ' as u16;
const COLON: u16 = b':' as u16;

fn separator(c: u16) -> bool {
    c == SEP || c == b'/' as u16
}

fn kind(name: &[u16]) -> u32 {
    let at = |i| name.get(i).copied().unwrap_or(0);
    if separator(at(0)) {
        if !separator(at(1)) {
            ROOTED
        } else if at(2) != DOT && at(2) != b'?' as u16 {
            UNC
        } else if separator(at(3)) {
            DEVICE
        } else if at(3) != 0 {
            UNC
        } else {
            ROOT_DEVICE
        }
    } else if at(1) != COLON {
        RELATIVE
    } else if separator(at(2)) {
        DRIVE
    } else {
        DRIVE_RELATIVE
    }
}

pub unsafe extern "win64" fn RtlDetermineDosPathNameType_U(name: LPCWSTR) -> u32 {
    if name.is_null() {
        return 0;
    }
    let mut head = [0u16; 4];
    for (i, u) in head.iter_mut().enumerate() {
        *u = name.add(i).read_unaligned();
        if *u == 0 {
            break;
        }
    }
    kind(&head)
}

fn equal_ascii(name: &[u16], ascii: &[u8]) -> bool {
    name.len() == ascii.len()
        && name
            .iter()
            .zip(ascii)
            .all(|(&a, b)| a <= 127 && (a as u8).eq_ignore_ascii_case(b))
}

// Offsets are UTF-16 units internally and byte offsets in the exported value.
fn device(name: &[u16]) -> Option<std::ops::Range<usize>> {
    let skip = match kind(name) {
        UNC => return None,
        DEVICE => return equal_ascii(name, br"\\.\CON").then_some(4..7),
        DRIVE | DRIVE_RELATIVE => 2,
        _ => 0,
    };
    let begin = name
        .iter()
        .rposition(|&u| separator(u))
        .map_or(skip, |i| i + 1);
    let mut end = name[begin..]
        .iter()
        .position(|&u| u == DOT || u == COLON)
        .map_or(name.len(), |i| begin + i);
    while end > begin && name[end - 1] == SPACE {
        end -= 1;
    }
    let base = &name[begin..end];
    let valid = match base.len() {
        3 => [b"AUX", b"CON", b"NUL", b"PRN"]
            .iter()
            .any(|s| equal_ascii(base, *s)),
        4 => {
            (b'1' as u16..=b'9' as u16).contains(&base[3])
                && (equal_ascii(&base[..3], b"COM") || equal_ascii(&base[..3], b"LPT"))
        }
        6 => equal_ascii(base, b"CONIN$"),
        7 => equal_ascii(base, b"CONOUT$"),
        _ => false,
    };
    valid.then_some(begin..end)
}

pub unsafe extern "win64" fn RtlIsDosDeviceName_U(name: LPCWSTR) -> u32 {
    device(&wide_vec_unaligned(name))
        .map_or(0, |r| ((r.start as u32 * 2) << 16) | (r.len() * 2) as u32)
}

fn unc_root(name: &[u16]) -> usize {
    let mut i = 2;
    for _ in 0..2 {
        while i < name.len() && !separator(name[i]) {
            i += 1;
        }
        while i < name.len() && separator(name[i]) {
            i += 1;
        }
    }
    i
}

// Collapse path components without ever popping a drive root, UNC server
// and share, or the local-device prefix. Preserve a trailing directory slash.
fn collapse(mut path: Vec<u16>, root: usize) -> Vec<u16> {
    for u in &mut path {
        if separator(*u) {
            *u = SEP;
        }
    }
    let mut out = path[..root].to_vec();
    let mut components = Vec::new();
    let mut parts = path[root..].split(|&u| u == SEP).peekable();
    while let Some(mut part) = parts.next() {
        let last = parts.peek().is_none();
        if part.is_empty() || part == [DOT] {
            if last && part.is_empty() && path.last() == Some(&SEP) && out.last() != Some(&SEP) {
                out.push(SEP);
            }
            continue;
        }
        if part == [DOT, DOT] {
            if let Some(before) = components.pop() {
                out.truncate(before);
            }
            continue;
        }
        components.push(out.len());
        if out.last() != Some(&SEP) {
            out.push(SEP);
        }
        if last {
            while matches!(part.last(), Some(&DOT | &SPACE)) {
                part = &part[..part.len() - 1];
            }
        } else if part.last() == Some(&DOT) {
            part = &part[..part.len() - 1];
        }
        out.extend_from_slice(part);
    }
    out
}

fn full_path(name: &[u16]) -> Option<(Vec<u16>, bool)> {
    if name.iter().all(|&u| u == SPACE) {
        return None;
    }
    if let Some(range) = device(name) {
        let mut result = to_wide(r"\\.\");
        result.extend_from_slice(&name[range]);
        return Some((result, true));
    }
    let ty = kind(name);
    let (mut result, root, skip) = match ty {
        UNC => (Vec::new(), unc_root(name), 0),
        DEVICE => (Vec::new(), 4, 0),
        ROOT_DEVICE => (to_wide(r"\\.\"), 4, 3),
        DRIVE => (Vec::new(), 3, 0),
        _ => {
            let mut cwd = to_wide(&path::cwd());
            if ty == DRIVE_RELATIVE
                && !cwd.get(..2).is_some_and(|prefix| {
                    prefix[1] == COLON
                        && super::upcase_unit(prefix[0]) == super::upcase_unit(name[0])
                })
            {
                let key = format!("={}", String::from_utf16_lossy(&name[..2]));
                cwd = crate::process::get_env(&key)
                    .map(|p| to_wide(&p))
                    .filter(|p| {
                        kind(p) == DRIVE && super::upcase_unit(p[0]) == super::upcase_unit(name[0])
                    })
                    .unwrap_or_else(|| vec![name[0], COLON, SEP]);
            }
            if cwd.last() != Some(&SEP) {
                cwd.push(SEP);
            }
            let root = if kind(&cwd) == UNC {
                unc_root(&cwd)
            } else {
                3.min(cwd.len())
            };
            if ty == ROOTED {
                cwd.truncate(root);
            }
            (cwd, root, if ty == DRIVE_RELATIVE { 2 } else { 0 })
        }
    };
    result.extend_from_slice(&name[skip..]);
    Some((collapse(result, root), false))
}

fn file_offset(path: &[u16]) -> Option<usize> {
    path.iter()
        .rposition(|&u| u == SEP)
        .filter(|&i| i >= 2 && i + 1 < path.len())
        .map(|i| i + 1)
}

unsafe fn copy_path(path: &[u16], bytes: u32, buffer: LPWSTR) -> u32 {
    let Some(size) = u32::try_from(path.len())
        .ok()
        .and_then(|n| n.checked_mul(2))
        .filter(|n| *n <= u32::MAX - 2)
    else {
        return 0;
    };
    if bytes < size + 2 || buffer.is_null() {
        return size + 2;
    }
    std::ptr::copy_nonoverlapping(
        path.as_ptr().cast::<u8>(),
        buffer.cast::<u8>(),
        size as usize,
    );
    buffer.add(path.len()).write_unaligned(0);
    size
}

pub unsafe extern "win64" fn RtlGetFullPathName_UEx(
    name: LPCWSTR,
    bytes: u32,
    buffer: LPWSTR,
    part: *mut LPWSTR,
    ty: *mut u32,
) -> u32 {
    let name = wide_vec_unaligned(name);
    if name.is_empty() {
        return 0;
    }
    if !part.is_null() {
        part.write_unaligned(null_mut());
    }
    if !ty.is_null() {
        ty.write_unaligned(kind(&name));
    }
    let Some((path, is_device)) = full_path(&name) else {
        return 0;
    };
    let len = copy_path(&path, bytes, buffer);
    if !is_device && !part.is_null() && !buffer.is_null() && len != 0 && len <= bytes {
        if let Some(index) = file_offset(&path) {
            part.write_unaligned(buffer.add(index));
        }
    }
    len
}

pub unsafe extern "win64" fn RtlGetFullPathName_U(
    name: LPCWSTR,
    bytes: u32,
    buffer: LPWSTR,
    part: *mut LPWSTR,
) -> u32 {
    RtlGetFullPathName_UEx(name, bytes, buffer, part, null_mut())
}

pub unsafe extern "win64" fn RtlGetLongestNtPathLength() -> u32 {
    277 // Wine dlls/ntdll/ntdll_misc.h MAX_NT_PATH_LENGTH
}

pub unsafe extern "win64" fn RtlGetCurrentDirectory_U(bytes: u32, buffer: LPWSTR) -> u32 {
    let mut cwd = to_wide(&path::cwd());
    if cwd.len() > 1 && cwd.last() == Some(&SEP) && cwd[cwd.len() - 2] != COLON {
        cwd.pop();
    }
    copy_path(&cwd, bytes, buffer)
}

pub unsafe extern "win64" fn RtlSetCurrentDirectory_U(dir: *const UNICODE_STRING) -> NTSTATUS {
    if dir.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let s = dir.read_unaligned();
    if s.len & 1 != 0 || s.buf.is_null() || s.len == 0 {
        return STATUS_OBJECT_NAME_INVALID;
    }
    let mut name = read_wide_slice(s.buf, s.len as usize / 2);
    if name.contains(&0) {
        return STATUS_OBJECT_NAME_INVALID;
    }
    if name == to_wide(&path::cwd()) {
        return STATUS_SUCCESS;
    }
    name.push(0);
    let saved = teb::last_error();
    let status = if file::SetCurrentDirectoryW(name.as_ptr()) != 0 {
        STATUS_SUCCESS
    } else {
        match teb::last_error() {
            err::ERROR_ACCESS_DENIED => STATUS_ACCESS_DENIED,
            err::ERROR_FILE_NOT_FOUND => STATUS_OBJECT_NAME_NOT_FOUND,
            err::ERROR_PATH_NOT_FOUND => STATUS_OBJECT_PATH_NOT_FOUND,
            267 => STATUS_NOT_A_DIRECTORY,
            _ => STATUS_OBJECT_NAME_INVALID,
        }
    };
    teb::set_last_error(saved);
    status
}

pub unsafe extern "win64" fn RtlDoesFileExists_U(name: LPCWSTR) -> u8 {
    if name.is_null() || name.read_unaligned() == 0 {
        return 0;
    }
    let saved = teb::last_error();
    let result = file::GetFileAttributesW(name) != u32::MAX;
    teb::set_last_error(saved);
    result as u8
}

pub unsafe extern "win64" fn RtlDosSearchPath_U(
    paths: LPCWSTR,
    search: LPCWSTR,
    ext: LPCWSTR,
    bytes: u32,
    buffer: LPWSTR,
    part: *mut LPWSTR,
) -> u32 {
    let file = wide_vec_unaligned(search);
    if file.is_empty() {
        return 0;
    }
    if kind(&file) != RELATIVE {
        return if RtlDoesFileExists_U(search) != 0 {
            RtlGetFullPathName_U(search, bytes, buffer, part)
        } else {
            0
        };
    }
    let paths = wide_vec_unaligned(paths);
    let suffix = if file.contains(&DOT) {
        Vec::new()
    } else {
        wide_vec_unaligned(ext)
    };
    let mut rest = paths.as_slice();
    while !rest.is_empty() {
        let split = rest
            .iter()
            .position(|&c| c == b';' as u16)
            .unwrap_or(rest.len());
        let mut candidate = rest[..split].to_vec();
        rest = rest.get(split + 1..).unwrap_or_default();
        if !candidate.is_empty() && candidate.last() != Some(&SEP) {
            candidate.push(SEP);
        }
        candidate.extend_from_slice(&file);
        candidate.extend_from_slice(&suffix);
        candidate.push(0);
        if RtlDoesFileExists_U(candidate.as_ptr()) != 0 {
            return RtlGetFullPathName_U(candidate.as_ptr(), bytes, buffer, part);
        }
    }
    0
}

fn nt_name(name: &[u16]) -> Result<(Vec<u16>, Option<usize>), NTSTATUS> {
    let mut result = to_wide(r"\??\");
    let mut part = None;
    if name.starts_with(&to_wide(r"\\?\"))
        || (name.len() > 4 && name.starts_with(&result))
        || equal_ascii(name, br"\\.\CON")
    {
        result.extend_from_slice(&name[4..]);
        part = file_offset(&result);
    } else {
        let Some((full, is_device)) = full_path(name) else {
            return Err(STATUS_OBJECT_NAME_INVALID);
        };
        let skip = match kind(&full) {
            UNC => {
                result.extend_from_slice(&to_wide(r"UNC\"));
                2
            }
            DEVICE => 4,
            _ => 0,
        };
        result.extend_from_slice(&full[skip..]);
        if !is_device {
            part = file_offset(&full).map(|p| result.len() - (full.len() - p));
        }
    }
    result.push(0);
    Ok((result, part))
}

pub unsafe extern "win64" fn RtlDosPathNameToNtPathName_U_WithStatus(
    dos: LPCWSTR,
    nt: *mut UNICODE_STRING,
    part: *mut LPWSTR,
    directory: *mut u8,
) -> NTSTATUS {
    use crate::kernel32::{guest, memory};
    if (!directory.is_null() && memory::inaccessible(directory as usize, 24, true).is_some())
        || (!part.is_null() && memory::inaccessible(part as usize, 8, true).is_some())
        || (!nt.is_null() && memory::inaccessible(nt as usize, 16, true).is_some())
    {
        return super::STATUS_ACCESS_VIOLATION;
    }
    if !directory.is_null() {
        // The absolute path has no borrowed CURDIR (UNICODE_STRING + HANDLE).
        directory.write_bytes(0, 24);
    }
    if nt.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if dos.is_null() {
        return STATUS_OBJECT_NAME_INVALID;
    }
    let source = match guest::wide(dos, 32768) {
        Ok(v) => v,
        Err(err::ERROR_NOACCESS) => return super::STATUS_ACCESS_VIOLATION,
        Err(_) => return 0xc000_0106u32 as i32, // STATUS_NAME_TOO_LONG
    };
    let (units, offset) = match nt_name(&source) {
        Ok(path) => path,
        Err(status) => return status,
    };
    let Ok(max) = u16::try_from(units.len() * 2) else {
        return 0xc000_0106u32 as i32; // STATUS_NAME_TOO_LONG
    };
    let buf = crate::heap::alloc(usize::from(max), false).cast::<u16>();
    if buf.is_null() {
        return super::STATUS_NO_MEMORY;
    }
    std::ptr::copy_nonoverlapping(units.as_ptr(), buf, units.len());
    nt.write_unaligned(UNICODE_STRING {
        len: max - 2,
        max,
        buf,
    });
    if !part.is_null() {
        part.write_unaligned(offset.map_or(null_mut(), |i| buf.add(i)));
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlDosPathNameToNtPathName_U(
    dos: LPCWSTR,
    nt: *mut UNICODE_STRING,
    part: *mut LPWSTR,
    relative: *mut u8,
) -> u8 {
    (RtlDosPathNameToNtPathName_U_WithStatus(dos, nt, part, relative) == STATUS_SUCCESS) as u8
}

pub unsafe extern "win64" fn RtlDosPathNameToRelativeNtPathName_U_WithStatus(
    dos: LPCWSTR,
    nt: *mut UNICODE_STRING,
    part: *mut LPWSTR,
    relative: *mut u8,
) -> NTSTATUS {
    // Like Wine, resolve to an owned absolute path. There is no borrowed
    // directory handle for the caller to keep alive.
    if !relative.is_null() {
        if crate::kernel32::memory::inaccessible(relative as usize, 32, true).is_some() {
            return super::STATUS_ACCESS_VIOLATION;
        }
        relative.write_bytes(0, 32);
    }
    RtlDosPathNameToNtPathName_U_WithStatus(dos, nt, part, null_mut())
}

pub unsafe extern "win64" fn RtlDosPathNameToRelativeNtPathName_U(
    dos: LPCWSTR,
    nt: *mut UNICODE_STRING,
    part: *mut LPWSTR,
    relative: *mut u8,
) -> u8 {
    (RtlDosPathNameToRelativeNtPathName_U_WithStatus(dos, nt, part, relative) == STATUS_SUCCESS)
        as u8
}

pub unsafe extern "win64" fn RtlReleaseRelativeName(relative: *mut u8) {
    // An absolute converted name owns its string independently, and
    // carries no directory reference. Neither its buffer nor a handle
    // copied into a foreign RTL_RELATIVE_NAME belongs to this function.
    if relative.is_null() {
        return;
    }
    if let Ok(value) = super::registry::read(relative.wrapping_add(24)).map(usize::from_le_bytes) {
        if value != 0 {
            log::warn!("ntdll: ignoring a foreign RTL_RELATIVE_NAME current-directory reference");
        }
    }
}

pub unsafe extern "win64" fn RtlIsNameLegalDOS8Dot3(
    unicode: *const UNICODE_STRING,
    oem: *mut ANSI_STRING,
    spaces: *mut u8,
) -> u8 {
    let mut temp = [0u8; 12];
    let mut local = ANSI_STRING {
        len: 0,
        max: 12,
        buf: temp.as_mut_ptr(),
    };
    let dst: *mut ANSI_STRING = if oem.is_null() { &mut local } else { oem };
    if RtlUpcaseUnicodeStringToCountedOemString(dst, unicode, 0) != STATUS_SUCCESS {
        return 0;
    }
    let out = dst.read_unaligned();
    if out.len > 12 {
        return 0;
    }
    let bytes = if out.len == 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts(out.buf, out.len as usize)
    };
    let mut space = false;
    if bytes.first() == Some(&b'.') {
        if bytes != b"." && bytes != b".." {
            return 0;
        }
    } else {
        let mut dot = None;
        for (i, &ch) in bytes.iter().enumerate() {
            if ch == b' ' {
                if i == 0 || i + 1 == bytes.len() || bytes[i + 1] == b'.' {
                    return 0;
                }
                space = true;
            } else if ch == b'.' {
                if dot.replace(i).is_some() {
                    return 0;
                }
            } else if b"*?<>|\"+=,;[]:/\\\xe5\0".contains(&ch) {
                return 0;
            }
        }
        if let Some(i) = dot {
            if i > 8 || bytes.len() - i > 4 || i + 1 == bytes.len() {
                return 0;
            }
        } else if bytes.len() > 8 {
            return 0;
        }
    }
    if !spaces.is_null() {
        spaces.write(space as u8);
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_wide, to_wide_z};

    #[test]
    fn dos_device_offsets_and_path_kinds_use_original_utf16_positions() {
        unsafe {
            for (name, expected) in [
                ("", RELATIVE),
                ("file", RELATIVE),
                (r"C:dir", DRIVE_RELATIVE),
                ("c:/dir", DRIVE),
                ("//server/share", UNC),
                ("/root", ROOTED),
                (r"\\?", ROOT_DEVICE),
                (r"\\.\X", DEVICE),
            ] {
                assert_eq!(
                    RtlDetermineDosPathNameType_U(to_wide_z(name).as_ptr()),
                    expected,
                    "{name}"
                );
            }
            for (name, result) in [
                (r"C:\Ω\nUl .txt", (10 << 16) | 6),
                (r"C:com2:", (4 << 16) | 8),
                (r"\\.\CON", (8 << 16) | 6),
                ("CONIN$", 12),
                ("conout$", 14),
                ("LPT0", 0),
                ("COM12", 0),
                (r"\\host\NUL", 0),
                (r"\\.\NUL", 0),
            ] {
                assert_eq!(
                    RtlIsDosDeviceName_U(to_wide_z(name).as_ptr()),
                    result,
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn full_path_probes_do_not_overwrite_odd_buffers_and_accept_in_place_input() {
        unsafe {
            for (src, expected, tail) in [
                (
                    "c:/test/./../foo.. /file. ",
                    r"c:\foo.. \file",
                    Some("file"),
                ),
                ("c:/test/.. ", "c:\\test\\", None),
                (
                    r"\\server\share\..\leaf",
                    r"\\server\share\leaf",
                    Some("leaf"),
                ),
                (r"\\server", r"\\server", None),
                ("//?/foo/..", r"\\?\", None),
                (r"C:\dir\nul.txt", r"\\.\nul", None),
                ("c:/a/%literal%/Ω", r"c:\a\%literal%\Ω", Some("Ω")),
            ] {
                let input = to_wide_z(src);
                let need = (expected.encode_utf16().count() as u32 + 1) * 2;
                let mut buf = [0xa5u8; 160];
                let dest = buf.as_mut_ptr().add(1).cast::<u16>();
                let mut part = dest;
                let mut ty = 0u32;
                assert_eq!(
                    RtlGetFullPathName_UEx(input.as_ptr(), need - 1, dest, &mut part, &mut ty),
                    need,
                    "{src}"
                );
                assert_eq!(ty, kind(&input[..input.len() - 1]));
                assert!(part.is_null() && buf.iter().all(|&v| v == 0xa5));
                std::ptr::copy_nonoverlapping(
                    input.as_ptr().cast::<u8>(),
                    dest.cast::<u8>(),
                    input.len() * 2,
                );
                assert_eq!(
                    RtlGetFullPathName_U(dest, need, dest, &mut part),
                    need - 2,
                    "{src}"
                );
                assert_eq!(from_wide(dest), expected, "{src}");
                assert_eq!(
                    (!part.is_null()).then(|| from_wide(part)).as_deref(),
                    tail,
                    "{src}"
                );
            }
        }
    }

    #[test]
    fn nt_name_distinguishes_curdir_and_relative_output_sizes() {
        unsafe {
            let input = to_wide_z(r"\\server\share\file");
            let mut dir = [0xa5u8; 34];
            let mut nt = UNICODE_STRING {
                len: 0,
                max: 0,
                buf: null_mut(),
            };
            let mut part = null_mut();
            assert_eq!(
                RtlDosPathNameToNtPathName_U(
                    input.as_ptr(),
                    &mut nt,
                    &mut part,
                    dir.as_mut_ptr().add(1)
                ),
                1
            );
            assert_eq!(from_wide(nt.buf), r"\??\UNC\server\share\file");
            assert_eq!(from_wide(part), "file");
            assert_eq!(nt.max, nt.len + 2);
            assert_eq!(dir[0], 0xa5);
            assert_eq!(&dir[1..25], &[0; 24]);
            assert_eq!(&dir[25..], &[0xa5; 9]);
            super::super::RtlFreeUnicodeString(&mut nt);

            dir.fill(0xa5);
            assert_eq!(
                RtlDosPathNameToNtPathName_U_WithStatus(
                    input.as_ptr(),
                    &mut nt,
                    &mut part,
                    dir.as_mut_ptr().add(1)
                ),
                STATUS_SUCCESS
            );
            assert_eq!(from_wide(part), "file");
            assert_eq!(&dir[25..], &[0xa5; 9]);
            super::super::RtlFreeUnicodeString(&mut nt);

            dir.fill(0xa5);
            assert_eq!(
                RtlDosPathNameToRelativeNtPathName_U_WithStatus(
                    std::ptr::null(),
                    &mut nt,
                    &mut part,
                    dir.as_mut_ptr().add(1),
                ),
                STATUS_OBJECT_NAME_INVALID
            );
            assert_eq!(dir[0], 0xa5);
            RtlReleaseRelativeName(dir.as_mut_ptr().add(1));
            assert_eq!(&dir[1..33], &[0; 32]);
            assert_eq!(dir[33], 0xa5);
        }
    }

    #[test]
    fn byte_sized_current_directory_and_short_name_validation() {
        unsafe {
            let need = RtlGetCurrentDirectory_U(0, null_mut());
            let mut buf = vec![0u16; need as usize / 2];
            assert_eq!(RtlGetCurrentDirectory_U(need, buf.as_mut_ptr()), need - 2);
            let cwd = UNICODE_STRING {
                len: (need - 2) as u16,
                max: need as u16,
                buf: buf.as_mut_ptr(),
            };
            assert_eq!(RtlSetCurrentDirectory_U(&cwd), STATUS_SUCCESS);
            for (src, valid, spaces) in [
                ("a b.txt", 1, 1),
                ("..", 1, 0),
                ("foo.bar", 1, 0),
                ("test .dat", 0, 99),
                ("a.b.c", 0, 99),
                ("long-name.bin", 0, 99),
                (".hidden", 0, 99),
                ("name.", 0, 99),
                ("x?z", 0, 99),
            ] {
                let mut input = to_wide(src);
                let len = (input.len() * 2) as u16;
                let us = UNICODE_STRING {
                    len,
                    max: len,
                    buf: input.as_mut_ptr(),
                };
                let mut have_spaces = 99;
                let mut output = [0xa5; 16];
                let mut oem = ANSI_STRING {
                    len: 0,
                    max: 16,
                    buf: output.as_mut_ptr(),
                };
                assert_eq!(
                    RtlIsNameLegalDOS8Dot3(&us, &mut oem, &mut have_spaces),
                    valid,
                    "{src}"
                );
                assert_eq!(have_spaces, spaces);
                assert_eq!(
                    &output[..oem.len as usize],
                    src.to_ascii_uppercase().as_bytes()
                );
                assert_eq!(output[oem.len as usize], 0xa5);
            }
        }
    }
}
