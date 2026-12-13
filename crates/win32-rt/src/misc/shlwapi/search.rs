//! Search order and extension selection adapted from Wine 12.0-rc2
//! dlls/shlwapi/path.c (Copyright 1999–2000 Juergen Schmied, 2001–2002
//! Jon Griffiths) and dlls/kernelbase/path.c (Copyright 2018 Nikolay
//! Sivov and Zhiyi Zhang, 2021–2023 Zebediah Figura).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::file::{GetFullPathNameA, GetFullPathNameW, SearchPathA, SearchPathW};
use crate::kernel32::memory;
use crate::kernel32::process::GetEnvironmentVariableW;
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::kernel32::sysinfo::{GetSystemDirectoryW, GetWindowsDirectoryW};
use crate::misc::shell32::{
    accessible, checked_units, PathCombineW, PathFileExistsW, PathFindExtensionW,
    PathIsUNCServerShareW,
};
use crate::misc::shlwapi::PathIsUNCServerW;
use crate::strings::{read_wide_units_z, to_wide_z, wlower};
use crate::types::*;
use std::ptr::{null, null_mut};

const MAX_PATH: usize = 260;
const EXTENSIONS: [&[u8; 4]; 6] = [b".pif", b".com", b".exe", b".bat", b".lnk", b".cmd"];

// Probe in a private buffer so even a failed extension search leaves the
// caller's bytes unchanged. Paths returned here include their terminating NUL.
unsafe fn probe(path: &[u16], mut which: u32) -> Option<Vec<u16>> {
    if path.is_empty() || path.len() >= MAX_PATH {
        return None;
    }
    let mut candidate = path.to_vec();
    candidate.push(0);
    if PathIsUNCServerW(candidate.as_ptr()) != FALSE
        || PathIsUNCServerShareW(candidate.as_ptr()) != FALSE
    {
        return None;
    }
    if which != 0
        && (which & 0x40 != 0 || PathFindExtensionW(candidate.as_ptr()).read_unaligned() == 0)
    {
        if path.len() > MAX_PATH - 5 {
            return None;
        }
        // The Wine ordinal accepts a contiguous low-order mask. It stops
        // at the first clear bit instead of skipping to another extension.
        for ext in EXTENSIONS {
            if which & 1 == 0 {
                break;
            }
            candidate.truncate(path.len());
            candidate.extend(ext.iter().map(|&c| c as u16));
            candidate.push(0);
            if PathFileExistsW(candidate.as_ptr()) != FALSE {
                return Some(candidate);
            }
            which >>= 1;
        }
        return None;
    }
    (PathFileExistsW(candidate.as_ptr()) != FALSE).then_some(candidate)
}

unsafe fn wide_input(p: LPCWSTR) -> Option<Vec<u16>> {
    let path = checked_units(p, MAX_PATH).ok()?;
    (path.len() < MAX_PATH).then_some(path)
}

unsafe fn ansi_input(p: LPCSTR) -> Option<Vec<u16>> {
    let bytes = checked_units(p, MAX_PATH).ok()?;
    if bytes.len() >= MAX_PATH {
        return None;
    }
    mb_to_wide(0, 0, &bytes).ok()
}

unsafe fn output_wide(dest: LPWSTR, path: Option<Vec<u16>>) -> BOOL {
    let Some(path) = path else { return FALSE };
    if path.len() > MAX_PATH || !accessible(dest, path.len(), true) {
        return FALSE;
    }
    dest.cast::<u8>()
        .copy_from_nonoverlapping(path.as_ptr().cast(), path.len() * 2);
    TRUE
}

unsafe fn output_ansi(dest: LPSTR, path: Option<Vec<u16>>) -> BOOL {
    let Some(path) = path else { return FALSE };
    let Ok((bytes, _)) = wide_to_mb(0, 0, &path, None) else {
        return FALSE;
    };
    if bytes.len() > MAX_PATH || !accessible(dest, bytes.len(), true) {
        return FALSE;
    }
    dest.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
    TRUE
}

