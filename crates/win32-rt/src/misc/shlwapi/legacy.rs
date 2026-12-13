//! Legacy shell string, path, and status helpers. Behavior from ReactOS
//! dll/win32/shlwapi/utils.cpp, Copyright 2023–2024 Katayama Hirofumi MZ
//! (LGPL-2.0-or-later), and ordinal.c (1997 Marcus Meissner, 1998 Jürgen
//! Schmied, 2001–2003 Jon Griffiths).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::string::{mb_to_wide, wide_to_mb, LCMapStringA, LCMapStringW};
use crate::misc::shell32::{accessible, checked_units};
use crate::strings::{to_wide_z, wupper, DEFAULT_MAX_STR_LEN};
use crate::types::*;
use std::ptr::{null, null_mut};

pub(in crate::misc) unsafe extern "win64" fn MapWin32ErrorToSTG(hr: HRESULT) -> HRESULT {
    match hr as u32 {
        0x8007_0002 | 0x8007_0003 => 0x8003_0002u32 as HRESULT,
        0x8007_0005 => 0x8003_0005u32 as HRESULT,
        0x8007_0050 | 0x8007_00b7 => 0x8003_0050u32 as HRESULT,
        _ => hr,
    }
}

unsafe fn input<T: Copy + Default + Eq>(src: *const T) -> Option<Vec<T>> {
    checked_units(src, DEFAULT_MAX_STR_LEN)
        .ok()
        .filter(|s| s.len() < DEFAULT_MAX_STR_LEN)
}

unsafe fn output<T: Copy + Default>(dst: *mut T, text: &[T], cap: usize) -> bool {
    if text.len() >= cap || !accessible(dst, text.len() + 1, true) {
        return false;
    }
    std::ptr::copy_nonoverlapping(
        text.as_ptr().cast::<u8>(),
        dst.cast::<u8>(),
        std::mem::size_of_val(text),
    );
    dst.add(text.len()).write_unaligned(T::default());
    true
}

pub(super) unsafe extern "win64" fn FixSlashesAndColonA(text: LPSTR) {
    let Some(src) = input(text) else { return };
    if !accessible(text, src.len(), true) {
        return;
    }
    let mut i = 0;
    while i < src.len() {
        let current = text.add(i);
        if src[i] == b'/' {
            current.write(b'\\');
        }
        i += (crate::user32::misc::CharNextA(current) as usize)
            .saturating_sub(current as usize)
            .clamp(1, 2);
    }
}

unsafe fn next<T: Copy + Default + Eq + From<u8>>(src: *const T, dst: *mut T, cap: u32) -> *mut T {
    if cap == 0 {
        return null_mut();
    }
    let Ok(line) = checked_units(src, DEFAULT_MAX_STR_LEN) else {
        return null_mut();
    };
    let delim = T::from(b';');
    let space = T::from(b' ');
    let Some(start) = line.iter().position(|&ch| ch != delim) else {
        return null_mut();
    };
    let end = line[start..]
        .iter()
        .position(|&ch| ch == delim)
        .map_or(line.len(), |n| start + n);
    if end == DEFAULT_MAX_STR_LEN {
        return null_mut();
    }
    // Preserve the pointer into the original list, including a final
    // pointer to its NUL, even when the destination truncates a segment.
    let mut part = &line[start..end.min(start + cap as usize - 1)];
    while part.first() == Some(&space) {
        part = &part[1..];
    }
    while part.last() == Some(&space) {
        part = &part[..part.len() - 1];
    }
    if !output(dst, part, cap as usize) || part.is_empty() {
        return null_mut();
    }
    src.add(end + usize::from(end < line.len())).cast_mut()
}

pub(super) unsafe extern "win64" fn NextPathA(src: LPCSTR, dst: LPSTR, cap: u32) -> LPSTR {
    next(src, dst, cap)
}

pub(super) unsafe extern "win64" fn NextPathW(src: LPCWSTR, dst: LPWSTR, cap: u32) -> LPWSTR {
    next(src, dst, cap)
}

type MapCase<T> = unsafe extern "win64" fn(u32, u32, *const T, i32, *mut T, i32) -> i32;

