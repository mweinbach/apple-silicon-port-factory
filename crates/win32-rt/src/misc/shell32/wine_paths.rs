//! Shell path and drive operations adapted from Wine 12.0-rc2.
//! dlls/shell32/{shellpath,shellstring,shellord,shlfileop}.c
//! Copyright 1997 Marcus Meissner, 1998–2000 Juergen Schmied, 2004 Juan Lang,
//! 2002 Andriy Palamarchuk, 2004 Dietrich Teickner (from Odin) and Rolf Kalbermatter.
//! dlls/shell32/shlexec.c, Copyright 1998 Marcus Meissner and 2002 Eric Pouech.
//! dlls/kernelbase/path.c, Copyright 2018 Nikolay Sivov and Zhiyi Zhang,
//! 2021–2023 Zebediah Figura.
//! include/shellapi.h and include/shlobj.h, Copyright (C) the Wine project.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{hresult_from_win32, write_u16_z, ERROR_FILENAME_EXCED_RANGE, MAX_PATH_CHARS};
use crate::kernel32::{file, memory};
use crate::misc::{mpr, shlwapi, windows_storage};
use crate::strings::{to_wide_z, write_ansi_buf, write_wide_buf};
use crate::teb::{last_error, set_last_error};
use crate::types::*;
use std::ptr::{null, null_mut};

const ERROR_INVALID_DRIVE: u32 = 15;
const ERROR_DIRECTORY: u32 = 267;
const DRIVE_NO_ROOT_DIR: i32 = 1;
const DRIVE_REMOTE: i32 = 4;
const PRF_VERIFYEXISTS: u32 = 1;
const PRF_DONTFINDLNK: u32 = 8;
const COMMAND_LIMIT: usize = 32768;

/// Snapshot at most limit ANSI bytes or UTF-16 units. A full result
/// means the bound was reached without a NUL. Check only pages actually
/// needed, including both bytes of a WCHAR straddling a page boundary.
pub(crate) unsafe fn checked_units<T: Copy + Default + Eq>(
    input: *const T,
    limit: usize,
) -> Result<Vec<T>, DWORD> {
    let width = std::mem::size_of::<T>();
    if input.is_null() || !matches!(width, 1 | 2) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut raw = Vec::new();
    let mut available = limit;
    while raw.len() < available {
        let at = input.wrapping_add(raw.len());
        let page_units = (4096 - (at as usize & 4095)) / width;
        let mut chunk = page_units.max(1).min(available - raw.len());
        if memory::inaccessible(at as usize, chunk * width, false).is_some() {
            return Err(err::ERROR_NOACCESS);
        }
        // A guest heap block can end before its containing page does. Probe
        // the original allocation once, only after checking the mapping.
        if raw.is_empty() {
            if let Some(bytes) = crate::heap::size(input.cast_mut().cast()) {
                available = available.min(bytes / width);
                chunk = chunk.min(available);
            }
        }
        for i in 0..chunk {
            let unit = at.add(i).read_unaligned();
            if unit == T::default() {
                return Ok(raw);
            }
            raw.push(unit);
        }
    }
    if available < limit {
        return Err(err::ERROR_NOACCESS);
    }
    Ok(raw)
}

pub(crate) fn accessible<T>(ptr: *const T, count: usize, write: bool) -> bool {
    let Some(bytes) = count.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    !ptr.is_null()
        && memory::inaccessible(ptr as usize, bytes, write).is_none()
        && unsafe { crate::heap::size(ptr.cast_mut().cast()) }.is_none_or(|size| size >= bytes)
}

pub(super) fn readable<T>(input: *const T, count: usize) -> bool {
    accessible(input, count, false)
}

pub(super) fn writable<T>(out: *mut T, count: usize) -> bool {
    accessible(out, count, true)
}

// Fail before looking up a replacement-character spelling in the VFS. This
// matters especially for the APIs that can create or remove a filesystem item.
pub(super) unsafe fn path_w(src: LPCWSTR) -> Result<String, u32> {
    let units = checked_units(src, MAX_PATH_CHARS)?;
    if units.len() == MAX_PATH_CHARS {
        return Err(ERROR_FILENAME_EXCED_RANGE);
    }
    String::from_utf16(&units).map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)
}

unsafe fn path_a(src: LPCSTR) -> Result<String, u32> {
    let bytes = checked_units(src, MAX_PATH_CHARS)?;
    if bytes.len() == MAX_PATH_CHARS {
        return Err(ERROR_FILENAME_EXCED_RANGE);
    }
    // The runtime's ANSI codepage is CP_UTF8.
    String::from_utf8(bytes).map_err(|_| err::ERROR_NO_UNICODE_TRANSLATION)
}

fn fail(code: u32) -> BOOL {
    set_last_error(code);
    FALSE
}