pub unsafe extern "win64" fn PathFileExistsDefExtA(path: LPSTR, which: u32) -> BOOL {
    output_ansi(path, ansi_input(path).and_then(|s| probe(&s, which)))
}

pub unsafe extern "win64" fn PathFileExistsDefExtW(path: LPWSTR, which: u32) -> BOOL {
    output_wide(path, wide_input(path).and_then(|s| probe(&s, which)))
}

unsafe fn in_directory(dir: &[u16], file: &[u16], which: u32) -> Option<Vec<u16>> {
    if dir.len() >= MAX_PATH {
        return None;
    }
    let mut dir = dir.to_vec();
    dir.push(0);
    let mut buffer = [0u16; MAX_PATH];
    if PathCombineW(buffer.as_mut_ptr(), dir.as_ptr(), file.as_ptr()).is_null() {
        return None;
    }
    let len = buffer.iter().position(|&c| c == 0)?;
    probe(&buffer[..len], which)
}

unsafe fn find<T>(
    filename: *const T,
    mut dirs: *const *const T,
    which: u32,
    read: unsafe fn(*const T) -> Option<Vec<u16>>,
) -> Option<Vec<u16>> {
    let mut file = read(filename)?;
    // Wine kernelbase/path.c, PathIsFileSpecW. A drive or a directory
    // component disqualifies the name before any directory is searched.
    if file.is_empty() || file.iter().any(|&c| c == b'\\' as u16 || c == b':' as u16) {
        return None;
    }
    file.push(0);
    if !dirs.is_null() {
        let mut remaining = None;
        loop {
            // The guest pointer array may itself be unaligned or end at
            // a page boundary. Inspect each slot only when it is needed.
            if memory::inaccessible(dirs as usize, std::mem::size_of::<*const T>(), false).is_some()
            {
                return None;
            }
            let slots = remaining.get_or_insert_with(|| {
                crate::heap::size(dirs.cast_mut().cast())
                    .map_or(usize::MAX, |bytes| bytes / std::mem::size_of::<*const T>())
            });
            *slots = slots.checked_sub(1)?;
            let dir = dirs.read_unaligned();
            if dir.is_null() {
                break;
            }
            let dir = read(dir)?;
            if dir.is_empty() {
                break;
            }
            if let Some(found) = in_directory(&dir, &file, which) {
                return Some(found);
            }
            dirs = dirs.wrapping_add(1);
        }
    }
    let mut buffer = [0u16; MAX_PATH];
    let n = GetSystemDirectoryW(buffer.as_mut_ptr(), MAX_PATH as u32) as usize;
    if n > 0 && n < MAX_PATH {
        if let Some(found) = in_directory(&buffer[..n], &file, which) {
            return Some(found);
        }
    }
    let n = GetWindowsDirectoryW(buffer.as_mut_ptr(), MAX_PATH as u32) as usize;
    if n > 0 && n < MAX_PATH {
        let mut legacy = buffer[..n].to_vec();
        legacy.extend("\\System".encode_utf16());
        if let Some(found) = in_directory(&legacy, &file, which) {
            return Some(found);
        }
        if let Some(found) = in_directory(&buffer[..n], &file, which) {
            return Some(found);
        }
    }
    let key = to_wide_z("PATH");
    let cap = GetEnvironmentVariableW(key.as_ptr(), null_mut(), 0);
    if cap == 0 {
        return None;
    }
    let mut env = vec![0u16; cap as usize];
    let len = GetEnvironmentVariableW(key.as_ptr(), env.as_mut_ptr(), cap);
    if len == 0 || len >= cap {
        return None;
    }
    for mut dir in env[..len as usize].split(|&c| c == b';' as u16) {
        while dir.first() == Some(&32) {
            dir = &dir[1..];
        }
        if let Some(found) = in_directory(dir, &file, which) {
            return Some(found);
        }
    }
    None
}

pub unsafe extern "win64" fn PathFindOnPathExA(
    file: LPSTR,
    dirs: *const LPCSTR,
    which: u32,
) -> BOOL {
    output_ansi(file, find(file, dirs, which, ansi_input))
}