unsafe fn map_case<T: Copy + Default + Eq>(dst: *mut T, upper: bool, map: MapCase<T>) -> *mut T {
    let src = match checked_units(dst, 260) {
        Ok(s) if !s.is_empty() && s.len() < 260 => s,
        _ => return null_mut(),
    };
    let mut result = [T::default(); 260];
    let n = src.len() as i32;
    let flag = if upper { 0x200 } else { 0x100 };
    let count = map(0x800, flag, src.as_ptr(), n, result.as_mut_ptr(), n);
    if count <= 0 || count > n || !output(dst, &result[..count as usize], src.len() + 1) {
        return null_mut();
    }
    dst
}

pub(super) unsafe extern "win64" fn CharUpperNoDBCSA(dst: LPSTR) -> LPSTR {
    map_case(dst, true, LCMapStringA)
}

pub(super) unsafe extern "win64" fn CharUpperNoDBCSW(dst: LPWSTR) -> LPWSTR {
    map_case(dst, true, LCMapStringW)
}

pub(super) unsafe extern "win64" fn CharLowerNoDBCSA(dst: LPSTR) -> LPSTR {
    map_case(dst, false, LCMapStringA)
}

pub(super) unsafe extern "win64" fn CharLowerNoDBCSW(dst: LPWSTR) -> LPWSTR {
    map_case(dst, false, LCMapStringW)
}

// #438 uses the ACP for registry value names and the final display
// string. #439 owns expansion and the indirect-resource lookup.
pub(super) unsafe extern "win64" fn SHLoadRegUIStringA(
    key: HANDLE,
    name: LPCSTR,
    dst: LPSTR,
    cap: u32,
) -> HRESULT {
    if dst.is_null() {
        return E_INVALIDARG;
    }
    if cap == 0 || !accessible(dst, 1, true) {
        return E_FAIL;
    }
    let wide;
    let ptr = if name.is_null() {
        null()
    } else {
        let Some(raw) = input(name) else {
            return E_INVALIDARG;
        };
        let Ok(mut converted) = mb_to_wide(0, 0, &raw) else {
            return E_INVALIDARG;
        };
        converted.push(0);
        wide = converted;
        wide.as_ptr()
    };
    let size = (cap as usize).min(DEFAULT_MAX_STR_LEN);
    let mut text = vec![0u16; size];
    let hr = super::SHLoadRegUIStringW(key, ptr, text.as_mut_ptr(), size as u32);
    if hr < 0 {
        return hr;
    }
    let Some(end) = text.iter().position(|&unit| unit == 0) else {
        return E_FAIL;
    };
    let Ok((bytes, _)) = wide_to_mb(0, 0, &text[..end], None) else {
        return E_FAIL;
    };
    if !output(dst, &bytes, cap as usize) {
        return E_FAIL;
    }
    hr
}

pub(super) unsafe extern "win64" fn PathFileExistsDefExtAndAttributesW(
    path: LPWSTR,
    which: u32,
    attributes: *mut u32,
) -> BOOL {
    if !attributes.is_null() {
        if !accessible(attributes, 1, true) {
            return FALSE;
        }
        attributes.write_unaligned(u32::MAX);
    }
    if !matches!(checked_units(path, 260), Ok(s) if s.len() < 260) {
        return FALSE;
    }
    if which != 0 {
        let ext = crate::misc::shell32::PathFindExtensionW(path);
        let optional = which & 64 != 0 && !ext.is_null() && ext.read_unaligned() != 0;
        if !optional && super::PathFileExistsDefExtW(path, which) == FALSE {
            return FALSE;
        }
    }
    super::PathFileExistsAndAttributesW(path, attributes)
}

fn replace_env_prefix(source: &[u16], expanded: &[u16], variable: &[u16]) -> Option<Vec<u16>> {
    if expanded.is_empty()
        || expanded.len() > source.len()
        || !expanded
            .iter()
            .zip(source)
            .all(|(&a, &b)| wupper(a) == wupper(b))
    {
        return None;
    }
    let mut result = variable.to_vec();
    result.extend_from_slice(&source[expanded.len()..]);
    Some(result)
}