/// The Win32 buffer writers leave the destination untouched on a size
/// query or short buffer. Check access for the actual result, even when
/// the caller supplies a larger capacity across a page boundary.
unsafe fn write_path<T>(
    value: &str,
    dst: *mut T,
    capacity: usize,
    write: unsafe fn(&str, *mut T, usize) -> (bool, usize),
) -> Result<(), DWORD> {
    let (_, required) = write(value, null_mut(), 0);
    if required > capacity {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    if !writable(dst, required) {
        return Err(err::ERROR_NOACCESS);
    }
    if !write(value, dst, capacity).0 {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    Ok(())
}

unsafe fn qualify_into(src: LPCWSTR, dst: LPWSTR, extensions: Option<DWORD>) -> BOOL {
    let mut path = [0u16; MAX_PATH_CHARS];
    let n = file::GetFullPathNameW(src, MAX_PATH_CHARS as u32, path.as_mut_ptr(), null_mut());
    if n == 0 {
        return FALSE;
    }
    if n as usize >= MAX_PATH_CHARS {
        return fail(ERROR_FILENAME_EXCED_RANGE);
    }
    // Keep the qualified name even when verification finds no existing file.
    let found = match extensions {
        Some(mask) => shlwapi::PathFileExistsDefExtW(path.as_mut_ptr(), mask) != FALSE,
        None => true,
    };
    let Some(len) = path.iter().position(|&c| c == 0) else {
        return fail(ERROR_FILENAME_EXCED_RANGE);
    };
    if !writable(dst, len + 1) {
        return fail(err::ERROR_NOACCESS);
    }
    write_u16_z(dst, &path[..len], MAX_PATH_CHARS);
    if !found {
        return fail(err::ERROR_FILE_NOT_FOUND);
    }
    TRUE
}

/// Microsoft SDK ShlObj.h declares ordinal 49 as a void, in-place operation.
/// Use the same lexical full-path conversion as PathResolve without searching.
pub unsafe extern "win64" fn PathQualify(path: LPWSTR) {
    match path_w(path) {
        Ok(name) => {
            qualify_into(to_wide_z(&name).as_ptr(), path, None);
        }
        Err(code) => set_last_error(code),
    }
}

/// NT's undecorated path APIs use WCHAR buffers. A bare name is searched
/// only with PRF_VERIFYEXISTS. A path containing a directory is made absolute
/// even when a subsequent existence check fails.
pub unsafe extern "win64" fn PathResolve(path: LPWSTR, dirs: *const LPCWSTR, flags: u32) -> BOOL {
    let name = match path_w(path) {
        Ok(name) => name,
        Err(code) => return fail(code),
    };
    let verify = flags & PRF_VERIFYEXISTS != 0;
    // Wine checks .pif/.com/.exe/.bat even without PRF_TRYPROGRAMEXTENSIONS.
    // PRF_DONTFINDLNK suppresses both .lnk and .cmd.
    let which = if flags & PRF_DONTFINDLNK != 0 {
        0x0f
    } else {
        0xbf
    };
    let file_spec = !name.contains(['\\', ':']);
    let mut candidate = [0u16; MAX_PATH_CHARS];
    if file_spec {
        if !verify || name.is_empty() {
            return fail(err::ERROR_FILE_NOT_FOUND);
        }
        // Trim a trailing dot in a DOS file name before extension lookup.
        // Do not turn a "." or ".." directory into a path search.
        let file = name.trim_end_matches(['.', ' ']);
        if file.is_empty() {
            return fail(err::ERROR_FILE_NOT_FOUND);
        }
        write_wide_buf(file, candidate.as_mut_ptr(), MAX_PATH_CHARS);
        if shlwapi::PathFindOnPathExW(candidate.as_mut_ptr(), dirs, which) == FALSE {
            return fail(err::ERROR_FILE_NOT_FOUND);
        }
    } else {
        write_wide_buf(&name, candidate.as_mut_ptr(), MAX_PATH_CHARS);
    }
    qualify_into(
        candidate.as_ptr(),
        path,
        (!file_spec && verify).then_some(which),
    )
}

pub unsafe extern "win64" fn PathGetShortPath(path: LPWSTR) {
    let input = match path_w(path) {
        Ok(name) => to_wide_z(&name),
        Err(code) => {
            set_last_error(code);
            return;
        }
    };
    let mut short = [0u16; MAX_PATH_CHARS];
    // The VFS validates existence even on volumes without short aliases.
    // A required length exceeding our buffer is not a successful conversion.
    let n =
        file::GetShortPathNameW(input.as_ptr(), short.as_mut_ptr(), MAX_PATH_CHARS as u32) as usize;
    if n != 0 && n < MAX_PATH_CHARS {
        if writable(path, n + 1) {
            write_u16_z(path, &short[..n], MAX_PATH_CHARS);
        } else {
            set_last_error(err::ERROR_NOACCESS);
        }
    }
}

fn needs_quotes(c: u16) -> bool {
    matches!(c, 0x20 | 0x22 | 0x2c | 0x3b | 0x5e) // space, double quote, comma, semicolon, caret
}

pub unsafe extern "win64" fn CheckEscapesW(text: LPWSTR, cap: DWORD) -> DWORD {
    let Ok(units) = checked_units(text, cap as usize) else {
        return 0;
    };
    let len = units.len();
    // Include the NUL in the capacity check, even when the quoted characters
    // alone would exactly fill the caller's buffer.
    if len + 3 <= cap as usize && units.iter().copied().any(needs_quotes) {
        if !writable(text, len + 3) {
            return 0;
        }
        text.write_unaligned(b'"' as u16);
        text.add(1)
            .cast::<u8>()
            .copy_from_nonoverlapping(units.as_ptr().cast(), len * 2);
        text.add(len + 1).write_unaligned(b'"' as u16);
        text.add(len + 2).write_unaligned(0);
        return (len + 2) as DWORD;
    }
    len as DWORD
}

pub unsafe extern "win64" fn CheckEscapesA(text: LPSTR, cap: DWORD) -> DWORD {
    let Ok(bytes) = checked_units(text, cap as usize) else {
        return 0;
    };
    let len = bytes.len();
    // Wine returns the length in UTF-16 units via CheckEscapesW. The A buffer's
    // actual bound is in bytes, which can differ under the runtime's UTF-8 ACP.
    let wide_len = String::from_utf8_lossy(&bytes).encode_utf16().count() as DWORD;
    if len + 3 <= cap as usize && bytes.iter().any(|&byte| needs_quotes(byte as u16)) {
        if !writable(text, len + 3) {
            return 0;
        }
        text.write(b'"');
        text.add(1).copy_from_nonoverlapping(bytes.as_ptr(), len);
        text.add(len + 1).write(b'"');
        text.add(len + 2).write(0);
        return wide_len + 2;
    }
    wide_len
}

// Query only the in-process WNet mappings. A size probe distinguishes an
// active mapping from an unknown drive without contacting a share. Keep the
// probe's WN_MORE_DATA / WN_NOT_CONNECTED out of the guest's LastError.
unsafe fn drive_type(index: i32) -> i32 {
    if !(0..26).contains(&index) {
        return DRIVE_NO_ROOT_DIR;
    }
    let letter = u16::from(b'A') + index as u16;
    let local = [letter, b':' as u16, 0];
    let mut count = 0;
    let saved = last_error();
    let status = mpr::WNetGetConnectionW(local.as_ptr(), null_mut(), &mut count);
    set_last_error(saved);
    if status == mpr::WN_MORE_DATA && count > 1 {
        return DRIVE_REMOTE;
    }
    if file::GetLogicalDrives() & (1u32 << index) == 0 {
        return DRIVE_NO_ROOT_DIR;
    }
    let root = [letter, b':' as u16, b'\\' as u16, 0];
    file::GetDriveTypeW(root.as_ptr()) as i32
}

/// ShlObj.h DriveType uses the same zero-based drive number as RealDriveType.
pub unsafe extern "win64" fn DriveType(drive: i32) -> i32 {
    drive_type(drive)
}

pub unsafe extern "win64" fn IsNetDrive(drive: i32) -> i32 {
    (drive_type(drive) == DRIVE_REMOTE) as i32
}

pub unsafe extern "win64" fn RealDriveType(drive: i32, _query_net: BOOL) -> i32 {
    drive_type(drive)
}

const VALIDATEUNC_CONNECT: u32 = 1;
const VALIDATEUNC_NOUI: u32 = 2;
const VALIDATEUNC_PRINT: u32 = 4;
const VALIDATEUNC_PERSIST: u32 = 8;

// The in-process WNet table and the VFS are distinct. Return a drive spelling
// only if an active mapping names this share and resolves to the same file.
unsafe fn mapped_drive_path(unc: &str) -> Option<String> {
    let target = crate::path::to_host(unc)?;
    let drives = file::GetLogicalDrives();
    let mut share = [0u16; MAX_PATH_CHARS];
    for index in 0..26 {
        if drives & (1u32 << index) == 0 {
            continue;
        }
        let letter = b'A' + index as u8;
        let local = [letter as u16, b':' as u16, 0];
        let mut count = MAX_PATH_CHARS as u32;
        if mpr::WNetGetConnectionW(local.as_ptr(), share.as_mut_ptr(), &mut count)
            != mpr::WN_SUCCESS
        {
            continue;
        }
        let root = crate::strings::from_wide(share.as_ptr());
        let root = root.trim_end_matches('\\');
        if !unc
            .get(..root.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(root))
        {
            continue;
        }
        let rest = &unc[root.len()..];
        if !rest.is_empty() && !rest.starts_with('\\') {
            continue;
        }
        let local = format!("{}:\\{}", letter as char, rest.trim_start_matches('\\'));
        if crate::path::to_host(&local).as_ref() == Some(&target) {
            return Some(local);
        }
    }
    None
}

/// Validate only existing, explicitly mounted UNC paths. No provider login,
/// print connection, persistent mapping, or interactive UI is synthesized.
pub unsafe extern "win64" fn SHValidateUNC(_owner: HWND, path: LPWSTR, flags: UINT) -> BOOL {
    if flags & !(VALIDATEUNC_CONNECT | VALIDATEUNC_NOUI | VALIDATEUNC_PRINT | VALIDATEUNC_PERSIST)
        != 0
    {
        return fail(err::ERROR_INVALID_FLAGS);
    }
    if flags & (VALIDATEUNC_PRINT | VALIDATEUNC_PERSIST) != 0 {
        log::warn!(
            "SHValidateUNC cannot create printer or persistent connections (flags {flags:#x})"
        );
        return fail(err::ERROR_NOT_SUPPORTED);
    }
    let name = match path_w(path) {
        Ok(name) => name,
        Err(code) => return fail(code),
    };
    let normalized = crate::path::normalize(&name);
    if !crate::path::is_unc_path(&name)
        || normalized
            .strip_prefix(r"\\")
            .and_then(crate::path::unc_parts)
            .is_none()
        || normalized.contains(['*', '?'])
    {
        return fail(err::ERROR_INVALID_NAME);
    }
    let saved = last_error();
    if file::GetFileAttributesW(to_wide_z(&normalized).as_ptr()) == file::INVALID_FILE_ATTRIBUTES {
        return FALSE;
    }
    if flags & VALIDATEUNC_CONNECT != 0 {
        let Some(local) = mapped_drive_path(&normalized) else {
            log::warn!("SHValidateUNC CONNECT requires an existing guest drive mapping");
            return fail(err::ERROR_NOT_SUPPORTED);
        };
        if let Err(code) = write_path(
            &local,
            path,
            name.encode_utf16().count() + 1,
            write_wide_buf,
        ) {
            return fail(code);
        }
    }
    set_last_error(saved);
    TRUE
}

fn directory_error(code: DWORD) -> DWORD {
    set_last_error(code);
    code
}

unsafe fn change_dir(path: Result<String, u32>) -> DWORD {
    let dir = match path {
        Ok(dir) if !dir.is_empty() => dir,
        Ok(_) => return directory_error(err::ERROR_PATH_NOT_FOUND),
        Err(code) => return directory_error(code),
    };
    if file::SetCurrentDirectoryW(to_wide_z(&dir).as_ptr()) != FALSE {
        err::ERROR_SUCCESS
    } else {
        last_error()
    }
}

pub unsafe extern "win64" fn SheChangeDirA(path: LPSTR) -> DWORD {
    change_dir(path_a(path))
}

pub unsafe extern "win64" fn SheChangeDirW(path: LPWSTR) -> DWORD {
    change_dir(path_w(path))
}

/// Extended directory change helper (`SHELL32.SheChangeDirExA/W`, ABI from
/// Wine `shell32.spec` and ReactOS `dll/win32/shell32/stubs.cpp`). Changes the
/// process current directory across local or mounted guest VFS directories.
pub unsafe extern "win64" fn SheChangeDirExA(path: LPSTR) -> DWORD {
    change_dir(path_a(path))
}

pub unsafe extern "win64" fn SheChangeDirExW(path: LPWSTR) -> DWORD {
    change_dir(path_w(path))
}

// SheGetDir uses 0 for the current drive and 1 for A:. Resolving "X:" in
// the VFS follows its per-drive policy without temporarily changing process
// state while another thread may be resolving a relative path.
unsafe fn drive_directory(drive: DWORD) -> Result<String, DWORD> {
    if drive == 0 {
        return Ok(crate::path::cwd());
    }
    if drive > 26 || file::GetLogicalDrives() & (1 << (drive - 1)) == 0 {
        return Err(ERROR_INVALID_DRIVE);
    }
    let letter = (b'A' + (drive - 1) as u8) as char;
    Ok(crate::path::absolute(&format!("{letter}:")))
}

pub unsafe extern "win64" fn SheGetDirA(drive: DWORD, buffer: LPSTR) -> DWORD {
    if buffer.is_null() {
        return directory_error(err::ERROR_INVALID_PARAMETER);
    }
    match drive_directory(drive)
        .and_then(|dir| write_path(&dir, buffer, MAX_PATH_CHARS, write_ansi_buf))
    {
        Ok(()) => err::ERROR_SUCCESS,
        Err(code) => directory_error(code),
    }
}

pub unsafe extern "win64" fn SheGetDirW(drive: DWORD, buffer: LPWSTR) -> DWORD {
    if buffer.is_null() {
        return directory_error(err::ERROR_INVALID_PARAMETER);
    }
    match drive_directory(drive)
        .and_then(|dir| write_path(&dir, buffer, MAX_PATH_CHARS, write_wide_buf))
    {
        Ok(()) => err::ERROR_SUCCESS,
        Err(code) => directory_error(code),
    }
}

// Microsoft "Naming Files, Paths, and Namespaces". Avoid creating or
// removing a literal host entry for a DOS device, stream or trailing dot.
// Windows also recognizes the ISO-8859-1 superscript port digits.
pub(super) fn local_component(part: &str) -> bool {
    if part.is_empty()
        || part.ends_with([' ', '.'])
        || part.contains([':', '"', '<', '>', '|', '?', '*', '\\', '/'])
        || part.chars().any(|ch| ch < ' ')
    {
        return false;
    }
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if matches!(stem.as_str(), "AUX" | "PRN") || crate::path::device_name(&stem).is_some() {
        return false;
    }
    let port = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    !port.is_some_and(|digit| {
        matches!(digit.as_bytes(), [b'1'..=b'9']) || matches!(digit, "¹" | "²" | "³")
    })
}

// Input is a normalized, absolute guest name. Network shares use the
// configured provider's rules for DOS names such as NUL.
pub(super) fn valid_mutation_path(name: &str) -> bool {
    if crate::path::is_unc_path(name) {
        return true;
    }
    matches!(name.as_bytes(), [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic())
        && name[3..]
            .split('\\')
            .filter(|s| !s.is_empty())
            .all(local_component)
}

// Match the longest Windows prefix before probing the filesystem. A drive
// exposing the host's entire filesystem is not a shell folder, command or
// mutation target. A more specific, explicitly configured mount is distinct.
pub(super) fn local_mount(name: &str) -> Result<(String, std::path::PathBuf), DWORD> {
    let upper = name.to_ascii_uppercase();
    let (prefix, root) = crate::path::list_mounts()
        .into_iter()
        .find_map(|(prefix, root)| {
            let rest = upper.strip_prefix(&prefix.to_ascii_uppercase())?;
            (rest.is_empty() || rest.starts_with('\\')).then_some((prefix, root))
        })
        .ok_or(err::ERROR_PATH_NOT_FOUND)?;
    if !root.is_absolute()
        || root.parent().is_none()
        || !root.symlink_metadata().is_ok_and(|m| m.is_dir())
        || !root.canonicalize().is_ok_and(|p| p.parent().is_some())
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok((prefix, root))
}

// Require an existing directory under the selected mount, without traversing
// symlink components. This is a preflight. The kernel file operation still
// enforces write protection, sharing and the requested creation mode.
pub(in crate::misc) fn checked_host(name: &str, output: bool) -> Result<std::path::PathBuf, DWORD> {
    if output && !valid_mutation_path(name) {
        return Err(err::ERROR_INVALID_NAME);
    }
    let (_, mount) = local_mount(name)?;
    let host = file::host_path(name)?;
    let local = host
        .strip_prefix(&mount)
        .map_err(|_| err::ERROR_ACCESS_DENIED)?;
    if let Some(parent) = local.parent() {
        let mut dir = mount;
        for component in parent.components() {
            dir.push(component);
            let meta = dir.symlink_metadata().map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => err::ERROR_PATH_NOT_FOUND,
                _ => err::ERROR_ACCESS_DENIED,
            })?;
            if !meta.is_dir() {
                return Err(err::ERROR_ACCESS_DENIED);
            }
        }
    }
    if crate::path::is_host_private_keystore_path(&host)
        || (output && crate::path::is_protected_host_open_for_write(&host))
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(host)
}

enum FileOperation {
    CreateDirectory(LPVOID),
    RemoveDirectory,
    DeleteFile,
}

unsafe fn file_operation(path: LPCWSTR, op: FileOperation) -> BOOL {
    const SHCNE_DELETE: i32 = 4;
    const SHCNE_MKDIR: i32 = 8;
    const SHCNE_RMDIR: i32 = 16;
    const SHCNF_PATHW: u32 = 5;
    let name = match path_w(path) {
        Ok(name) if !name.is_empty() => name,
        Ok(_) => return fail(err::ERROR_FILE_NOT_FOUND),
        Err(code) => return fail(code),
    };
    if let FileOperation::CreateDirectory(security) = op {
        // A Win64 SECURITY_ATTRIBUTES has an aligned pointer at offset 8.
        // The VFS cannot apply an explicit security descriptor.
        if !security.is_null() {
            if !readable(security.cast::<u8>(), 24) {
                return fail(err::ERROR_NOACCESS);
            }
            let raw = security.cast::<u8>();
            if raw.cast::<u32>().read_unaligned() < 24 {
                return fail(err::ERROR_INVALID_PARAMETER);
            }
            if !raw.add(8).cast::<LPVOID>().read_unaligned().is_null() {
                log::warn!("Win32CreateDirectory cannot apply an explicit security descriptor");
                return fail(err::ERROR_NOT_SUPPORTED);
            }
        }
    }
    let name = crate::path::absolute(&name);
    if name.encode_utf16().count() >= MAX_PATH_CHARS {
        return fail(ERROR_FILENAME_EXCED_RANGE);
    }
    let create = matches!(op, FileOperation::CreateDirectory(_));
    if !create && !valid_mutation_path(&name) {
        return fail(err::ERROR_INVALID_NAME);
    }
    if let Err(code) = checked_host(&name, create) {
        return fail(code);
    }
    let wide = to_wide_z(&name);
    let ptr = wide.as_ptr();
    let (ok, event) = match op {
        FileOperation::CreateDirectory(security) => {
            (file::CreateDirectoryW(ptr, security), SHCNE_MKDIR)
        }
        FileOperation::RemoveDirectory => {
            // The runtime's RemoveDirectoryW tolerates a missing path during
            // cleanup. A shell removal must fail and never notify in that case.
            let attrs = file::GetFileAttributesW(ptr);
            if attrs == file::INVALID_FILE_ATTRIBUTES {
                return FALSE;
            }
            if attrs & file::FILE_ATTRIBUTE_DIRECTORY == 0 {
                return fail(ERROR_DIRECTORY);
            }
            let dir = name.trim_end_matches('\\');
            if crate::path::list_mounts()
                .iter()
                .any(|(prefix, _)| dir.eq_ignore_ascii_case(prefix))
                || dir.eq_ignore_ascii_case(crate::path::cwd().trim_end_matches('\\'))
            {
                return fail(err::ERROR_ACCESS_DENIED);
            }
            (file::RemoveDirectoryW(ptr), SHCNE_RMDIR)
        }
        // POSIX unlink already handles a read-only file without altering the
        // inode's permissions. Do not chmod on a denied or protected deletion.
        FileOperation::DeleteFile => (file::DeleteFileW(ptr), SHCNE_DELETE),
    };
    if ok == FALSE {
        return FALSE;
    }
    let saved = last_error();
    if !create || !crate::misc::shcore::IsNotifySuspended() {
        super::SHChangeNotify(event, SHCNF_PATHW, ptr.cast(), null());
    }
    set_last_error(saved);
    TRUE
}

pub(in crate::misc) unsafe extern "win64" fn Win32CreateDirectory(path: LPCWSTR, security: LPVOID) -> BOOL {
    file_operation(path, FileOperation::CreateDirectory(security))
}

pub(super) unsafe extern "win64" fn Win32RemoveDirectory(path: LPCWSTR) -> BOOL {
    file_operation(path, FileOperation::RemoveDirectory)
}

pub unsafe extern "win64" fn Win32DeleteFile(path: LPCWSTR) -> BOOL {
    file_operation(path, FileOperation::DeleteFile)
}

const SHPPFW_DIRCREATE: DWORD = 1;
const SHPPFW_ASKDIRCREATE: DWORD = 2;
const SHPPFW_IGNOREFILENAME: DWORD = 4;
const SHPPFW_NOWRITECHECK: DWORD = 8;
const SHPPFW_MEDIACHECKONLY: DWORD = 16;

unsafe fn prepare_for_write(path: Result<String, DWORD>, flags: DWORD) -> HRESULT {
    let mut dir = match path {
        Ok(dir) => dir.replace('/', "\\"),
        Err(code) => return hresult_from_win32(code),
    };
    // SHPPFW_MEDIACHECKONLY suppresses UI. NOWRITECHECK is reserved.
    // SHPathPrepareForWrite confirms availability, not write permissions.
    if flags
        & !(SHPPFW_DIRCREATE
            | SHPPFW_ASKDIRCREATE
            | SHPPFW_IGNOREFILENAME
            | SHPPFW_NOWRITECHECK
            | SHPPFW_MEDIACHECKONLY)
        != 0
    {
        return hresult_from_win32(err::ERROR_INVALID_FLAGS);
    }
    if flags & SHPPFW_DIRCREATE != 0 && flags & SHPPFW_ASKDIRCREATE != 0 {
        return E_INVALIDARG;
    }
    if flags & SHPPFW_IGNOREFILENAME != 0 {
        let Some(slash) = dir.rfind('\\') else {
            return hresult_from_win32(err::ERROR_PATH_NOT_FOUND);
        };
        // Keep the final separator so "X:\file" checks the drive root, not
        // the last directory on drive X. A trailing slash denotes a directory.
        dir.truncate(slash + 1);
    }
    if dir.is_empty() {
        return hresult_from_win32(err::ERROR_PATH_NOT_FOUND);
    }
    let wide = to_wide_z(&dir);
    let mut attrs = file::GetFileAttributesW(wide.as_ptr());
    if attrs == file::INVALID_FILE_ATTRIBUTES {
        let code = last_error();
        if !matches!(code, err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND) {
            return hresult_from_win32(code);
        }
        if flags & (SHPPFW_DIRCREATE | SHPPFW_ASKDIRCREATE) == 0
            || super::PathIsRelativeW(wide.as_ptr()) != FALSE
        {
            return hresult_from_win32(err::ERROR_PATH_NOT_FOUND);
        }
        // No user confirmation UI here. Never turn a prompt request into
        // an unconditional filesystem mutation.
        if flags & SHPPFW_ASKDIRCREATE != 0 {
            log::warn!("SHPathPrepareForWrite cannot display a directory creation prompt");
            return hresult_from_win32(err::ERROR_NOT_SUPPORTED);
        }
        if let Err(hr) = super::wine_redirect::prepare_directory(&dir) {
            return hr;
        }
        attrs = file::GetFileAttributesW(wide.as_ptr());
        if attrs == file::INVALID_FILE_ATTRIBUTES {
            let code = last_error();
            return hresult_from_win32(if code == err::ERROR_FILE_NOT_FOUND {
                err::ERROR_PATH_NOT_FOUND
            } else {
                code
            });
        }
    }
    if attrs & file::FILE_ATTRIBUTE_DIRECTORY == 0 {
        return hresult_from_win32(ERROR_DIRECTORY);
    }
    S_OK
}

pub unsafe extern "win64" fn SHPathPrepareForWriteA(
    _hwnd: HWND,
    _modeless: LPVOID,
    path: LPCSTR,
    flags: DWORD,
) -> HRESULT {
    prepare_for_write(path_a(path), flags)
}

pub unsafe extern "win64" fn SHPathPrepareForWriteW(
    _hwnd: HWND,
    _modeless: LPVOID,
    path: LPCWSTR,
    flags: DWORD,
) -> HRESULT {
    prepare_for_write(path_w(path), flags)
}

// Bit positions from the Microsoft WinSDK shellapi.h and Wine shellapi.h.
// The Learn page interchanges the PREFIXNAME and NOUNIQUE numeric labels.
const SHGNLI_PIDL: u32 = 1;
const SHGNLI_PREFIXNAME: u32 = 2;
const SHGNLI_NOUNIQUE: u32 = 4;
const SHGNLI_NOLNK: u32 = 8;
const SHGNLI_NOLOCNAME: u32 = 16;
const SHGNLI_USEURLEXT: u32 = 32;

// pfMustCopy depends on the target, even if its localized display name
// hides the real extension or gives an ordinary file a ".lnk" suffix.
fn shortcut_stem<'a>(source: &str, label: &'a str, attributes: DWORD) -> (&'a str, bool) {
    let shortcut = attributes & file::FILE_ATTRIBUTE_DIRECTORY == 0
        && source
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("lnk"));
    if shortcut {
        if let Some((stem, ext)) = label.rsplit_once('.') {
            if ext.eq_ignore_ascii_case("lnk") {
                return (stem, true);
            }
        }
    }
    (label, shortcut)
}