pub unsafe extern "win64" fn PathFindOnPathExW(
    file: LPWSTR,
    dirs: *const LPCWSTR,
    which: u32,
) -> BOOL {
    output_wide(file, find(file, dirs, which, wide_input))
}

pub unsafe extern "win64" fn PathFindOnPathA(file: LPSTR, dirs: *const LPCSTR) -> BOOL {
    PathFindOnPathExA(file, dirs, 0)
}

pub unsafe extern "win64" fn PathFindOnPathW(file: LPWSTR, dirs: *const LPCWSTR) -> BOOL {
    PathFindOnPathExW(file, dirs, 0)
}

pub unsafe extern "win64" fn PathSearchAndQualifyA(path: LPCSTR, out: LPSTR, count: u32) -> BOOL {
    if path.is_null() || out.is_null() || count == 0 {
        return FALSE;
    }
    (SearchPathA(null(), path, null(), count, out, null_mut()) != 0
        || GetFullPathNameA(path, count, out, null_mut()) != 0) as BOOL
}

pub unsafe extern "win64" fn PathSearchAndQualifyW(path: LPCWSTR, out: LPWSTR, count: u32) -> BOOL {
    if path.is_null() || out.is_null() || count == 0 {
        return FALSE;
    }
    (SearchPathW(null(), path, null(), count, out, null_mut()) != 0
        || GetFullPathNameW(path, count, out, null_mut()) != 0) as BOOL
}

pub unsafe extern "win64" fn PathIsContentTypeW(path: LPCWSTR, requested: LPCWSTR) -> BOOL {
    use crate::misc::shcore::SHGetValueW;
    const HKCR: HANDLE = 0x8000_0000usize as HANDLE;
    if path.is_null() || requested.is_null() {
        return FALSE;
    }
    let ext = PathFindExtensionW(path);
    if ext.is_null() || ext.read_unaligned() == 0 {
        return FALSE;
    }
    let name = to_wide_z("Content Type");
    let mut data = [0u16; MAX_PATH];
    let mut size = std::mem::size_of_val(&data) as u32;
    let mut ty = 0u32;
    if SHGetValueW(
        HKCR,
        ext,
        name.as_ptr(),
        &mut ty,
        data.as_mut_ptr().cast(),
        &mut size,
    ) != 0
        || !matches!(ty, 1 | 2)
        || size % 2 != 0
        || size as usize > std::mem::size_of_val(&data)
    {
        return FALSE;
    }
    let Some(n) = data.iter().position(|&c| c == 0) else {
        return FALSE;
    };
    let wanted = read_wide_units_z(requested, MAX_PATH);
    (wanted.len() == n
        && wanted
            .iter()
            .zip(&data)
            .all(|(&a, &b)| wlower(a) == wlower(b))) as BOOL
}