unsafe fn unexpand(token: HANDLE, source: &[u16], cap: usize) -> Option<Vec<u16>> {
    // Windows tries named directories in this order. Token-specific
    // profiles must not accidentally fall back to the current process.
    for name in [
        "%APPDATA%",
        "%USERPROFILE%",
        "%ALLUSERSPROFILE%",
        "%ProgramFiles%",
        "%SystemRoot%",
        "%SystemDrive%",
    ] {
        let key = to_wide_z(name);
        let mut text = [0u16; 260];
        let ok = if token.is_null() {
            let n = crate::kernel32::process::ExpandEnvironmentStringsW(
                key.as_ptr(),
                text.as_mut_ptr(),
                260,
            );
            (1..=260).contains(&n)
        } else {
            crate::misc::userenv::ExpandEnvironmentStringsForUserW(
                token,
                key.as_ptr(),
                text.as_mut_ptr(),
                260,
            ) != FALSE
        };
        if !ok {
            continue;
        }
        let Some(len) = text.iter().position(|&u| u == 0) else {
            continue;
        };
        if len >= cap {
            continue;
        }
        if let Some(result) = replace_env_prefix(source, &text[..len], &key[..key.len() - 1]) {
            if result.len() < cap {
                return Some(result);
            }
        }
    }
    None
}

pub(super) unsafe extern "win64" fn PathUnExpandEnvStringsForUserW(
    token: HANDLE,
    path: LPCWSTR,
    dst: LPWSTR,
    cap: i32,
) -> BOOL {
    if dst.is_null() || cap <= 0 {
        return FALSE;
    }
    if path.is_null() {
        output(dst, &[], cap as usize);
        return FALSE;
    }
    let Some(src) = input(path) else { return FALSE };
    let Some(result) = unexpand(token, &src, cap as usize) else {
        return FALSE;
    };
    output(dst, &result, cap as usize) as BOOL
}

pub(super) unsafe extern "win64" fn PathUnExpandEnvStringsForUserA(
    token: HANDLE,
    path: LPCSTR,
    dst: LPSTR,
    cap: i32,
) -> BOOL {
    if dst.is_null() || cap <= 0 {
        return FALSE;
    }
    if path.is_null() {
        output(dst, &[], cap as usize);
        return FALSE;
    }
    let Some(src) = input(path) else { return FALSE };
    let Ok(wide) = mb_to_wide(0, 0, &src) else {
        return FALSE;
    };
    let Some(result) = unexpand(token, &wide, cap as usize) else {
        return FALSE;
    };
    let Ok((encoded, lossy)) = wide_to_mb(0, 0, &result, None) else {
        return FALSE;
    };
    (!lossy && output(dst, &encoded, cap as usize)) as BOOL
}