unsafe fn link_name(
    target: LPCWSTR,
    directory: LPCWSTR,
    result: LPWSTR,
    must_copy: *mut BOOL,
    flags: u32,
) -> Result<(), u32> {
    if must_copy.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !writable(must_copy, 1) {
        return Err(err::ERROR_NOACCESS);
    }
    must_copy.write_unaligned(FALSE);
    if result.is_null() || directory.is_null() || target.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if flags
        & !(SHGNLI_PIDL
            | SHGNLI_PREFIXNAME
            | SHGNLI_NOUNIQUE
            | SHGNLI_NOLNK
            | SHGNLI_NOLOCNAME
            | SHGNLI_USEURLEXT)
        != 0
    {
        return Err(err::ERROR_INVALID_FLAGS);
    }
    let mut resolved = [0u16; MAX_PATH_CHARS];
    let target = if flags & SHGNLI_PIDL != 0 {
        if super::SHGetPathFromIDListW(target.cast(), resolved.as_mut_ptr()) == FALSE {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        resolved.as_ptr()
    } else {
        target
    };
    let source = path_w(target)?;
    let dir = path_w(directory)?;
    if source.is_empty() || dir.is_empty() {
        return Err(err::ERROR_INVALID_NAME);
    }
    let attributes = file::GetFileAttributesW(target);
    if attributes == file::INVALID_FILE_ATTRIBUTES {
        return Err(last_error());
    }
    let display_name;
    let base = if flags & SHGNLI_NOLOCNAME != 0 {
        source
            .trim_end_matches(['\\', '/'])
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or_default()
    } else {
        display_name = super::wine_folders::localized_display_name(&source)
            .filter(|s| !s.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']))
            .unwrap_or_else(|| super::display_name_for_win_path(&source));
        display_name.as_str()
    };
    if base.is_empty() || base.contains(':') || matches!(base, "." | "..") {
        return Err(err::ERROR_INVALID_NAME);
    }
    let (stem, shortcut) = shortcut_stem(&source, base, attributes);
    if stem.is_empty() || matches!(stem, "." | "..") {
        return Err(err::ERROR_INVALID_NAME);
    }
    let prefix = if flags & SHGNLI_PREFIXNAME != 0 {
        "Shortcut to "
    } else {
        ""
    };
    let extension = if flags & SHGNLI_NOLNK != 0 {
        ""
    } else if flags & SHGNLI_USEURLEXT != 0 {
        ".url"
    } else {
        ".lnk"
    };
    let name = to_wide_z(&format!("{prefix}{stem}{extension}"));
    let mut candidate = [0u16; MAX_PATH_CHARS];
    let ok = if flags & SHGNLI_NOUNIQUE != 0 {
        !super::PathCombineW(candidate.as_mut_ptr(), directory, name.as_ptr()).is_null()
    } else {
        windows_storage::PathMakeUniqueName(
            candidate.as_mut_ptr(),
            MAX_PATH_CHARS as u32,
            null(),
            name.as_ptr(),
            directory,
        ) != FALSE
    };
    if !ok {
        return Err(ERROR_FILENAME_EXCED_RANGE);
    }
    let len = candidate
        .iter()
        .position(|&c| c == 0)
        .ok_or(ERROR_FILENAME_EXCED_RANGE)?;
    if !writable(result, len + 1) {
        return Err(err::ERROR_NOACCESS);
    }
    write_u16_z(result, &candidate[..len], MAX_PATH_CHARS);
    must_copy.write_unaligned(shortcut as BOOL);
    Ok(())
}

pub unsafe extern "win64" fn SHGetNewLinkInfoW(
    target: LPCWSTR,
    directory: LPCWSTR,
    result: LPWSTR,
    must_copy: *mut BOOL,
    flags: u32,
) -> BOOL {
    match link_name(target, directory, result, must_copy, flags) {
        Ok(()) => TRUE,
        Err(code) => fail(code),
    }
}

pub unsafe extern "win64" fn SHGetNewLinkInfoA(
    target: LPCSTR,
    directory: LPCSTR,
    result: LPSTR,
    must_copy: *mut BOOL,
    flags: u32,
) -> BOOL {
    if must_copy.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !writable(must_copy, 1) {
        return fail(err::ERROR_NOACCESS);
    }
    must_copy.write_unaligned(FALSE);
    if result.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let dir = match path_a(directory) {
        Ok(dir) => to_wide_z(&dir),
        Err(code) => return fail(code),
    };
    // With SHGNLI_PIDL the first argument is an ID list, even for the A entry.
    let wide;
    let target = if flags & SHGNLI_PIDL != 0 {
        target.cast::<u16>()
    } else {
        wide = match path_a(target) {
            Ok(name) => to_wide_z(&name),
            Err(code) => return fail(code),
        };
        wide.as_ptr()
    };
    let mut name = [0u16; MAX_PATH_CHARS];
    let mut copy = FALSE;
    if let Err(code) = link_name(target, dir.as_ptr(), name.as_mut_ptr(), &mut copy, flags) {
        return fail(code);
    }
    let name = crate::strings::from_wide(name.as_ptr());
    match write_path(&name, result, MAX_PATH_CHARS, write_ansi_buf) {
        Ok(()) => {}
        Err(err::ERROR_INSUFFICIENT_BUFFER) => return fail(ERROR_FILENAME_EXCED_RANGE),
        Err(code) => return fail(code),
    }
    must_copy.write_unaligned(copy);
    TRUE
}

/// Read a string value from the guest registry. RegGetValue expands
/// REG_EXPAND_SZ before checking RRF_RT_REG_SZ. Check both lengths since a
/// value may be replaced between the size query and the read.
pub(crate) fn registry_string(root: HANDLE, key: &str, name: Option<&str>) -> Option<String> {
    const RRF_RT_REG_SZ: u32 = 2;
    if key.contains('\0') || name.is_some_and(|s| s.contains('\0')) {
        return None;
    }
    let key = to_wide_z(key);
    let name = name.map(to_wide_z);
    let query = |buf: *mut u16, bytes: &mut u32| unsafe {
        crate::advapi32::RegGetValueW(
            root,
            key.as_ptr(),
            name.as_ref().map_or(null(), |s| s.as_ptr()),
            RRF_RT_REG_SZ,
            null_mut(),
            buf.cast(),
            bytes,
        )
    };
    let mut bytes = 0;
    if query(null_mut(), &mut bytes) != 0 || bytes % 2 != 0 || !(2..=65536).contains(&bytes) {
        return None;
    }
    let mut units = vec![0u16; bytes as usize / 2];
    if query(units.as_mut_ptr(), &mut bytes) != 0 || bytes % 2 != 0 {
        return None;
    }
    let units = units.get(..bytes as usize / 2)?;
    let end = units.iter().position(|&u| u == 0)?;
    String::from_utf16(&units[..end]).ok()
}

pub(crate) fn registry_default(root: HANDLE, key: &str) -> Option<String> {
    registry_string(root, key, None)
}

// Direct programs and registry-command images must resolve to ordinary
// in-mount VFS entries. A host can contain a literal DOS device spelling
// such as PRN.exe or a symbolic link with a program extension.
fn association_metadata(path: &str) -> Result<std::fs::Metadata, usize> {
    if !valid_mutation_path(path) {
        return Err(SE_ERR_FNF);
    }
    let denied = err::ERROR_ACCESS_DENIED as usize;
    let host = checked_host(path, false).map_err(|code| {
        if code == err::ERROR_ACCESS_DENIED {
            denied
        } else {
            SE_ERR_FNF
        }
    })?;
    match host.symlink_metadata() {
        Ok(meta) if meta.is_file() || meta.is_dir() => Ok(meta),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(SE_ERR_FNF),
        _ => Err(denied),
    }
}

// The command-template contract is stricter than the legacy PathProcessCommand
// search. The executable must be independent of the caller's PATH, cwd, and
// process directory. Only fixed virtual shell folders can supply its prefix.
// Substitution tokens in the arguments are deliberately preserved verbatim.
fn system_image(name: &str) -> Option<String> {
    use crate::kernel32::sysinfo::{SYSTEM16_DIR, SYSTEM_DIR, WINDOWS_DIR};

    if name.is_empty() || name.contains(['"', '*', '?', '|', '<', '>', '\r', '\n', '\t']) {
        return None;
    }
    let mut path = name.replace('/', "\\");
    if let Some(variable) = path.strip_prefix('%') {
        let (key, tail) = variable.split_once('%')?;
        if !tail.starts_with('\\') {
            return None;
        }
        let folder = match key.to_ascii_lowercase().as_str() {
            "systemroot" | "windir" => WINDOWS_DIR.to_owned(),
            "systemdrive" => WINDOWS_DIR[..2].to_owned(),
            "programfiles" | "programw6432" => super::csidl_path(0x26)?,
            "programfiles(x86)" => super::csidl_path(0x2a)?,
            "commonprogramfiles" | "commonprogramw6432" => super::csidl_path(0x2b)?,
            "commonprogramfiles(x86)" => super::csidl_path(0x2c)?,
            _ => return None,
        };
        path = format!("{folder}{tail}");
    }
    if path.contains('%') {
        return None;
    }
    let base = path.rsplit('\\').next()?;
    if base.is_empty() || matches!(base, "." | "..") {
        return None;
    }
    // Only resolve Win32 application names. A file association, a directory,
    // or a script requiring an interpreter is not itself a verified image.
    if let Some((_, ext)) = base.rsplit_once('.') {
        if !ext.eq_ignore_ascii_case("exe") && !ext.eq_ignore_ascii_case("com") {
            return None;
        }
    } else {
        path.push_str(".exe");
    }
    let verify = |path: &str| {
        let path = crate::path::normalize(path);
        if path.encode_utf16().count() >= MAX_PATH_CHARS {
            return None;
        }
        association_metadata(&path).ok()?.is_file().then_some(path)
    };
    if !path.contains(['\\', ':']) {
        return [SYSTEM_DIR, SYSTEM16_DIR, WINDOWS_DIR]
            .into_iter()
            .find_map(|dir| verify(&format!(r"{dir}\{path}")));
    }
    let bytes = path.as_bytes();
    let rooted = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1..3] == *b":\\"
        && !path[2..].contains(':');
    if !rooted {
        return None;
    }
    verify(&path)
}

fn system_parts(template: &str) -> Result<(String, &str), HRESULT> {
    let template = template.trim_start_matches([' ', '\t']);
    if template.is_empty() || template.contains(['\r', '\n']) {
        return Err(E_INVALIDARG);
    }
    let missing = hresult_from_win32(err::ERROR_FILE_NOT_FOUND);
    let (image, rest) = if let Some(quoted) = template.strip_prefix('"') {
        let (name, rest) = quoted.split_once('"').ok_or(E_INVALIDARG)?;
        if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
            return Err(E_INVALIDARG);
        }
        (system_image(name).ok_or(missing)?, rest)
    } else {
        // Never select between two different programs based on how an
        // unquoted path containing spaces happens to split.
        let mut found = None;
        for end in template
            .match_indices([' ', '\t'])
            .map(|(i, _)| i)
            .chain(std::iter::once(template.len()))
        {
            let name = &template[..end];
            if name.contains('"') || name.encode_utf16().count() >= MAX_PATH_CHARS {
                break;
            }
            if name.ends_with([' ', '\t']) {
                continue;
            }
            if let Some(image) = system_image(name) {
                if found.is_some() {
                    return Err(E_INVALIDARG);
                }
                found = Some((image, &template[end..]));
            }
        }
        found.ok_or(missing)?
    };
    Ok((image, rest.strip_prefix([' ', '\t']).unwrap_or(rest)))
}