pub unsafe extern "win64" fn PathIsContentTypeA(path: LPCSTR, requested: LPCSTR) -> BOOL {
    let (Some(mut path), Some(mut requested)) = (ansi_input(path), ansi_input(requested)) else {
        return FALSE;
    };
    path.push(0);
    requested.push(0);
    PathIsContentTypeW(path.as_ptr(), requested.as_ptr())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_ansi, from_wide};

    #[test]
    fn search_respects_other_directories_and_preserves_unsuccessful_input() {
        let root = std::env::temp_dir().join(format!("pf_search_path_{}", std::process::id()));
        std::fs::create_dir_all(root.join("First")).unwrap();
        std::fs::create_dir_all(root.join("Second")).unwrap();
        std::fs::write(root.join("First/Tool.exe"), b"").unwrap();
        std::fs::write(root.join("Second/Tool.com"), b"").unwrap();
        crate::path::add_mount(r"S:\ShellSearch", &root);
        unsafe {
            let mut name = [0u8; MAX_PATH];
            name[..4].copy_from_slice(b"Tool");
            let dirs = [
                b"S:\\ShellSearch\\First\0".as_ptr(),
                b"S:\\ShellSearch\\Second\0".as_ptr(),
                null(),
            ];
            assert_eq!(PathFindOnPathExA(name.as_mut_ptr(), dirs.as_ptr(), 7), TRUE);
            assert_eq!(from_ansi(name.as_ptr()), r"S:\ShellSearch\First\Tool.exe");
            let before = name;
            assert_eq!(PathFindOnPathA(name.as_mut_ptr(), dirs.as_ptr()), FALSE);
            assert_eq!(name, before);
            let mut path = to_wide_z(r"S:\ShellSearch\Second\Tool");
            path.resize(MAX_PATH, 0);
            let before = path.clone();
            assert_eq!(PathFileExistsDefExtW(path.as_mut_ptr(), 1), FALSE);
            assert_eq!(path, before);
            assert_eq!(PathFileExistsDefExtW(path.as_mut_ptr(), 3), TRUE);
            assert_eq!(from_wide(path.as_ptr()), r"S:\ShellSearch\Second\Tool.com");
            let dir = to_wide_z(r"S:\ShellSearch\First");
            let mut bytes = [0u8; 17];
            let packed_dirs = bytes.as_mut_ptr().add(1).cast::<LPCWSTR>();
            packed_dirs.write_unaligned(dir.as_ptr());
            packed_dirs.add(1).write_unaligned(null());
            let mut wide = to_wide_z("Tool.exe");
            wide.resize(MAX_PATH, 0);
            assert_eq!(PathFindOnPathW(wide.as_mut_ptr(), packed_dirs), TRUE);
            assert_eq!(from_wide(wide.as_ptr()), r"S:\ShellSearch\First\Tool.exe");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn search_rejects_inaccessible_arrays_and_strings_without_mutating_the_filename() {
        unsafe {
            let mut name = to_wide_z("candidate.exe");
            name.resize(MAX_PATH, 0);
            let before = name.clone();
            let bad_slot = (usize::MAX - 3) as *const LPCWSTR;
            let bad_name = [usize::MAX as LPCWSTR, null()];
            for dirs in [bad_slot, bad_name.as_ptr()] {
                assert_eq!(PathFindOnPathW(name.as_mut_ptr(), dirs), FALSE);
                assert_eq!(name, before);
            }
            assert_eq!(PathFileExistsDefExtA(usize::MAX as LPSTR, 0), FALSE);
            let partial = crate::heap::alloc(4, true);
            assert!(!partial.is_null());
            assert_eq!(PathFindOnPathW(name.as_mut_ptr(), partial.cast()), FALSE);
            assert_eq!(name, before);
            assert!(crate::heap::free(partial));
        }
    }

    #[test]
    fn search_expansion_never_overflows_a_small_guest_heap_block() {
        unsafe {
            let short = crate::heap::alloc(8, true);
            assert!(!short.is_null());
            let original = short.cast::<u64>().read_unaligned();
            assert_eq!(output_wide(short.cast(), Some(to_wide_z("four"))), FALSE);
            assert_eq!(
                output_ansi(short.cast(), Some(to_wide_z("eight123"))),
                FALSE
            );
            assert_eq!(short.cast::<u64>().read_unaligned(), original);
            assert_eq!(output_wide(short.cast(), Some(to_wide_z("abc"))), TRUE);
            assert_eq!(from_wide(short.cast()), "abc");
            assert!(crate::heap::free(short));
        }
    }

    #[test]
    fn qualification_falls_back_to_full_path_and_rejects_invalid_inputs() {
        unsafe {
            let path = to_wide_z(r"C:\first\..\second\third");
            let mut out = [0u16; MAX_PATH];
            assert_eq!(
                PathSearchAndQualifyW(path.as_ptr(), out.as_mut_ptr(), MAX_PATH as u32),
                TRUE
            );
            assert_eq!(from_wide(out.as_ptr()), r"C:\second\third");
            assert_eq!(PathFindOnPathExW(null_mut(), null(), 0), FALSE);
            assert_eq!(
                PathIsContentTypeW(path.as_ptr(), to_wide_z("text/plain").as_ptr()),
                FALSE
            );
            assert_eq!(PathSearchAndQualifyA(null(), null_mut(), 0), FALSE);
        }
    }
}