pub(super) unsafe extern "win64" fn SHBoolSystemParametersInfo(
    action: u32,
    value: *mut BOOL,
) -> BOOL {
    use crate::user32::misc::SystemParametersInfoW;
    const UPDATE_SEND: u32 = 3; // SPIF_UPDATEINIFILE | SPIF_SENDCHANGE
    let get = matches!(action, 0x26 | 0x48 | 0x4a) || (action >= 0x1000 && action & 1 == 0);
    if !accessible(value, 1, get) {
        return FALSE;
    }
    match action {
        0x48 | 0x49 => {
            let mut animation = [8i32, if get { 0 } else { value.read_unaligned() }];
            let ok = SystemParametersInfoW(action, 8, animation.as_mut_ptr().cast(), UPDATE_SEND);
            if get && ok != FALSE {
                value.write_unaligned(animation[1]);
            }
            ok
        }
        0x25 | 0x4b => SystemParametersInfoW(
            action,
            value.read_unaligned() as u32,
            value.cast(),
            UPDATE_SEND,
        ),
        0x26 | 0x4a => SystemParametersInfoW(action, 0, value.cast(), UPDATE_SEND),
        0..=0xfff => FALSE,
        _ if get => SystemParametersInfoW(action, 0, value.cast(), UPDATE_SEND),
        _ => SystemParametersInfoW(
            action,
            0,
            value.read_unaligned() as usize as *mut u8,
            UPDATE_SEND,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_lists_preserve_cursor_and_bound_side_effects() {
        unsafe {
            let raw = b";; A ;bcde;z\0";
            let mut dest = [0xedu8; 5];
            let ptr = dest.as_mut_ptr().add(1);
            let cursor = NextPathA(raw.as_ptr(), ptr, 3);
            assert_eq!(cursor.cast_const(), raw.as_ptr().add(6));
            assert_eq!(dest, [0xed, b'A', 0, 0xed, 0xed]);
            let cursor = NextPathA(cursor, ptr, 3);
            assert_eq!(cursor.cast_const(), raw.as_ptr().add(11));
            assert_eq!(dest, [0xed, b'b', b'c', 0, 0xed]);
            let end = NextPathA(cursor, ptr, 3);
            assert_eq!(end.cast_const(), raw.as_ptr().add(12));
            assert_eq!(end.read(), 0);
            assert!(NextPathA(end, ptr, 3).is_null());
            let wide = to_wide_z(";; abc ; ghi");
            let mut output = [0xccu8; 14];
            let dst = output.as_mut_ptr().add(1).cast();
            let second = NextPathW(wide.as_ptr(), dst, 6);
            assert_eq!(second.cast_const(), wide.as_ptr().add(8));
            assert_eq!(crate::strings::from_wide(dst), "abc");
            assert_eq!([output[0], output[13]], [0xcc; 2]);
            assert!(NextPathW(second, dst, 0).is_null());
        }
    }

    #[test]
    fn case_mapping_is_bounded_and_uses_the_active_ansi_codepage() {
        unsafe {
            let mut text = *b"c:/Mix/Leaf\0";
            let p = text.as_mut_ptr();
            FixSlashesAndColonA(p);
            assert_eq!(&text, b"c:\\Mix\\Leaf\0");
            assert_eq!(CharUpperNoDBCSA(p), p);
            assert_eq!(&text, b"C:\\MIX\\LEAF\0");
            assert_eq!(CharLowerNoDBCSA(p), p);
            assert_eq!(&text, b"c:\\mix\\leaf\0");
            let mut wide = to_wide_z("MiX");
            let q = wide.as_mut_ptr();
            assert_eq!(CharUpperNoDBCSW(q), q);
            assert_eq!(wide, to_wide_z("MIX"));
            assert_eq!(CharLowerNoDBCSW(q), q);
            assert_eq!(wide, to_wide_z("mix"));
            let mut large = [b'a'; 261];
            large[260] = 0;
            assert!(CharUpperNoDBCSA(large.as_mut_ptr()).is_null());
            assert!(large[..260].iter().all(|&c| c == b'a'));
        }
    }

    #[test]
    fn policy_wrappers_reject_invalid_inputs_without_exposing_adjacent_memory() {
        unsafe {
            let mut bytes = [0x57u8; 6];
            let value = bytes.as_mut_ptr().add(1).cast::<i32>();
            assert_eq!(SHBoolSystemParametersInfo(3, value), FALSE);
            assert_eq!(bytes, [0x57; 6]);
            assert_eq!(SHBoolSystemParametersInfo(0x48, value), TRUE);
            assert!(matches!(value.read_unaligned(), 0 | 1));
            assert_eq!([bytes[0], bytes[5]], [0x57; 2]);
            assert_eq!(
                PathFileExistsDefExtAndAttributesW(null_mut(), 0, value.cast()),
                FALSE
            );
            assert_eq!(value.read_unaligned(), -1);
            assert_eq!(
                PathUnExpandEnvStringsForUserW(null_mut(), null(), value.cast(), 2),
                FALSE
            );
            assert_eq!(&bytes[1..5], &[0, 0, 0xff, 0xff]);
            let data = |s: &str| s.encode_utf16().collect::<Vec<_>>();
            assert_eq!(
                replace_env_prefix(
                    &data("C:\\Users\\me\\Doc"),
                    &data("c:\\USERS\\me"),
                    &data("%USERPROFILE%")
                ),
                Some(data("%USERPROFILE%\\Doc"))
            );
            assert_eq!(
                replace_env_prefix(&data("C:\\Di"), &data("C:\\Dirs"), &data("%TEMP%")),
                None
            );
            for (input, expected) in [
                (0x80070002u32, 0x80030002u32),
                (0x80070003, 0x80030002),
                (0x800700b7, 0x80030050),
                (0x80070005, 0x80030005),
                (3, 3),
                (0, 0),
            ] {
                assert_eq!(MapWin32ErrorToSTG(input as HRESULT) as u32, expected);
            }
        }
    }
}