/// Parse and validate a system command template without launching a process.
/// Each requested output has separate CoTaskMem ownership.
pub unsafe extern "win64" fn SHEvaluateSystemCommandTemplate(
    template: LPCWSTR,
    application: *mut LPWSTR,
    command_line: *mut LPWSTR,
    parameters: *mut LPWSTR,
) -> HRESULT {
    let input = checked_units(template, COMMAND_LIMIT);
    let outputs = [application, command_line, parameters];
    for (i, &out) in outputs.iter().enumerate() {
        if out.is_null() {
            continue;
        }
        if !writable(out, 1) {
            return E_POINTER;
        }
        if outputs[..i].iter().any(|&other| {
            !other.is_null()
                && (out as usize).abs_diff(other as usize) < std::mem::size_of::<LPWSTR>()
        }) {
            return E_INVALIDARG;
        }
    }
    for out in outputs {
        if !out.is_null() {
            out.write_unaligned(null_mut());
        }
    }
    if application.is_null() || template.is_null() {
        return E_INVALIDARG;
    }
    let units = match input {
        Ok(units) => units,
        Err(code) => return hresult_from_win32(code),
    };
    if units.len() == COMMAND_LIMIT {
        return hresult_from_win32(ERROR_FILENAME_EXCED_RANGE);
    }
    let Ok(input) = String::from_utf16(&units) else {
        return hresult_from_win32(err::ERROR_NO_UNICODE_TRANSLATION);
    };
    let (image, args) = match system_parts(&input) {
        Ok(parts) => parts,
        Err(hr) => return hr,
    };
    let mut line = if image.contains(' ') || input.trim_start().starts_with('"') {
        format!("\"{image}\"")
    } else {
        image.clone()
    };
    if !args.is_empty() {
        line.push(' ');
        line.push_str(args);
    }
    if line.encode_utf16().count() >= COMMAND_LIMIT {
        return hresult_from_win32(ERROR_FILENAME_EXCED_RANGE);
    }
    let mut allocated = [null_mut::<u16>(); 3];
    let values = [image.as_str(), line.as_str(), args];
    for (i, &out) in outputs.iter().enumerate() {
        if !out.is_null() {
            allocated[i] = super::alloc_cotask_wide(values[i]);
            if allocated[i].is_null() {
                for ptr in allocated {
                    crate::misc::ole32::CoTaskMemFree(ptr.cast());
                }
                return E_OUTOFMEMORY;
            }
        }
    }
    for (out, ptr) in outputs.into_iter().zip(allocated) {
        if !out.is_null() {
            out.write_unaligned(ptr);
        }
    }
    S_OK
}

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const SE_ERR_FNF: usize = err::ERROR_FILE_NOT_FOUND as usize;
const SE_ERR_PNF: usize = err::ERROR_PATH_NOT_FOUND as usize;

fn app_path(name: &str) -> Option<String> {
    if name.is_empty() || name.contains(['\\', '/', ':', '"']) {
        return None;
    }
    let stem = format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{name}");
    for root in [HKCU, HKLM] {
        let value = registry_default(root, &stem).or_else(|| {
            if name.contains('.') {
                None
            } else {
                registry_default(root, &format!("{stem}.exe"))
            }
        });
        if let Some(value) = value {
            let path = value.trim();
            let path = path
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(path);
            if path.contains(['\\', '/']) {
                if let Some(image) = system_image(path) {
                    return Some(image);
                }
            }
        }
    }
    None
}

unsafe fn profile_string(section: &str, key: &str, default: &str) -> Option<String> {
    let mut out = [0u16; 1024];
    let n = crate::kernel32::profile::GetProfileStringW(
        to_wide_z(section).as_ptr(),
        to_wide_z(key).as_ptr(),
        to_wide_z(default).as_ptr(),
        out.as_mut_ptr(),
        out.len() as u32,
    ) as usize;
    if n == 0 || n >= out.len() - 1 {
        return None;
    }
    String::from_utf16(&out[..n]).ok()
}

// Wine temporarily changes the process directory to perform the search.
// Qualify against the supplied directory directly to avoid disturbing other
// guest threads and to keep the lookup independent of concurrent chdir calls.
unsafe fn find_document(name: &str, directory: &str) -> Result<(String, bool), usize> {
    let directory = if directory.is_empty() {
        crate::path::cwd()
    } else {
        crate::path::absolute(directory)
    };
    let dir = to_wide_z(&directory);
    let mut item = [0u16; MAX_PATH_CHARS];
    if !name.contains(['\\', ':']) {
        let dirs = [dir.as_ptr(), null()];
        if !write_wide_buf(name, item.as_mut_ptr(), MAX_PATH_CHARS).0 {
            return Err(SE_ERR_PNF);
        }
        if shlwapi::PathFindOnPathExW(item.as_mut_ptr(), dirs.as_ptr(), 0xbf) == FALSE
            && shlwapi::PathFindOnPathW(item.as_mut_ptr(), dirs.as_ptr()) == FALSE
        {
            return Err(SE_ERR_FNF);
        }
    } else {
        if super::PathCombineW(item.as_mut_ptr(), dir.as_ptr(), to_wide_z(name).as_ptr()).is_null()
        {
            return Err(SE_ERR_PNF);
        }
        shlwapi::PathFileExistsDefExtW(item.as_mut_ptr(), 0xbf);
    }
    let full = crate::path::absolute(&path_w(item.as_ptr()).map_err(|_| SE_ERR_PNF)?);
    let directory = association_metadata(&full)?.is_dir();
    Ok((full, directory))
}

unsafe fn find_executable(name: &str, directory: &str) -> Result<String, usize> {
    let name = name.replace('/', "\\");
    let name = name.trim_end_matches([' ', '.']);
    if name.is_empty() || name.contains('"') {
        return Err(SE_ERR_FNF);
    }
    if let Some(path) = app_path(name) {
        return Ok(path);
    }
    let (path, folder) = find_document(name, directory)?;
    let command = if folder {
        shlwapi::assoc::open_command("Folder")
    } else {
        let ext = path
            .rsplit('\\')
            .next()
            .and_then(|s| s.rsplit_once('.'))
            .map(|(_, ext)| ext)
            .filter(|ext| !ext.is_empty())
            .ok_or(super::SE_ERR_NOASSOC)?;
        if profile_string("windows", "programs", "exe pif bat cmd com").is_some_and(|s| {
            s.split_ascii_whitespace()
                .any(|e| e.eq_ignore_ascii_case(ext))
        }) {
            return Ok(path);
        }
        let suffix = format!(".{ext}");
        shlwapi::assoc::open_command(&suffix).or_else(|| profile_string("extensions", ext, ""))
    };
    let command = command.ok_or(super::SE_ERR_NOASSOC)?;
    // A self-opening type can place the first file token in the image slot.
    // Other placeholders belong to the arguments, never to the returned path.
    let first = command.split_ascii_whitespace().next().unwrap_or_default();
    if !folder && matches!(first, "%1" | "\"%1\"" | "%L" | "\"%L\"" | "%l" | "\"%l\"") {
        return Ok(path);
    }
    system_parts(&command)
        .map(|(image, _)| image)
        .map_err(|_| super::SE_ERR_NOASSOC)
}

unsafe fn find_result<T: Copy + Default>(
    file: *const T,
    directory: *const T,
    result: *mut T,
    read: unsafe fn(*const T) -> Result<String, u32>,
    write: unsafe fn(&str, *mut T, usize) -> (bool, usize),
) -> HINSTANCE {
    if !writable(result, 1) {
        return SE_ERR_FNF as HINSTANCE;
    }
    let source = read(file);
    let dir = if directory.is_null() {
        Ok(String::new())
    } else {
        read(directory)
    };
    result.write_unaligned(T::default());
    let Ok(name) = source else {
        return SE_ERR_FNF as HINSTANCE;
    };
    let Ok(dir) = dir else {
        return SE_ERR_PNF as HINSTANCE;
    };
    match find_executable(&name, &dir) {
        Ok(path) if write_path(&path, result, MAX_PATH_CHARS, write).is_ok() => {
            33usize as HINSTANCE
        }
        Ok(_) => SE_ERR_PNF as HINSTANCE,
        Err(code) => code as HINSTANCE,
    }
}

pub unsafe extern "win64" fn FindExecutableW(
    file: LPCWSTR,
    directory: LPCWSTR,
    result: LPWSTR,
) -> HINSTANCE {
    find_result(file, directory, result, path_w, write_wide_buf)
}

pub unsafe extern "win64" fn FindExecutableA(
    file: LPCSTR,
    directory: LPCSTR,
    result: LPSTR,
) -> HINSTANCE {
    find_result(file, directory, result, path_a, write_ansi_buf)
}

// shell32.spec marks these entry points -noname. The parent module publishes
// only their ordinal slots. NT dispatch uses UTF-16 for all four.
pub(super) unsafe extern "win64" fn ParseField(
    src: LPCWSTR,
    field: DWORD,
    dst: LPWSTR,
    cap: DWORD,
) -> DWORD {
    const MAX_INF_STRING_LENGTH: usize = 4096;
    if src.is_null() || dst.is_null() || cap == 0 {
        return 0;
    }
    // Read the whole line first because shell clients parse a field in-place.
    let Ok(line) = checked_units(src, MAX_INF_STRING_LENGTH) else {
        return 0;
    };
    if line.is_empty() || line.len() == MAX_INF_STRING_LENGTH {
        return 0;
    }
    let comma = b',' as u16;
    // Setup.inf uses field zero for the optional key before '='. Subsequent
    // fields are 1-based, including empty fields between consecutive commas.
    let key = line
        .iter()
        .take_while(|&&ch| ch != comma)
        .position(|&ch| ch == b'=' as u16);
    let mut value = if field == 0 {
        let Some(end) = key else { return 0 };
        &line[..end]
    } else {
        let first = key.map_or(0, |i| i + 1);
        let Some(value) = line[first..]
            .split(|&ch| ch == comma)
            .nth(field as usize - 1)
        else {
            return 0;
        };
        value
    };
    while matches!(value.first(), Some(9 | 32)) {
        value = &value[1..];
    }
    while matches!(value.last(), Some(9 | 32)) {
        value = &value[..value.len() - 1];
    }
    if value.len() >= cap as usize {
        set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    if !writable(dst, value.len() + 1) {
        set_last_error(err::ERROR_NOACCESS);
        return 0;
    }
    write_u16_z(dst, value, cap as usize);
    1
}

const PPCF_ADDQUOTES: DWORD = 1;
const PPCF_INCLUDEARGS: DWORD = 2;
const PPCF_NODIRECTORIES: DWORD = 0x10;
const PPCF_DONTRESOLVE: DWORD = 0x20;
const PPCF_FORCEQUALIFY: DWORD = 0x40;
const PPCF_LONGESTPOSSIBLE: DWORD = 0x80;

unsafe fn command_path(raw: &str, flags: DWORD) -> Option<String> {
    if raw.is_empty() || raw.contains('"') {
        return None;
    }
    let mut path = [0u16; MAX_PATH_CHARS];
    if !write_wide_buf(raw, path.as_mut_ptr(), MAX_PATH_CHARS).0 {
        return None;
    }
    let resolve = flags & PPCF_DONTRESOLVE == 0;
    let reject_dirs = flags & PPCF_NODIRECTORIES != 0;
    let force = flags & PPCF_FORCEQUALIFY != 0;
    if resolve || reject_dirs {
        let mut attrs = file::GetFileAttributesW(path.as_ptr());
        if resolve && attrs == file::INVALID_FILE_ATTRIBUTES {
            if PathResolve(path.as_mut_ptr(), null(), PRF_VERIFYEXISTS) == FALSE {
                return None;
            }
            attrs = file::GetFileAttributesW(path.as_ptr());
        }
        if attrs != file::INVALID_FILE_ATTRIBUTES
            && reject_dirs
            && attrs & file::FILE_ATTRIBUTE_DIRECTORY != 0
        {
            return None;
        }
    }
    if force || (resolve && super::PathIsRelativeW(path.as_ptr()) != FALSE) {
        let source = path;
        if qualify_into(source.as_ptr(), path.as_mut_ptr(), None) == FALSE {
            return None;
        }
    }
    Some(crate::strings::from_wide(path.as_ptr()))
}

unsafe fn command_parts(input: &str, flags: DWORD) -> Option<(String, &str)> {
    let input = input.trim_start_matches([' ', '\t']);
    if let Some(quoted) = input.strip_prefix('"') {
        let (name, args) = quoted.split_once('"')?;
        return Some((command_path(name, flags)?, args));
    }
    // An unquoted executable may include spaces. Probe prefixes from left
    // to right and retain the last valid one only when explicitly requested.
    let mut found = None;
    for end in input
        .match_indices([' ', '\t'])
        .map(|(i, _)| i)
        .chain(std::iter::once(input.len()))
    {
        let name = &input[..end];
        if name.ends_with([' ', '\t']) {
            continue;
        }
        if name.encode_utf16().count() >= MAX_PATH_CHARS {
            break;
        }
        if let Some(path) = command_path(name, flags) {
            found = Some((path, &input[end..]));
            if flags & (PPCF_LONGESTPOSSIBLE | PPCF_DONTRESOLVE) != PPCF_LONGESTPOSSIBLE {
                break;
            }
        }
    }
    found
}

/// Legacy command-line formatting only. No executable is launched or opened
/// for execution. A null output pointer requests the size including the NUL.
pub(in crate::misc) unsafe extern "win64" fn PathProcessCommand(
    src: LPCWSTR,
    dst: LPWSTR,
    cap: i32,
    flags: DWORD,
) -> LONG {
    if src.is_null() || cap < 0 {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }
    if flags
        & !(PPCF_ADDQUOTES
            | PPCF_INCLUDEARGS
            | PPCF_NODIRECTORIES
            | PPCF_DONTRESOLVE
            | PPCF_FORCEQUALIFY
            | PPCF_LONGESTPOSSIBLE)
        != 0
    {
        set_last_error(err::ERROR_INVALID_FLAGS);
        return -1;
    }
    let units = match checked_units(src, COMMAND_LIMIT) {
        Ok(units) => units,
        Err(code) => {
            set_last_error(code);
            return -1;
        }
    };
    if units.len() >= COMMAND_LIMIT {
        set_last_error(ERROR_FILENAME_EXCED_RANGE);
        return -1;
    }
    let Ok(command) = String::from_utf16(&units) else {
        set_last_error(err::ERROR_NO_UNICODE_TRANSLATION);
        return -1;
    };
    let Some((name, args)) = command_parts(&command, flags) else {
        set_last_error(err::ERROR_FILE_NOT_FOUND);
        return -1;
    };
    let mut output = if flags & PPCF_ADDQUOTES != 0 && name.contains([' ', '\t']) {
        format!("\"{name}\"")
    } else {
        name
    };
    if flags & PPCF_INCLUDEARGS != 0 {
        output.push_str(args);
    }
    let n = output.encode_utf16().count();
    if dst.is_null() {
        return (n + 1) as LONG;
    }
    if let Err(code) = write_path(&output, dst, cap as usize, write_wide_buf) {
        set_last_error(code);
        return -1;
    }
    n as LONG
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_ansi, from_wide};
    use std::fs;

    struct Fixture {
        root: std::path::PathBuf,
        cwd: String,
        _mount: crate::path::tests::ScopedMountGuard,
    }

    impl Fixture {
        fn new() -> Self {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root =
                std::env::temp_dir().join(format!("pf_shellpaths_{}_{nonce}", std::process::id()));
            fs::create_dir(&root).unwrap();
            Self {
                _mount: crate::path::tests::scoped_mount_for_test(r"Q:\ShellPaths", &root),
                cwd: crate::path::cwd(),
                root,
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            crate::path::set_cwd(&self.cwd);
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn named_exports_and_fixed_slots_have_the_expected_addresses() {
        let resolve: unsafe extern "win64" fn(LPWSTR, *const LPCWSTR, u32) -> BOOL = PathResolve;
        let link_a: unsafe extern "win64" fn(LPCSTR, LPCSTR, LPSTR, *mut BOOL, u32) -> BOOL =
            SHGetNewLinkInfoA;
        let find_w: unsafe extern "win64" fn(LPCWSTR, LPCWSTR, LPWSTR) -> HINSTANCE =
            FindExecutableW;
        let evaluate: unsafe extern "win64" fn(
            LPCWSTR,
            *mut LPWSTR,
            *mut LPWSTR,
            *mut LPWSTR,
        ) -> HRESULT = SHEvaluateSystemCommandTemplate;
        for (name, addr) in [
            ("FindExecutableA", FindExecutableA as *const ()),
            ("FindExecutableW", find_w as *const ()),
            ("SHEvaluateSystemCommandTemplate", evaluate as *const ()),
            ("CheckEscapesA", CheckEscapesA as *const ()),
            ("CheckEscapesW", CheckEscapesW as *const ()),
            ("SheGetDirA", SheGetDirA as *const ()),
            ("SheGetDirW", SheGetDirW as *const ()),
            ("SheChangeDirA", SheChangeDirA as *const ()),
            ("SheChangeDirW", SheChangeDirW as *const ()),
            (
                "SHPathPrepareForWriteA",
                SHPathPrepareForWriteA as *const (),
            ),
            (
                "SHPathPrepareForWriteW",
                SHPathPrepareForWriteW as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("shell32.dll", name), Some(addr), "{name}");
        }
        for (slot, name, addr) in [
            (49, "PathQualify", PathQualify as *const ()),
            (51, "PathResolve", resolve as *const ()),
            (64, "DriveType", DriveType as *const ()),
            (66, "IsNetDrive", IsNetDrive as *const ()),
            (92, "PathGetShortPath", PathGetShortPath as *const ()),
            (164, "Win32DeleteFile", Win32DeleteFile as *const ()),
            (173, "SHValidateUNC", SHValidateUNC as *const ()),
            (179, "SHGetNewLinkInfoA", link_a as *const ()),
            (180, "SHGetNewLinkInfoW", SHGetNewLinkInfoW as *const ()),
            (524, "RealDriveType", RealDriveType as *const ()),
        ] {
            assert_eq!(crate::lookup("shell32.dll", name), Some(addr), "{name}");
            assert_eq!(
                crate::lookup_ordinal("shell32.dll", slot),
                Some(addr),
                "{name}"
            );
        }
        assert_eq!(
            crate::lookup("shell32.dll", "SHGetNewLinkInfo"),
            Some(link_a as *const ())
        );
        for (slot, name, addr) in [
            (58, "ParseField", ParseField as *const ()),
            (
                93,
                "Win32CreateDirectory",
                Win32CreateDirectory as *const (),
            ),
            (
                94,
                "Win32RemoveDirectory",
                Win32RemoveDirectory as *const (),
            ),
            (653, "PathProcessCommand", PathProcessCommand as *const ()),
        ] {
            assert_eq!(
                crate::lookup_ordinal("shell32.dll", slot),
                Some(addr),
                "{name}"
            );
            assert_eq!(crate::lookup("shell32.dll", name), None);
            assert_eq!(crate::lookup("shell32.dll", &format!("#{slot}")), None);
        }
    }

    #[test]
    fn escapes_respect_the_terminator_and_return_utf16_lengths() {
        unsafe {
            let mut raw = [0xabu8; 14];
            let wide = raw.as_mut_ptr().add(1).cast::<u16>();
            for sep in [' ', '"', ',', ';', '^'] {
                let name = format!("a{sep}b");
                write_wide_buf(&name, wide, 6);
                let before = raw;
                assert_eq!(CheckEscapesW(wide, 5), 3);
                assert_eq!(raw, before);
                assert_eq!(CheckEscapesW(wide, 6), 5);
                assert_eq!(from_wide(wide), format!("\"{name}\""));
                assert_eq!((raw[0], raw[13]), (0xab, 0xab));
            }
            let mut ansi = *b"\xc3\xa9 z\0\0\0!";
            assert_eq!(CheckEscapesA(ansi.as_mut_ptr(), 6), 3);
            assert_eq!(from_ansi(ansi.as_ptr()), "é z");
            assert_eq!(CheckEscapesA(ansi.as_mut_ptr(), 7), 5);
            assert_eq!(&ansi, b"\"\xc3\xa9 z\"\0!");
            assert_eq!(CheckEscapesW(null_mut(), 10), 0);
            assert_eq!(CheckEscapesA(null_mut(), 10), 0);
        }
    }

    #[test]
    fn page_checked_paths_handle_cross_page_wchars_and_invalid_arguments() {
        let mut backing = vec![0xa5u8; 8192];
        let input = to_wide_z("item");
        let invalid = usize::MAX as LPWSTR;
        let mut slots = [invalid; 2];
        unsafe {
            // Put the first UTF-16 code unit across a 4 KiB boundary.
            let base = backing.as_mut_ptr();
            let text = base.add(4095 - (base as usize & 4095)).cast::<u16>();
            assert!(write_wide_buf("a b", text, 6).0);
            assert_eq!(CheckEscapesW(text, 6), 5);
            assert_eq!(from_wide(text), "\"a b\"");
            assert_eq!(text.add(6).read_unaligned(), 0xa5a5);
            assert_eq!(PathResolve(invalid, null(), 0), FALSE);
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            assert_eq!(CheckEscapesA(invalid.cast(), u32::MAX), 0);
            assert_eq!(CheckEscapesW(invalid, u32::MAX), 0);
            assert_eq!(ParseField(input.as_ptr(), 1, invalid, 5), 0);
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            assert_eq!(Win32CreateDirectory(input.as_ptr(), invalid.cast()), FALSE);
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                PathProcessCommand(input.as_ptr(), invalid, 5, PPCF_DONTRESOLVE),
                -1
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            assert_eq!(
                SHEvaluateSystemCommandTemplate(
                    input.as_ptr(),
                    slots.as_mut_ptr(),
                    invalid.cast(),
                    null_mut()
                ),
                E_POINTER
            );
            assert_eq!(slots, [invalid; 2]);
            assert_eq!(
                SHEvaluateSystemCommandTemplate(
                    invalid,
                    slots.as_mut_ptr(),
                    null_mut(),
                    null_mut()
                ),
                hresult_from_win32(err::ERROR_NOACCESS)
            );
            assert_eq!(slots, [null_mut(), invalid]);
        }
    }

    #[test]
    fn implicit_path_capacity_cannot_expand_a_short_guest_heap_allocation() {
        unsafe {
            let raw = crate::heap::alloc(8, false).cast::<u16>();
            assert!(!raw.is_null());
            assert!(write_wide_buf("a b", raw, 4).0);
            assert_eq!(CheckEscapesW(raw, 6), 0);
            assert_eq!(from_wide(raw), "a b");
            PathQualify(raw);
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            assert_eq!(from_wide(raw), "a b");
            raw.write_bytes(0x61, 4);
            assert_eq!(path_w(raw), Err(err::ERROR_NOACCESS));
            assert!(crate::heap::free(raw.cast()));
        }
    }

    #[test]
    fn resolve_checks_explicit_directories_and_program_extension_masks() {
        let mount = Fixture::new();
        fs::write(mount.root.join("pf_target.lnk"), b"").unwrap();
        fs::write(mount.root.join("pf_tool.cmd"), b"").unwrap();
        fs::write(mount.root.join("pf_tool.dll"), b"").unwrap();
        let dir = to_wide_z(r"Q:\ShellPaths");
        let mut ptrs = [0u8; 17];
        let mut buf = [0xa5u8; MAX_PATH_CHARS * 2 + 2];
        unsafe {
            let dirs = ptrs.as_mut_ptr().add(1).cast::<LPCWSTR>();
            dirs.write_unaligned(dir.as_ptr());
            dirs.add(1).write_unaligned(null());
            let path = buf.as_mut_ptr().add(1).cast::<u16>();
            for (input, flags, ok, expected) in [
                ("pf_target", 0, FALSE, "pf_target"),
                ("pf_target", 1, TRUE, r"Q:\ShellPaths\pf_target.lnk"),
                ("pf_target.lnk.", 1, TRUE, r"Q:\ShellPaths\pf_target.lnk"),
                ("pf_tool", 3, TRUE, r"Q:\ShellPaths\pf_tool.cmd"),
                (r"Q:\ShellPaths\pf_tool", 9, FALSE, r"Q:\ShellPaths\pf_tool"),
                (
                    r"Q:\x\..\ShellPaths\pf_target",
                    0,
                    TRUE,
                    r"Q:\ShellPaths\pf_target",
                ),
                (
                    r"Q:\x\..\ShellPaths\pf_target",
                    1,
                    TRUE,
                    r"Q:\ShellPaths\pf_target.lnk",
                ),
                (
                    r"Q:\x\..\ShellPaths\missing",
                    1,
                    FALSE,
                    r"Q:\ShellPaths\missing",
                ),
            ] {
                write_wide_buf(input, path, MAX_PATH_CHARS);
                set_last_error(0xdead_beef);
                assert_eq!(PathResolve(path, dirs, flags), ok, "{input}");
                assert_eq!(from_wide(path), expected);
                if ok == FALSE {
                    assert_eq!(last_error(), err::ERROR_FILE_NOT_FOUND);
                }
            }
            assert_eq!((buf[0], buf[buf.len() - 1]), (0xa5, 0xa5));
            assert_eq!(PathResolve(null_mut(), null(), 0), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            let mut full = [b'x' as u16; MAX_PATH_CHARS];
            assert_eq!(PathResolve(full.as_mut_ptr(), null(), 0), FALSE);
            assert_eq!(last_error(), ERROR_FILENAME_EXCED_RANGE);
            assert_eq!(full, [b'x' as u16; MAX_PATH_CHARS]);
        }
    }

    #[test]
    fn drive_numbers_and_directory_changes_follow_virtual_state() {
        let mount = Fixture::new();
        fs::create_dir(mount.root.join("child")).unwrap();
        let mut wide_storage = [0u8; MAX_PATH_CHARS * 2 + 1];
        let mut ansi = [0u8; MAX_PATH_CHARS];
        let mut path = to_wide_z(r"Q:\ShellPaths\child");
        unsafe {
            let wide = wide_storage.as_mut_ptr().add(1).cast::<u16>();
            set_last_error(0x1234);
            assert_eq!(RealDriveType(16, FALSE), 3);
            assert_eq!(IsNetDrive(16), FALSE);
            assert_eq!(RealDriveType(26, TRUE), DRIVE_NO_ROOT_DIR);
            assert_eq!(IsNetDrive(-1), FALSE);
            assert_eq!(last_error(), 0x1234);
            assert_eq!(SheChangeDirW(path.as_mut_ptr()), 0);
            assert_eq!(SheGetDirW(17, wide), 0);
            assert_eq!(from_wide(wide), r"Q:\ShellPaths\child");
            assert_eq!(SheGetDirA(0, ansi.as_mut_ptr()), 0);
            assert_eq!(from_ansi(ansi.as_ptr()), r"Q:\ShellPaths\child");
            assert_eq!(SheGetDirW(3, wide), 0);
            assert_eq!(from_wide(wide), r"C:\");
            assert_eq!(crate::path::cwd(), r"Q:\ShellPaths\child");
            let mut parent = *b"..\0";
            assert_eq!(SheChangeDirA(parent.as_mut_ptr()), 0);
            assert_eq!(crate::path::cwd(), r"Q:\ShellPaths");
            assert_eq!(SheGetDirA(27, ansi.as_mut_ptr()), ERROR_INVALID_DRIVE);
            assert_eq!(SheChangeDirW(null_mut()), err::ERROR_INVALID_PARAMETER);
            let mut absent = to_wide_z(r"Q:\ShellPaths\missing\child");
            assert_eq!(
                SheChangeDirW(absent.as_mut_ptr()),
                err::ERROR_PATH_NOT_FOUND
            );
            assert_eq!(crate::path::cwd(), r"Q:\ShellPaths");
        }
    }

    #[test]
    fn in_process_network_mapping_is_visible_until_disconnected() {
        let local = to_wide_z("R:");
        let share = to_wide_z(r"\\shellpaths\fixture");
        unsafe {
            assert_eq!(
                mpr::WNetAddConnectionW(share.as_ptr(), null(), local.as_ptr()),
                mpr::WN_SUCCESS
            );
            let kind = RealDriveType(17, TRUE);
            let mapped = IsNetDrive(17);
            assert_eq!(
                mpr::WNetCancelConnectionW(local.as_ptr(), FALSE),
                mpr::WN_SUCCESS
            );
            assert_eq!(kind, DRIVE_REMOTE);
            assert_eq!(mapped, TRUE);
            assert_eq!(IsNetDrive(17), FALSE);
        }
    }

    #[test]
    fn prepare_checks_flags_directory_type_and_protected_paths() {
        let mount = Fixture::new();
        let _guard = crate::path::tests::snapshot_protected_native_for_test();
        let path = to_wide_z(r"Q:\ShellPaths\new\資料\out.txt");
        let protected = to_wide_z(r"Q:\ShellPaths\new\blocked\child");
        unsafe {
            let prepare = |p, flags| SHPathPrepareForWriteW(null_mut(), null_mut(), p, flags);
            assert_eq!(prepare(null(), 0), E_INVALIDARG);
            assert_eq!(
                prepare(path.as_ptr(), 4),
                hresult_from_win32(err::ERROR_PATH_NOT_FOUND)
            );
            assert_eq!(
                prepare(path.as_ptr(), 6),
                hresult_from_win32(err::ERROR_NOT_SUPPORTED)
            );
            assert!(!mount.root.join("new").exists());
            assert_eq!(prepare(path.as_ptr(), 5), S_OK);
            assert!(mount.root.join("new/資料").is_dir());
            assert!(!mount.root.join("new/資料/out.txt").exists());
            fs::write(mount.root.join("new/資料/out.txt"), b"x").unwrap();
            assert_eq!(
                prepare(path.as_ptr(), 1),
                hresult_from_win32(ERROR_DIRECTORY)
            );
            let mut root = to_wide_z(r"Q:\ShellPaths");
            assert_eq!(SheChangeDirW(root.as_mut_ptr()), 0);
            assert_eq!(
                SHPathPrepareForWriteA(null_mut(), null_mut(), b".\\new\0".as_ptr(), 1),
                S_OK
            );
            assert_eq!(
                SHPathPrepareForWriteA(null_mut(), null_mut(), b".\\other\0".as_ptr(), 1),
                hresult_from_win32(err::ERROR_PATH_NOT_FOUND)
            );
            assert!(!mount.root.join("other").exists());
            let protected_file = mount.root.join("absent.dll");
            crate::path::protect_native_file(&protected_file);
            let nested = to_wide_z(r"Q:\ShellPaths\absent.dll\nested");
            assert_eq!(
                prepare(nested.as_ptr(), 1),
                hresult_from_win32(err::ERROR_ACCESS_DENIED)
            );
            assert!(!protected_file.exists());
            crate::path::protect_native_subtree(&mount.root.join("new"));
            assert_eq!(
                prepare(protected.as_ptr(), 1),
                hresult_from_win32(err::ERROR_ACCESS_DENIED)
            );
            assert!(!mount.root.join("new/blocked").exists());
            assert_eq!(Win32DeleteFile(path.as_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_ACCESS_DENIED);
            assert!(mount.root.join("new/資料/out.txt").is_file());
        }
    }

    #[test]
    fn prepare_creates_only_inside_explicitly_mounted_unc_shares() {
        let mount = Fixture::new();
        let _share =
            crate::path::tests::scoped_mount_for_test(r"\\shellpaths\prepare", &mount.root);
        let path = to_wide_z(r"\\shellpaths\prepare\folder\sub");
        let missing = to_wide_z(r"\\shellpaths\missing\unmounted");
        let blocked = to_wide_z(r"\\shellpaths\prepare\file\sub");
        fs::write(mount.root.join("file"), b"keep").unwrap();
        unsafe {
            let create =
                |src| SHPathPrepareForWriteW(null_mut(), null_mut(), src, SHPPFW_DIRCREATE);
            assert_eq!(create(path.as_ptr()), S_OK);
            assert!(mount.root.join("folder/sub").is_dir());
            assert!(create(missing.as_ptr()) < 0);
            assert!(!mount.root.join("unmounted").exists());
            assert_eq!(
                create(blocked.as_ptr()),
                hresult_from_win32(err::ERROR_PATH_NOT_FOUND)
            );
            assert_eq!(fs::read(mount.root.join("file")).unwrap(), b"keep");
        }
    }

    #[test]
    fn short_name_link_collision_and_delete_observe_the_same_files() {
        let mount = Fixture::new();
        fs::write(mount.root.join("source.txt"), b"ok").unwrap();
        let mut source = to_wide_z(r"Q:\ShellPaths\source.txt");
        let dest = to_wide_z(r"Q:\ShellPaths");
        let mut name = [0u16; MAX_PATH_CHARS];
        let mut ansi = [0u8; MAX_PATH_CHARS];
        let mut packed = [0x7au8; 6];
        unsafe {
            let copy = packed.as_mut_ptr().add(1).cast::<BOOL>();
            set_last_error(0x1234);
            PathGetShortPath(source.as_mut_ptr());
            assert_eq!(last_error(), 0x1234);
            assert_eq!(from_wide(source.as_ptr()), r"Q:\ShellPaths\source.txt");
            assert_eq!(
                SHGetNewLinkInfoW(source.as_ptr(), dest.as_ptr(), name.as_mut_ptr(), copy, 0),
                TRUE
            );
            assert_eq!(from_wide(name.as_ptr()), r"Q:\ShellPaths\source.txt.lnk");
            assert_eq!(packed, [0x7a, 0, 0, 0, 0, 0x7a]);
            fs::write(mount.root.join("source.txt.lnk"), b"x").unwrap();
            let src_a = b"Q:\\ShellPaths\\source.txt\0";
            let dst_a = b"Q:\\ShellPaths\0";
            assert_eq!(
                SHGetNewLinkInfoA(src_a.as_ptr(), dst_a.as_ptr(), ansi.as_mut_ptr(), copy, 0),
                TRUE
            );
            assert_eq!(
                from_ansi(ansi.as_ptr()),
                r"Q:\ShellPaths\source.txt (2).lnk"
            );
            let pidl = super::super::ILCreateFromPathW(source.as_ptr());
            assert!(!pidl.is_null());
            let ok = SHGetNewLinkInfoA(
                pidl,
                dst_a.as_ptr(),
                ansi.as_mut_ptr(),
                copy,
                SHGNLI_PIDL | SHGNLI_NOUNIQUE,
            );
            super::super::ILFree(pidl);
            assert_eq!(ok, TRUE);
            assert_eq!(from_ansi(ansi.as_ptr()), r"Q:\ShellPaths\source.txt.lnk");
            assert_eq!(Win32DeleteFile(source.as_ptr()), TRUE);
            assert!(!mount.root.join("source.txt").exists());
            assert_eq!(Win32DeleteFile(source.as_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_FILE_NOT_FOUND);
            let before = source.clone();
            PathGetShortPath(source.as_mut_ptr());
            assert_eq!(source, before);
            assert_eq!(last_error(), err::ERROR_FILE_NOT_FOUND);
            copy.write_unaligned(TRUE);
            let before = name;
            assert_eq!(
                SHGetNewLinkInfoW(source.as_ptr(), dest.as_ptr(), name.as_mut_ptr(), copy, 0),
                FALSE
            );
            assert_eq!(copy.read_unaligned(), FALSE);
            assert_eq!(name, before);
        }
    }

    #[test]
    fn checked_paths_exclude_passthrough_drives_and_symlink_mount_roots() {
        let fixture = Fixture::new();
        let _root = crate::path::tests::scoped_mount_for_test(r"Q:\", std::path::Path::new("/"));
        assert_eq!(local_mount(r"Q:\Other"), Err(err::ERROR_ACCESS_DENIED));
        assert_eq!(
            checked_host(r"Q:\ShellPaths\file", true),
            Ok(fixture.root.join("file"))
        );
        let link = fixture.root.join("alias");
        std::os::unix::fs::symlink(&fixture.root, &link).unwrap();
        let _link = crate::path::tests::scoped_mount_for_test(r"Q:\Shortcut", &link);
        assert_eq!(
            local_mount(r"Q:\Shortcut\item"),
            Err(err::ERROR_ACCESS_DENIED)
        );
    }

    #[test]
    fn qualifying_and_validating_preserve_unmapped_names() {
        let mount = Fixture::new();
        let share = r"\\shellpaths\fixture";
        let _unc = crate::path::tests::scoped_mount_for_test(share, &mount.root);
        let _drive = crate::path::tests::scoped_mount_for_test(r"R:\", &mount.root);
        fs::write(mount.root.join("document.txt"), b"data").unwrap();
        let mut packed = [0xacu8; MAX_PATH_CHARS * 2 + 2];
        unsafe {
            let path = packed.as_mut_ptr().add(1).cast::<u16>();
            write_wide_buf(r"R:\one\..\document.txt", path, MAX_PATH_CHARS);
            PathQualify(path);
            assert_eq!(from_wide(path), r"R:\document.txt");
            assert_eq!(SHValidateUNC(null_mut(), path, VALIDATEUNC_NOUI), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_NAME);
            let name = r"\\shellpaths\fixture\document.txt";
            write_wide_buf(name, path, MAX_PATH_CHARS);
            assert_eq!(SHValidateUNC(null_mut(), path, VALIDATEUNC_NOUI), TRUE);
            assert_eq!(SHValidateUNC(null_mut(), path, VALIDATEUNC_PRINT), FALSE);
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(SHValidateUNC(null_mut(), path, VALIDATEUNC_PERSIST), FALSE);
            assert_eq!(SHValidateUNC(null_mut(), path, VALIDATEUNC_CONNECT), FALSE);
            assert_eq!(from_wide(path), name);
            let local = to_wide_z("R:");
            assert_eq!(
                mpr::WNetAddConnectionW(to_wide_z(share).as_ptr(), null(), local.as_ptr()),
                mpr::WN_SUCCESS
            );
            let ok = SHValidateUNC(null_mut(), path, VALIDATEUNC_NOUI | VALIDATEUNC_CONNECT);
            let drive_type = DriveType(17);
            assert_eq!(
                mpr::WNetCancelConnectionW(local.as_ptr(), FALSE),
                mpr::WN_SUCCESS
            );
            assert_eq!(ok, TRUE);
            assert_eq!(drive_type, DRIVE_REMOTE);
            assert_eq!(from_wide(path), r"R:\document.txt");
            assert_eq!(DriveType(17), 3);
            write_wide_buf(r"\\shellpaths\absent\document.txt", path, MAX_PATH_CHARS);
            assert_eq!(SHValidateUNC(null_mut(), path, VALIDATEUNC_NOUI), FALSE);
            assert_eq!((packed[0], packed[packed.len() - 1]), (0xac, 0xac));
        }
    }

    #[test]
    fn localized_shortcut_labels_cannot_change_the_copy_decision() {
        assert_eq!(
            shortcut_stem("item.LNK", "Übersicht", 0),
            ("Übersicht", true)
        );
        assert_eq!(shortcut_stem("item.lnk", "X.LnK", 0), ("X", true));
        assert_eq!(shortcut_stem("item.txt", "X.lnk", 0), ("X.lnk", false));
        assert_eq!(
            shortcut_stem("item.lnk", "X.lnk", file::FILE_ATTRIBUTE_DIRECTORY),
            ("X.lnk", false)
        );
    }

    #[test]
    fn shortcut_targets_and_win_sdk_name_flags() {
        let mount = Fixture::new();
        fs::write(mount.root.join("source.lnk"), b"").unwrap();
        fs::write(mount.root.join("doc.txt"), b"x").unwrap();
        let dir = to_wide_z(r"Q:\ShellPaths");
        let mut out = [0u16; MAX_PATH_CHARS];
        let mut copy = FALSE;
        unsafe {
            for (target, flags, expected, must_copy) in [
                (
                    r"Q:\ShellPaths\source.lnk",
                    0,
                    r"Q:\ShellPaths\source (2).lnk",
                    TRUE,
                ),
                (
                    r"Q:\ShellPaths\source.lnk",
                    4,
                    r"Q:\ShellPaths\source.lnk",
                    TRUE,
                ),
                (
                    r"Q:\ShellPaths\doc.txt",
                    2,
                    r"Q:\ShellPaths\Shortcut to doc.txt.lnk",
                    FALSE,
                ),
                (
                    r"Q:\ShellPaths\doc.txt",
                    4 | 8,
                    r"Q:\ShellPaths\doc.txt",
                    FALSE,
                ),
                (
                    r"Q:\ShellPaths\doc.txt",
                    16 | 32,
                    r"Q:\ShellPaths\doc.txt.url",
                    FALSE,
                ),
            ] {
                assert_eq!(
                    SHGetNewLinkInfoW(
                        to_wide_z(target).as_ptr(),
                        dir.as_ptr(),
                        out.as_mut_ptr(),
                        &mut copy,
                        flags
                    ),
                    TRUE
                );
                assert_eq!(copy, must_copy);
                assert_eq!(from_wide(out.as_ptr()), expected);
            }
            let prior = out;
            assert_eq!(
                SHGetNewLinkInfoW(null(), dir.as_ptr(), out.as_mut_ptr(), &mut copy, 0),
                FALSE
            );
            assert_eq!(out, prior);
            assert_eq!(
                SHGetNewLinkInfoW(dir.as_ptr(), dir.as_ptr(), out.as_mut_ptr(), &mut copy, 64),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_FLAGS);
        }
    }

    #[test]
    fn inf_fields_support_aliasing_keys_and_empty_columns() {
        let line = to_wide_z(" name = one , , 三 ");
        let mut out = [0xaaaa; 8];
        unsafe {
            for (i, expected) in [(0, "name"), (1, "one"), (2, ""), (3, "三")] {
                assert_eq!(ParseField(line.as_ptr(), i, out.as_mut_ptr(), 8), 1);
                assert_eq!(from_wide(out.as_ptr()), expected);
            }
            let before = out;
            assert_eq!(ParseField(line.as_ptr(), 4, out.as_mut_ptr(), 8), 0);
            assert_eq!(ParseField(line.as_ptr(), 1, out.as_mut_ptr(), 3), 0);
            assert_eq!(out, before);
            let mut inplace = to_wide_z("library.dll, 3");
            assert_eq!(ParseField(inplace.as_ptr(), 1, inplace.as_mut_ptr(), 12), 1);
            assert_eq!(from_wide(inplace.as_ptr()), "library.dll");
        }
    }

    #[test]
    fn single_directory_operations_reject_missing_and_nonempty_targets() {
        let mount = Fixture::new();
        let leaf = to_wide_z(r"Q:\ShellPaths\leaf");
        let child = to_wide_z(r"Q:\ShellPaths\leaf\child");
        unsafe {
            assert_eq!(Win32CreateDirectory(child.as_ptr(), null_mut()), FALSE);
            let mut security = [0u8; 26];
            let descriptor = security.as_mut_ptr().add(1);
            descriptor.cast::<DWORD>().write_unaligned(24);
            descriptor
                .add(8)
                .cast::<LPVOID>()
                .write_unaligned(usize::MAX as LPVOID);
            assert_eq!(
                Win32CreateDirectory(leaf.as_ptr(), descriptor.cast()),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_NOT_SUPPORTED);
            assert!(!mount.root.join("leaf").exists());
            assert_eq!(Win32CreateDirectory(leaf.as_ptr(), null_mut()), TRUE);
            assert_eq!(Win32CreateDirectory(leaf.as_ptr(), null_mut()), FALSE);
            assert_eq!(last_error(), err::ERROR_ALREADY_EXISTS);
            assert_eq!(Win32CreateDirectory(child.as_ptr(), null_mut()), TRUE);
            assert_eq!(Win32RemoveDirectory(leaf.as_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_DIR_NOT_EMPTY);
            assert_eq!(Win32RemoveDirectory(child.as_ptr()), TRUE);
            assert_eq!(Win32RemoveDirectory(leaf.as_ptr()), TRUE);
            assert_eq!(Win32RemoveDirectory(leaf.as_ptr()), FALSE);
            assert!(!mount.root.join("leaf").exists());
        }
    }

    #[test]
    fn local_dos_device_and_stream_names_are_never_literal_mutation_targets() {
        let mount = Fixture::new();
        for part in [
            "NUL",
            "con .txt",
            "lpt2",
            "COM¹.old",
            "lPt³",
            "aux",
            "doc:stream",
            "name.",
        ] {
            let path = to_wide_z(&format!(r"Q:\ShellPaths\{part}"));
            let nested = to_wide_z(&format!(r"Q:\ShellPaths\missing\{part}\child"));
            unsafe {
                assert_eq!(Win32CreateDirectory(path.as_ptr(), null_mut()), FALSE);
                assert_eq!(last_error(), err::ERROR_INVALID_NAME);
                assert_eq!(
                    SHPathPrepareForWriteW(
                        null_mut(),
                        null_mut(),
                        nested.as_ptr(),
                        SHPPFW_DIRCREATE
                    ),
                    hresult_from_win32(err::ERROR_INVALID_NAME)
                );
            }
        }
        assert_eq!(fs::read_dir(&mount.root).unwrap().count(), 0);
        fs::write(mount.root.join("PRN.txt"), b"keep").unwrap();
        let reserved = to_wide_z(r"Q:\ShellPaths\PRN.txt");
        unsafe {
            assert_eq!(Win32DeleteFile(reserved.as_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_NAME);
        }
        assert_eq!(fs::read(mount.root.join("PRN.txt")).unwrap(), b"keep");
        assert!(valid_mutation_path(r"Q:\ShellPaths\auxiliary\COM10.txt"));
        assert!(valid_mutation_path(r"\\sample\share\NUL.txt"));
    }

    #[test]
    fn shell_directory_mutations_reject_intermediate_symlinks() {
        let mount = Fixture::new();
        fs::create_dir(mount.root.join("real")).unwrap();
        std::os::unix::fs::symlink(mount.root.join("real"), mount.root.join("link")).unwrap();
        let path = to_wide_z(r"Q:\ShellPaths\link\nested");
        unsafe {
            assert_eq!(Win32CreateDirectory(path.as_ptr(), null_mut()), FALSE);
            assert_eq!(last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(
                SHPathPrepareForWriteW(null_mut(), null_mut(), path.as_ptr(), SHPPFW_DIRCREATE),
                hresult_from_win32(err::ERROR_ACCESS_DENIED)
            );
        }
        assert!(!mount.root.join("real/nested").exists());
    }

    #[test]
    fn command_processing_uses_longest_matching_name_and_checks_capacity() {
        let mount = Fixture::new();
        fs::write(mount.root.join("Tool.exe"), b"").unwrap();
        fs::write(mount.root.join("Tool Box.exe"), b"").unwrap();
        let src = to_wide_z(r#"Q:\ShellPaths\Tool Box.exe -i "a b""#);
        let expected = r#""Q:\ShellPaths\Tool Box.exe" -i "a b""#;
        let mut out = [0xddddu16; MAX_PATH_CHARS];
        unsafe {
            let flags = PPCF_ADDQUOTES | PPCF_INCLUDEARGS | PPCF_LONGESTPOSSIBLE;
            let required = PathProcessCommand(src.as_ptr(), null_mut(), 0, flags);
            assert_eq!(required, expected.encode_utf16().count() as i32 + 1);
            assert!(PathProcessCommand(src.as_ptr(), out.as_mut_ptr(), required - 1, flags) < 0);
            assert_eq!(last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(out[0], 0xdddd);
            assert_eq!(
                PathProcessCommand(src.as_ptr(), out.as_mut_ptr(), required, flags),
                required - 1
            );
            assert_eq!(from_wide(out.as_ptr()), expected);
            assert_eq!(out[required as usize], 0xdddd);
            assert!(PathProcessCommand(src.as_ptr(), out.as_mut_ptr(), 260, 0) > 0);
            assert_eq!(from_wide(out.as_ptr()), r"Q:\ShellPaths\Tool.exe");
            let folder = to_wide_z(r"Q:\ShellPaths");
            assert!(
                PathProcessCommand(folder.as_ptr(), out.as_mut_ptr(), 260, PPCF_NODIRECTORIES) < 0
            );
            let mut raw = to_wide_z(r#""a b.exe" /q"#);
            raw.resize(260, 0);
            assert!(
                PathProcessCommand(
                    raw.as_ptr(),
                    raw.as_mut_ptr(),
                    260,
                    PPCF_DONTRESOLVE | PPCF_ADDQUOTES
                ) > 0
            );
            assert_eq!(from_wide(raw.as_ptr()), r#""a b.exe""#);
        }
    }

    #[test]
    fn find_executable_resolves_an_isolated_virtual_open_verb() {
        use crate::advapi32::{RegDeleteTreeW, RegSetValueW};
        const HKCR: HANDLE = 0x8000_0000usize as HANDLE;

        // Use the fixture nonce in each virtual hive and remove only the
        // test's own subtrees, even on an assertion.
        struct Key(HANDLE, Vec<u16>);
        impl Drop for Key {
            fn drop(&mut self) {
                unsafe {
                    RegDeleteTreeW(self.0, self.1.as_ptr());
                }
            }
        }

        let mount = Fixture::new();
        let id = mount.root.file_name().unwrap().to_str().unwrap();
        let suffix = format!(".{id}");
        let class = format!("{id}.Document");
        let extension = Key(HKCR, to_wide_z(&suffix));
        let progid = Key(HKCR, to_wide_z(&class));
        let doc = format!("document.save{suffix}");
        fs::write(mount.root.join(&doc), b"").unwrap();
        fs::write(mount.root.join("Open File.exe"), b"").unwrap();
        let name = to_wide_z(&format!(r"Q:\ShellPaths\{doc}"));
        let mut image = [0u16; MAX_PATH_CHARS];
        unsafe {
            assert_eq!(
                RegSetValueW(HKCR, extension.1.as_ptr(), 1, progid.1.as_ptr(), 0),
                0
            );
            assert_eq!(
                FindExecutableW(name.as_ptr(), null(), image.as_mut_ptr()) as usize,
                super::super::SE_ERR_NOASSOC
            );
            let command = to_wide_z(&format!(r"{class}\shell\open\command"));
            let value = to_wide_z(r#""Q:\ShellPaths\Open File.exe" /read "%1""#);
            assert_eq!(
                RegSetValueW(HKCR, command.as_ptr(), 1, value.as_ptr(), 0),
                0
            );
            assert_eq!(
                FindExecutableW(name.as_ptr(), null(), image.as_mut_ptr()) as usize,
                33
            );
            assert_eq!(from_wide(image.as_ptr()), r"Q:\ShellPaths\Open File.exe");
            // A per-user verb for the ProgID temporarily shadows HKCR.
            fs::write(mount.root.join("User.exe"), b"").unwrap();
            let user_path = format!(r"Software\Classes\{class}");
            let user = Key(HKCU, to_wide_z(&user_path));
            let command = to_wide_z(&format!(r"{user_path}\shell\open\command"));
            let value = to_wide_z(r#"Q:\ShellPaths\User.exe "%1""#);
            assert_eq!(
                RegSetValueW(HKCU, command.as_ptr(), 1, value.as_ptr(), 0),
                0
            );
            assert_eq!(
                FindExecutableW(name.as_ptr(), null(), image.as_mut_ptr()) as usize,
                33
            );
            assert_eq!(from_wide(image.as_ptr()), r"Q:\ShellPaths\User.exe");
            drop(user);
            assert_eq!(
                FindExecutableW(name.as_ptr(), null(), image.as_mut_ptr()) as usize,
                33
            );
            assert_eq!(from_wide(image.as_ptr()), r"Q:\ShellPaths\Open File.exe");
            fs::remove_file(mount.root.join("Open File.exe")).unwrap();
            assert_eq!(
                FindExecutableW(name.as_ptr(), null(), image.as_mut_ptr()) as usize,
                super::super::SE_ERR_NOASSOC
            );
            assert_eq!(image[0], 0);
        }
    }

    #[test]
    fn find_executable_and_system_templates_reject_dos_devices_and_link_aliases() {
        let mount = Fixture::new();
        let actual = mount.root.join("normal.exe");
        fs::write(&actual, b"owned").unwrap();
        fs::write(mount.root.join("PRN.exe"), b"literal").unwrap();
        std::os::unix::fs::symlink(&actual, mount.root.join("alias.exe")).unwrap();
        let mut results = Vec::new();
        for raw in [r"Q:\ShellPaths\alias.exe", r"Q:\ShellPaths\PRN.exe"] {
            let mut out = [0x4242u16; MAX_PATH_CHARS];
            let rc = unsafe { FindExecutableW(to_wide_z(raw).as_ptr(), null(), out.as_mut_ptr()) }
                as usize;
            results.push((rc, out[0], system_image(raw)));
        }
        assert_eq!(
            results,
            vec![
                (err::ERROR_ACCESS_DENIED as usize, 0, None),
                (SE_ERR_FNF, 0, None),
            ]
        );
        assert_eq!(fs::read(actual).unwrap(), b"owned");
        assert_eq!(fs::read(mount.root.join("PRN.exe")).unwrap(), b"literal");
    }

    #[test]
    fn find_executable_uses_the_callers_directory_and_virtual_profile() {
        let mount = Fixture::new();
        let windows = mount.root.join("windows");
        fs::create_dir(&windows).unwrap();
        let _windows = crate::path::tests::scoped_mount_for_test(r"C:\Windows", &windows);
        fs::write(
            windows.join("win.ini"),
            "[windows]\r\nprograms=exe pif bat cmd com pftool\r\n[extensions]\r\npfdata=\"Q:\\ShellPaths\\Vïewer Tool.exe\" ^.pfdata\r\n",
        ).unwrap();
        for file in [
            "Vïewer Tool.exe",
            "config.pfdata",
            "script.pftool",
            "pf-noassoc.zz_missing",
        ] {
            fs::write(mount.root.join(file), b"").unwrap();
        }
        let mut raw = [0xabu8; 2 * MAX_PATH_CHARS + 2];
        let directory = to_wide_z(r"Q:\ShellPaths");
        let old_cwd = crate::path::cwd();
        unsafe {
            let dst = raw.as_mut_ptr().add(1).cast::<u16>();
            for (file, expected) in [
                ("Vïewer Tool", r"Q:\ShellPaths\Vïewer Tool.exe"),
                ("config.pfdata", r"Q:\ShellPaths\Vïewer Tool.exe"),
                (
                    r"Q:/ShellPaths/config.pfdata.",
                    r"Q:\ShellPaths\Vïewer Tool.exe",
                ),
                (r".\script.pftool", r"Q:\ShellPaths\script.pftool"),
            ] {
                // Read the arguments before clearing the destination.
                write_wide_buf(file, dst, MAX_PATH_CHARS);
                assert!(
                    FindExecutableW(dst, directory.as_ptr(), dst) as usize > 32,
                    "{file}"
                );
                assert_eq!(from_wide(dst), expected);
                assert_eq!(crate::path::cwd(), old_cwd);
            }
            for (file, code) in [
                ("pf-noassoc.zz_missing", super::super::SE_ERR_NOASSOC),
                ("missing.pfdata", SE_ERR_FNF),
                ("", SE_ERR_FNF),
            ] {
                dst.write_unaligned(1);
                assert_eq!(
                    FindExecutableW(to_wide_z(file).as_ptr(), directory.as_ptr(), dst) as usize,
                    code
                );
                assert_eq!(dst.read_unaligned(), 0);
            }
            assert_eq!(FindExecutableW(null(), null(), dst) as usize, SE_ERR_FNF);
            assert_eq!((raw[0], raw[raw.len() - 1]), (0xab, 0xab));

            let mut ansi = [0u8; MAX_PATH_CHARS];
            assert!(
                FindExecutableA(
                    b"config.pfdata\0".as_ptr(),
                    b"Q:\\ShellPaths\0".as_ptr(),
                    ansi.as_mut_ptr()
                ) as usize
                    > 32
            );
            assert_eq!(from_ansi(ansi.as_ptr()), r"Q:\ShellPaths\Vïewer Tool.exe");
            assert_eq!(
                FindExecutableA(null(), null(), ansi.as_mut_ptr()) as usize,
                SE_ERR_FNF
            );
            assert_eq!(ansi[0], 0);
        }
    }

    #[test]
    fn system_templates_keep_arguments_and_use_distinct_task_allocations() {
        let mount = Fixture::new();
        let system = mount.root.join("system");
        fs::create_dir(&system).unwrap();
        let _system = crate::path::tests::scoped_mount_for_test(r"C:\Windows\system32", &system);
        fs::write(mount.root.join("Viewer Tool.exe"), b"").unwrap();
        fs::write(system.join("pf_helper.exe"), b"").unwrap();
        fs::write(mount.root.join("pf_only_here.exe"), b"").unwrap();
        crate::path::set_cwd(r"Q:\ShellPaths");

        let mut slots = [0xa5u8; 2 + 3 * std::mem::size_of::<LPWSTR>()];
        unsafe {
            let image = slots.as_mut_ptr().add(1).cast::<LPWSTR>();
            let command = image.add(1);
            let args = image.add(2);
            let text = to_wide_z(r#"Q:\ShellPaths\Viewer Tool.exe /open "%1" %*"#);
            assert_eq!(
                SHEvaluateSystemCommandTemplate(text.as_ptr(), image, command, args),
                S_OK
            );
            let (app, line, params) = (
                image.read_unaligned(),
                command.read_unaligned(),
                args.read_unaligned(),
            );
            assert_ne!(app, line);
            assert_ne!(line, params);
            assert_eq!(from_wide(app), r"Q:\ShellPaths\Viewer Tool.exe");
            assert_eq!(
                from_wide(line),
                r#""Q:\ShellPaths\Viewer Tool.exe" /open "%1" %*"#
            );
            assert_eq!(from_wide(params), r#"/open "%1" %*"#);
            assert_eq!(from_wide(shlwapi::PathGetArgsW(line)), from_wide(params));
            for ptr in [app, line, params] {
                crate::misc::ole32::CoTaskMemFree(ptr.cast());
            }

            for name in ["pf_helper", r"%SystemRoot%\system32\pf_helper.exe"] {
                let text = to_wide_z(name);
                assert_eq!(
                    SHEvaluateSystemCommandTemplate(text.as_ptr(), image, null_mut(), null_mut()),
                    S_OK
                );
                assert_eq!(
                    from_wide(image.read_unaligned()),
                    r"C:\Windows\system32\pf_helper.exe"
                );
                crate::misc::ole32::CoTaskMemFree(image.read_unaligned().cast());
            }
            // An unquoted path resolves ambiguously once its prefix also names
            // a program. Quoting the full name removes that ambiguity.
            fs::write(mount.root.join("Viewer.exe"), b"").unwrap();
            assert_eq!(
                SHEvaluateSystemCommandTemplate(text.as_ptr(), image, command, args),
                E_INVALIDARG
            );
            let quoted = to_wide_z(r#""Q:\ShellPaths\Viewer Tool.exe""#);
            assert_eq!(
                SHEvaluateSystemCommandTemplate(quoted.as_ptr(), image, null_mut(), args),
                S_OK
            );
            assert_eq!(from_wide(args.read_unaligned()), "");
            crate::misc::ole32::CoTaskMemFree(image.read_unaligned().cast());
            crate::misc::ole32::CoTaskMemFree(args.read_unaligned().cast());

            for text in [
                "",
                "pf_only_here.exe",
                r".\pf_only_here.exe",
                r"Q:pf_only_here.exe",
                r"%PATH%\pf_helper.exe",
                r#""pf_helper.exe"bad"#,
                r#""missing"#,
            ] {
                assert!(
                    SHEvaluateSystemCommandTemplate(to_wide_z(text).as_ptr(), image, command, args)
                        < 0,
                    "{text}"
                );
                for slot in [image, command, args] {
                    assert!(slot.read_unaligned().is_null());
                }
            }
            assert_eq!(
                SHEvaluateSystemCommandTemplate(quoted.as_ptr(), null_mut(), command, args),
                E_INVALIDARG
            );
            assert_eq!(
                SHEvaluateSystemCommandTemplate(quoted.as_ptr(), image, image, args),
                E_INVALIDARG
            );
            assert_eq!((slots[0], slots[slots.len() - 1]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn she_change_dir_ex_updates_cwd_and_rejects_missing_or_null_paths() {
        let mount = Fixture::new();
        let sub = mount.root.join("Nested");
        fs::create_dir(&sub).unwrap();
        unsafe {
            assert_eq!(SheChangeDirExA(null_mut()), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SheChangeDirExW(null_mut()), err::ERROR_INVALID_PARAMETER);
            let mut missing_a = b"Q:\\ShellPaths\\__missing__\0".to_vec();
            assert_ne!(SheChangeDirExA(missing_a.as_mut_ptr()), err::ERROR_SUCCESS);
            let mut target_w = to_wide_z(r"Q:\ShellPaths\Nested");
            assert_eq!(SheChangeDirExW(target_w.as_mut_ptr()), err::ERROR_SUCCESS);
            assert!(crate::path::cwd().eq_ignore_ascii_case(r"Q:\ShellPaths\Nested"));
            let mut parent_a = b"Q:\\ShellPaths\0".to_vec();
            assert_eq!(SheChangeDirExA(parent_a.as_mut_ptr()), err::ERROR_SUCCESS);
            assert!(crate::path::cwd().eq_ignore_ascii_case(r"Q:\ShellPaths"));
        }
    }
}
