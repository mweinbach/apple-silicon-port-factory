// Adapted from Wine 12.0-rc2 dlls/msvcp90/ios.c and the msvcp110,
// msvcp120, msvcp140 and msvcp_win export specifications.
// Copyright 2011 Piotr Caban for CodeWeavers.
// Checked against dlls/msvcp{110,120,140}/tests/msvcp*.c, copyright
// 2015 YongHao Hu, 2014 Yifu Wang for ESRI, 2016 Daniel Lehman.
// SPDX-License-Identifier: LGPL-2.1-or-later

//! Filesystem entry points for std::tr2::sys and its 14.x successors.
//! The older interfaces return a different file_type enum, errors in place
//! of permissions, and whole seconds in place of 100 ns ticks.

use crate::kernel32::file::{
    CopyFileW, CreateDirectoryW, CreateFileW, CreateHardLinkW, CreateSymbolicLinkW, DeleteFileW,
    FindClose, FindFirstFileW, FindNextFileW, GetCurrentDirectoryA, GetCurrentDirectoryW,
    GetDiskFreeSpaceExW, GetFileAttributesExW, GetFileAttributesW, GetFileInformationByHandle,
    GetFileTime, GetTempPathW, MoveFileExW, RemoveDirectoryW, SetCurrentDirectoryW, SetEndOfFile,
    SetFilePointerEx, SetFileTime,
};
use crate::kernel32::process::{GetLastError, SetLastError};
use crate::kernel32::string::WideCharToMultiByte;
use crate::kernel32::threads::CloseHandle;
use crate::types::{err, EPOCH_DIFF_100NS, FILETIME, HANDLE, INVALID_HANDLE_VALUE};
use std::ptr;

const MAX_PATH: usize = 260;
const FILE_ATTRIBUTE_READONLY: u32 = 1;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_SHARE_ALL: u32 = 7;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
const FILE_GENERIC_WRITE: u32 = 0x0012_0116;
const MOVEFILE_COPY_ALLOWED: u32 = 2;
const ERROR_BAD_NETPATH: u32 = 53;
const ERROR_BAD_PATHNAME: u32 = 161;
const TICKS_PER_SECOND: i64 = 10_000_000;

// Keep the guest pointer types in the extern signatures. The A entry points
// use the same ACP conversion as kernel32's file APIs.
pub(in crate::misc) trait PathUnit: Copy + Default {
    unsafe fn wide<R>(src: *const Self, call: impl FnOnce(*const u16) -> R) -> R;
    unsafe fn current(dst: *mut Self) -> u32;
    unsafe fn write_name(dst: *mut Self, name: &[u16; MAX_PATH]) -> bool;
}

impl PathUnit for u8 {
    unsafe fn wide<R>(src: *const Self, call: impl FnOnce(*const u16) -> R) -> R {
        if src.is_null() {
            return call(ptr::null());
        }
        let wide = crate::strings::to_wide_z(&crate::strings::from_ansi(src));
        call(wide.as_ptr())
    }

    unsafe fn current(dst: *mut Self) -> u32 {
        GetCurrentDirectoryA(MAX_PATH as u32, dst)
    }

    unsafe fn write_name(dst: *mut Self, name: &[u16; MAX_PATH]) -> bool {
        WideCharToMultiByte(
            0,
            0,
            name.as_ptr(),
            -1,
            dst,
            MAX_PATH as i32,
            ptr::null(),
            ptr::null_mut(),
        ) != 0
    }
}

impl PathUnit for u16 {
    unsafe fn wide<R>(src: *const Self, call: impl FnOnce(*const u16) -> R) -> R {
        call(src)
    }

    unsafe fn current(dst: *mut Self) -> u32 {
        GetCurrentDirectoryW(MAX_PATH as u32, dst)
    }

    unsafe fn write_name(dst: *mut Self, name: &[u16; MAX_PATH]) -> bool {
        let Some(n) = name.iter().position(|&ch| ch == 0) else {
            return false;
        };
        ptr::copy_nonoverlapping(name.as_ptr().cast::<u8>(), dst.cast(), (n + 1) * 2);
        true
    }
}

unsafe fn put(dst: *mut i32, value: i32) {
    if !dst.is_null() {
        dst.write_unaligned(value);
    }
}

// An empty path in the VFS can select the current directory. Reject it and
// characters reserved by Windows before passing a name to any mutating API.
unsafe fn check(path: *const u16) -> Result<(), u32> {
    if path.is_null() || path.read_unaligned() == 0 {
        return Err(err::ERROR_PATH_NOT_FOUND);
    }
    for i in 0..32767 {
        match path.add(i).read_unaligned() {
            0 => return Ok(()),
            0x3f if i == 2
                && path.read_unaligned() == 0x5c
                && path.add(1).read_unaligned() == 0x5c
                && path.add(3).read_unaligned() == 0x5c => {}
            1..=31 | 0x22 | 0x2a | 0x3c | 0x3e | 0x3f | 0x7c => {
                return Err(err::ERROR_INVALID_NAME)
            }
            _ => {}
        }
    }
    Err(err::ERROR_INVALID_NAME)
}

unsafe fn failure(code: u32) -> i32 {
    SetLastError(code);
    code as i32
}

unsafe fn result(ok: i32) -> i32 {
    if ok != 0 {
        0
    } else {
        GetLastError() as i32
    }
}

unsafe fn attrs(path: *const u16) -> Result<u32, u32> {
    check(path)?;
    let value = GetFileAttributesW(path);
    if value == u32::MAX {
        Err(GetLastError())
    } else {
        Ok(value)
    }
}

fn unknown<const LEGACY: bool>() -> i32 {
    if LEGACY {
        0
    } else {
        8
    }
}

fn file_type<const LEGACY: bool>(attributes: u32) -> i32 {
    1 + i32::from(LEGACY) + i32::from(attributes & FILE_ATTRIBUTE_DIRECTORY != 0)
}

// Native _Stat and _Lstat consume an available local named pipe instance.
// A second query on a busy pipe reports status_unknown (msvcp120.c and
// msvcp140.c test_Stat). Restrict the open to the local pipe namespace.
unsafe fn status_attrs(path: *const u16) -> Result<u32, u32> {
    if !path.is_null() && path.read_unaligned() == b'\\' as u16 {
        let name = crate::strings::from_wide(path);
        if name.len() > 9
            && name.get(..9).is_some_and(|prefix| {
                prefix.eq_ignore_ascii_case(r"\\.\pipe\")
                    || prefix.eq_ignore_ascii_case(r"\\?\pipe\")
            })
        {
            let _pipe = File::open(path, 0, 0).ok_or_else(|| GetLastError())?;
            return Ok(0x80); // FILE_ATTRIBUTE_NORMAL
        }
    }
    attrs(path)
}

// Both _Stat and _Lstat report the same regular-file or directory type.
pub(in crate::misc) unsafe extern "win64" fn stat<C: PathUnit, const LEGACY: bool>(
    path: *const C,
    out: *mut i32,
) -> i32 {
    if path.is_null() {
        if LEGACY {
            put(out, err::ERROR_INVALID_PARAMETER as i32);
            return unknown::<LEGACY>();
        }
        return -1;
    }
    match C::wide(path, |name| status_attrs(name)) {
        Ok(attributes) => {
            let permissions = if attributes & FILE_ATTRIBUTE_READONLY != 0 {
                0o555
            } else {
                0o777
            };
            put(out, if LEGACY { 0 } else { permissions });
            file_type::<LEGACY>(attributes)
        }
        Err(code) => {
            SetLastError(code);
            let missing = matches!(
                code,
                err::ERROR_FILE_NOT_FOUND
                    | err::ERROR_PATH_NOT_FOUND
                    | ERROR_BAD_NETPATH
                    | err::ERROR_INVALID_NAME
                    | ERROR_BAD_PATHNAME
            );
            if LEGACY {
                put(out, if missing { 0 } else { code as i32 });
            }
            if !missing {
                unknown::<LEGACY>()
            } else if LEGACY {
                1
            } else {
                -1
            }
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn file_size<C: PathUnit, const LEGACY: bool>(
    path: *const C,
) -> u64 {
    C::wide(path, |name| {
        let missing = if LEGACY { 0 } else { u64::MAX };
        if let Err(code) = check(name) {
            SetLastError(code);
            return missing;
        }
        let mut data = [0u32; 9]; // WIN32_FILE_ATTRIBUTE_DATA
        if GetFileAttributesExW(name, 0, data.as_mut_ptr().cast()) == 0 {
            return missing;
        }
        ((data[7] as u64) << 32) | data[8] as u64
    })
}

// Win64 uses a hidden first output argument for a 24-byte space_info.
pub(in crate::misc) unsafe extern "win64" fn statvfs<C: PathUnit>(
    out: *mut [u64; 3],
    path: *const C,
) -> *mut [u64; 3] {
    if out.is_null() {
        return ptr::null_mut();
    }
    let (mut available, mut total, mut free) = (0, 0, 0);
    let ok = C::wide(path, |name| {
        check(name).is_ok() && GetDiskFreeSpaceExW(name, &mut available, &mut total, &mut free) != 0
    });
    out.write_unaligned(if ok { [total, free, available] } else { [0; 3] });
    out
}

// Microsoft STL stl/src/filesys.cpp and stl/inc/experimental/filesystem.
// The v14 experimental API uses a different failure sentinel from tr2.
pub(in crate::misc) unsafe extern "win64" fn space(
    out: *mut [u64; 3],
    path: *const u16,
) -> *mut [u64; 3] {
    if out.is_null() {
        return ptr::null_mut();
    }
    let mut result = [u64::MAX; 3];
    if path.is_null() {
        SetLastError(err::ERROR_INVALID_PARAMETER);
    } else {
        let mut name = crate::strings::read_wide_units_z(path, 32767);
        if name.len() == 32767 {
            SetLastError(err::ERROR_INVALID_NAME);
        } else {
            if !matches!(name.last(), Some(47 | 92)) {
                name.push(47);
            }
            name.push(0);
            let (mut available, mut total, mut free) = (0, 0, 0);
            if GetDiskFreeSpaceExW(name.as_ptr(), &mut available, &mut total, &mut free) != 0 {
                result = [total, free, available];
            }
        }
    }
    out.write_unaligned(result);
    out
}

pub(in crate::misc) unsafe extern "win64" fn hard_links(path: *const u16) -> u64 {
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    let Some(file) = File::open(path, FILE_READ_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS) else {
        return u64::MAX;
    };
    let mut info = [0u32; 13];
    if GetFileInformationByHandle(file.0, info.as_mut_ptr().cast()) == 0 {
        return u64::MAX;
    }
    u64::from(info[10])
}

pub(in crate::misc) unsafe extern "win64" fn chmod(path: *const u16, mode: u32) -> i32 {
    if let Err(code) = check(path) {
        SetLastError(code);
        return -1;
    }
    let mut data = [0u32; 9];
    if GetFileAttributesExW(path, 0, data.as_mut_ptr().cast()) == 0 {
        return -1;
    }
    // Only the three write bits affect FILE_ATTRIBUTE_READONLY.
    let old = data[0];
    let new = if mode & 0o222 == 0 {
        old | FILE_ATTRIBUTE_READONLY
    } else {
        old & !FILE_ATTRIBUTE_READONLY
    };
    if new == old || crate::kernel32::file::SetFileAttributesW(path, new) != 0 {
        0
    } else {
        -1
    }
}

// The experimental filesystem ABI always returns an empty destination
// from read_symlink, even on an existing link. It does not inspect path.
pub(in crate::misc) unsafe extern "win64" fn symlink_get(
    out: *mut u16,
    _path: *const u16,
) -> *mut u16 {
    if !out.is_null() {
        out.write_unaligned(0);
    }
    out
}

pub(in crate::misc) unsafe extern "win64" fn legacy_current_get<C: PathUnit>(
    dst: *mut C,
) -> *mut C {
    if dst.is_null() {
        return ptr::null_mut();
    }
    match C::current(dst) {
        1..=259 => dst,
        _ => ptr::null_mut(),
    }
}

pub(in crate::misc) unsafe extern "win64" fn current_get(dst: *mut u16) -> i32 {
    i32::from(!legacy_current_get(dst).is_null())
}

pub(in crate::misc) unsafe extern "win64" fn current_set<C: PathUnit>(path: *const C) -> u8 {
    C::wide(path, |name| {
        if let Err(code) = check(name) {
            SetLastError(code);
            return 0;
        }
        u8::from(SetCurrentDirectoryW(name) != 0)
    })
}

pub(in crate::misc) unsafe extern "win64" fn temp_get(dst: *mut u16) -> *mut u16 {
    if !dst.is_null() {
        GetTempPathW(MAX_PATH as u32, dst);
    }
    dst
}

pub(in crate::misc) unsafe extern "win64" fn make_dir<C: PathUnit>(path: *const C) -> i32 {
    C::wide(path, |name| {
        if let Err(code) = check(name) {
            SetLastError(code);
            return -1;
        }
        if CreateDirectoryW(name, ptr::null_mut()) != 0 {
            1
        } else if GetLastError() == err::ERROR_ALREADY_EXISTS {
            0
        } else {
            -1
        }
    })
}

pub(in crate::misc) unsafe extern "win64" fn remove_dir<C: PathUnit>(path: *const C) -> u8 {
    C::wide(path, |name| match check(name) {
        Ok(()) => u8::from(RemoveDirectoryW(name) != 0),
        Err(code) => {
            SetLastError(code);
            0
        }
    })
}

pub(in crate::misc) unsafe extern "win64" fn unlink<C: PathUnit>(path: *const C) -> i32 {
    C::wide(path, |name| match check(name) {
        Ok(()) => result(DeleteFileW(name)),
        Err(code) => failure(code),
    })
}

pub(in crate::misc) unsafe extern "win64" fn rename<C: PathUnit>(
    src: *const C,
    dst: *const C,
) -> i32 {
    if std::mem::size_of::<C>() == 1 && (src.is_null() || dst.is_null()) {
        return err::ERROR_INVALID_PARAMETER as i32;
    }
    C::wide(src, |from| {
        if let Err(code) = check(from) {
            return failure(code);
        }
        C::wide(dst, |to| {
            if let Err(code) = check(to) {
                // A missing source wins over a malformed destination.
                return failure(attrs(from).err().unwrap_or(code));
            }
            result(MoveFileExW(from, to, MOVEFILE_COPY_ALLOWED))
        })
    })
}

unsafe fn pair<C: PathUnit>(
    src: *const C,
    dst: *const C,
    action: impl FnOnce(*const u16, *const u16) -> i32,
) -> i32 {
    if src.is_null() || dst.is_null() {
        return err::ERROR_INVALID_PARAMETER as i32;
    }
    C::wide(src, |from| {
        C::wide(dst, |to| {
            if let Err(code) = check(from).and_then(|_| check(to)) {
                return failure(code);
            }
            result(action(from, to))
        })
    })
}

pub(in crate::misc) unsafe extern "win64" fn link<C: PathUnit>(
    existing: *const C,
    new_name: *const C,
) -> i32 {
    pair(existing, new_name, |from, to| {
        CreateHardLinkW(to, from, ptr::null_mut())
    })
}

pub(in crate::misc) unsafe extern "win64" fn symlink<C: PathUnit>(
    target: *const C,
    new_name: *const C,
) -> i32 {
    pair(target, new_name, |from, to| {
        i32::from(CreateSymbolicLinkW(to, from, 0))
    })
}

pub(in crate::misc) unsafe extern "win64" fn legacy_copy_file<C: PathUnit>(
    src: *const C,
    dst: *const C,
    fail_if_exists: u8,
) -> i32 {
    if std::mem::size_of::<C>() == 2 && (src.is_null() || dst.is_null()) {
        return failure(err::ERROR_INVALID_PARAMETER);
    }
    pair(src, dst, |from, to| {
        CopyFileW(from, to, i32::from(fail_if_exists != 0))
    })
}

pub(in crate::misc) unsafe extern "win64" fn copy_file(src: *const u16, dst: *const u16) -> u32 {
    legacy_copy_file(src, dst, 0) as u32
}

struct File(HANDLE);

impl File {
    unsafe fn open<C: PathUnit>(path: *const C, access: u32, flags: u32) -> Option<Self> {
        C::wide(path, |name| {
            if let Err(code) = check(name) {
                SetLastError(code);
                return None;
            }
            let handle = CreateFileW(
                name,
                access,
                FILE_SHARE_ALL,
                ptr::null_mut(),
                OPEN_EXISTING,
                flags,
                ptr::null_mut(),
            );
            (handle != INVALID_HANDLE_VALUE).then(|| Self(handle))
        })
    }

    unsafe fn identity(&self) -> Option<(u32, u32, u32)> {
        // BY_HANDLE_FILE_INFORMATION volume serial and both file index words.
        let mut info = [0u32; 13];
        if GetFileInformationByHandle(self.0, info.as_mut_ptr().cast()) == 0 {
            return None;
        }
        Some((info[7], info[11], info[12]))
    }

    unsafe fn modified(&self) -> Option<FILETIME> {
        let mut time = FILETIME::default();
        (GetFileTime(self.0, ptr::null_mut(), ptr::null_mut(), &mut time) != 0).then_some(time)
    }
}

impl Drop for File {
    fn drop(&mut self) {
        unsafe {
            let code = GetLastError();
            CloseHandle(self.0);
            SetLastError(code);
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn equivalent<C: PathUnit, const LEGACY: bool>(
    first: *const C,
    second: *const C,
) -> i32 {
    let flags = if LEGACY {
        0
    } else {
        FILE_FLAG_BACKUP_SEMANTICS
    };
    match (File::open(first, 0, flags), File::open(second, 0, flags)) {
        (None, None) => -1,
        (None, Some(_)) | (Some(_), None) => 0,
        (Some(a), Some(b)) => match (a.identity(), b.identity()) {
            (Some(x), Some(y)) => i32::from(x == y),
            _ => -1,
        },
    }
}

pub(in crate::misc) unsafe extern "win64" fn resize(path: *const u16, size: u64) -> i32 {
    let Some(file) = File::open(path, FILE_GENERIC_WRITE, 0) else {
        return GetLastError() as i32;
    };
    if SetFilePointerEx(file.0, size as i64, ptr::null_mut(), 0) == 0 {
        return GetLastError() as i32;
    }
    result(SetEndOfFile(file.0))
}

pub(in crate::misc) unsafe extern "win64" fn last_write_time<C: PathUnit, const LEGACY: bool>(
    path: *const C,
) -> i64 {
    let ticks = File::open(path, 0, FILE_FLAG_BACKUP_SEMANTICS)
        .and_then(|file| file.modified())
        .map_or(-1, |ft| {
            (ft.to_u64() as i64).wrapping_sub(EPOCH_DIFF_100NS as i64)
        });
    if LEGACY {
        ticks / TICKS_PER_SECOND
    } else {
        ticks
    }
}

pub(in crate::misc) unsafe extern "win64" fn set_last_write_time(
    path: *const u16,
    ticks: i64,
) -> i32 {
    let Some(file) = File::open(path, FILE_WRITE_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS) else {
        return 0;
    };
    let Some(value) = ticks.checked_add(EPOCH_DIFF_100NS as i64) else {
        SetLastError(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    // Zero and -1 have control meanings to SetFileTime. Reject them
    // before attempting an ordinary filesystem timestamp update.
    if value <= 0 {
        SetLastError(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let time = FILETIME::from_u64(value as u64);
    if SetFileTime(file.0, ptr::null(), ptr::null(), &time) == 0 {
        return 0;
    }
    // Some providers may ignore an unsupported timestamp update. Verify
    // through the same handle instead of reporting an unchanged time.
    let Some(stored) = file.modified() else {
        return 0;
    };
    if stored.to_u64() != time.to_u64() {
        SetLastError(err::ERROR_WRITE_PROTECT);
        return 0;
    }
    1
}

pub(in crate::misc) unsafe extern "win64" fn legacy_set_last_write_time<C: PathUnit>(
    path: *const C,
    seconds: i64,
) {
    let Some(ticks) = seconds.checked_mul(TICKS_PER_SECOND) else {
        SetLastError(err::ERROR_INVALID_PARAMETER);
        return;
    };
    C::wide(path, |name| set_last_write_time(name, ticks));
}

// WIN32_FIND_DATAW. Keep the UTF-16 arrays aligned in local storage even
// when the guest supplied odd-addressed destination buffers.
#[repr(C)]
struct FindData {
    attributes: u32,
    times_sizes_reserved: [u32; 10],
    name: [u16; MAX_PATH],
    alternate: [u16; 14],
}

const _: () = {
    assert!(std::mem::size_of::<FindData>() == 592);
    assert!(std::mem::offset_of!(FindData, name) == 44);
};

impl FindData {
    fn new() -> Self {
        Self {
            attributes: 0,
            times_sizes_reserved: [0; 10],
            name: [0; MAX_PATH],
            alternate: [0; 14],
        }
    }

    fn dots(&self) -> bool {
        matches!(self.name[..3], [46, 0, _] | [46, 46, 0])
    }

    unsafe fn publish<C: PathUnit, const LEGACY: bool>(
        &self,
        target: *mut C,
        kind: *mut i32,
    ) -> bool {
        if !C::write_name(target, &self.name) {
            target.write_unaligned(C::default());
            put(kind, unknown::<LEGACY>());
            return false;
        }
        put(kind, file_type::<LEGACY>(self.attributes));
        true
    }

    unsafe fn next(&mut self, handle: HANDLE) -> bool {
        while FindNextFileW(handle, ptr::from_mut(self).cast()) != 0 {
            if !self.dots() {
                return true;
            }
        }
        false
    }
}

pub(in crate::misc) unsafe extern "win64" fn open_dir<C: PathUnit, const LEGACY: bool>(
    target: *mut C,
    directory: *const C,
    error: *mut i32,
    kind: *mut i32,
) -> HANDLE {
    if target.is_null() || directory.is_null() {
        put(error, err::ERROR_INVALID_PARAMETER as i32);
        if !target.is_null() {
            target.write_unaligned(C::default());
        }
        return ptr::null_mut();
    }
    let mut pattern = [0u16; MAX_PATH];
    let valid = C::wide(directory, |input| {
        for i in 0..=MAX_PATH - 3 {
            let ch = input.add(i).read_unaligned();
            if ch == 0 {
                pattern[i] = b'\\' as u16;
                pattern[i + 1] = b'*' as u16;
                return true;
            }
            pattern[i] = ch;
        }
        false
    });
    target.write_unaligned(C::default());
    if !valid {
        put(error, ERROR_BAD_PATHNAME as i32);
        return ptr::null_mut();
    }
    let mut data = FindData::new();
    let handle = FindFirstFileW(pattern.as_ptr(), ptr::from_mut(&mut data).cast());
    if handle == INVALID_HANDLE_VALUE {
        put(error, ERROR_BAD_PATHNAME as i32);
        return ptr::null_mut();
    }
    put(error, 0);
    if data.dots() && !data.next(handle) {
        put(kind, unknown::<LEGACY>());
        FindClose(handle);
        return ptr::null_mut();
    }
    if !data.publish::<C, LEGACY>(target, kind) {
        put(error, GetLastError() as i32);
        FindClose(handle);
        return ptr::null_mut();
    }
    handle
}

pub(in crate::misc) unsafe extern "win64" fn read_dir<C: PathUnit, const LEGACY: bool>(
    target: *mut C,
    handle: HANDLE,
    kind: *mut i32,
) -> *mut C {
    if target.is_null() {
        return ptr::null_mut();
    }
    let mut data = FindData::new();
    if data.next(handle) {
        data.publish::<C, LEGACY>(target, kind);
    } else {
        target.write_unaligned(C::default());
        put(kind, unknown::<LEGACY>());
    }
    target
}

pub(in crate::misc) unsafe extern "win64" fn close_dir(handle: HANDLE) {
    FindClose(handle);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::SetFileAttributesW;
    use crate::strings::{from_ansi, from_wide, to_wide_z};
    use crate::ucrt::errno;
    use std::fs;

    const ROOT: &str = r"Q:\MsvcpFilesystem";
    const MODERN: [&str; 2] = ["msvcp140.dll", "msvcp_win.dll"];
    const LEGACY: [&str; 2] = ["msvcp110.dll", "msvcp120.dll"];

    // Names passed to the Win32 APIs are relative to a private guest mount.
    fn sandbox(run: impl FnOnce(&std::path::Path)) {
        struct Restore(String, Option<String>, i32, u32);
        impl Drop for Restore {
            fn drop(&mut self) {
                crate::path::set_cwd(&self.0);
                crate::process::set_env("TMP", self.1.as_deref());
                errno::set(self.2);
                unsafe { SetLastError(self.3) };
            }
        }
        let restore = Restore(
            crate::path::cwd(),
            crate::process::get_env("TMP"),
            errno::get(),
            unsafe { GetLastError() },
        );
        let dir = std::env::temp_dir().join(format!(
            "rt-msvcp-filesystem-{}-{}",
            std::process::id(),
            unsafe { libc::arc4random() }
        ));
        fs::create_dir(&dir).unwrap();
        let mount = crate::path::tests::scoped_mount_for_test(ROOT, &dir);
        crate::path::set_cwd(ROOT);
        crate::process::set_env("TMP", Some(ROOT));
        errno::set(0x12345678);
        run(&dir);
        assert_eq!(errno::get(), 0x12345678);
        drop(restore);
        drop(mount);
        fs::remove_dir_all(&dir).unwrap();
    }

    unsafe fn load<T: Copy>(dll: &str, name: &str) -> T {
        let address = crate::lookup(dll, name).unwrap_or_else(|| panic!("missing {dll}!{name}"));
        assert!(!address.is_null());
        assert_eq!(std::mem::size_of::<T>(), std::mem::size_of_val(&address));
        std::mem::transmute_copy(&address)
    }

    unsafe fn tr<T: Copy>(dll: &str, name: &str, suffix: &str) -> T {
        load(dll, &format!("?_{name}@sys@tr2@std@@{suffix}"))
    }

    #[repr(align(8))]
    struct Odd<const N: usize>([u8; N]);

    impl<const N: usize> Odd<N> {
        fn new() -> Self {
            Self([0xa5; N])
        }
        fn ptr<T>(&mut self) -> *mut T {
            assert!(std::mem::size_of::<T>() <= N - 2);
            self.0.as_mut_ptr().wrapping_add(1).cast()
        }
        fn check(&self) {
            assert_eq!((self.0[0], self.0[N - 1]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn status_size_and_space_have_versioned_outputs_and_sentinels() {
        type Stat<C> = unsafe extern "win64" fn(*const C, *mut i32) -> i32;
        type Size<C> = unsafe extern "win64" fn(*const C) -> u64;
        type Space<C> = unsafe extern "win64" fn(*mut [u64; 3], *const C) -> *mut [u64; 3];
        sandbox(|dir| unsafe {
            fs::write(dir.join("data"), b"testing").unwrap();
            let mut buffer = Odd::<12>::new();
            let file = buffer.ptr::<u16>();
            for (i, u) in to_wide_z("data").into_iter().enumerate() {
                file.add(i).write_unaligned(u);
            }
            let root = to_wide_z(ROOT);
            let gone = to_wide_z("missing");
            let mut out = Odd::<6>::new();
            let value = out.ptr::<i32>();
            for dll in MODERN {
                let size: Size<u16> = load(dll, "_File_size");
                assert_eq!(size(file), 7);
                assert_eq!(size(root.as_ptr()), 0);
                assert_eq!(size(gone.as_ptr()), u64::MAX);
                assert_eq!(size(ptr::null()), u64::MAX);
                for name in ["_Stat", "_Lstat"] {
                    let status: Stat<u16> = load(dll, name);
                    assert_eq!(status(file, value), 1);
                    assert_eq!(value.read_unaligned(), 0o777);
                    assert_eq!(status(root.as_ptr(), ptr::null_mut()), 2);
                    assert_eq!(SetFileAttributesW(file, FILE_ATTRIBUTE_READONLY), 1);
                    assert_eq!(status(file, value), 1);
                    assert_eq!(value.read_unaligned(), 0o555);
                    assert_eq!(SetFileAttributesW(file, 0x80), 1);
                    let invalid = to_wide_z("bad?name");
                    for missing in [ptr::null(), gone.as_ptr(), invalid.as_ptr()] {
                        value.write_unaligned(-23);
                        assert_eq!(status(missing, value), -1);
                        assert_eq!(value.read_unaligned(), -23);
                    }
                }
            }
            for dll in LEGACY {
                let size: Size<u8> = tr(dll, "File_size", "YA_KPEBD@Z");
                let size_w: Size<u16> = tr(dll, "File_size", "YA_KPEB_W@Z");
                assert_eq!(size(c"data".as_ptr().cast()), 7);
                assert_eq!(size_w(file), 7);
                assert_eq!(size(ptr::null()), 0);
                assert_eq!(size_w(gone.as_ptr()), 0);
                for name in ["Stat", "Lstat"] {
                    let a: Stat<u8> = tr(dll, name, "YA?AW4file_type@123@PEBDAEAH@Z");
                    let w: Stat<u16> = tr(dll, name, "YA?AW4file_type@123@PEB_WAEAH@Z");
                    assert_eq!(a(ptr::null(), value), 0);
                    assert_eq!(value.read_unaligned(), 87);
                    assert_eq!(w(file, value), 2);
                    assert_eq!(value.read_unaligned(), 0);
                    assert_eq!(a(c".".as_ptr().cast(), value), 3);
                    assert_eq!(w(gone.as_ptr(), value), 1);
                    assert_eq!(value.read_unaligned(), 0);
                }
                let space: Space<u8> = tr(dll, "Statvfs", "YA?AUspace_info@123@PEBD@Z");
                let space_w: Space<u16> = tr(dll, "Statvfs", "YA?AUspace_info@123@PEB_W@Z");
                let mut info = Odd::<26>::new();
                let p = info.ptr::<[u64; 3]>();
                assert_eq!(space(p, c".".as_ptr().cast()), p);
                let [cap, free, available] = p.read_unaligned();
                assert!(cap > 0 && cap >= free && free >= available);
                assert_eq!(space_w(p, gone.as_ptr()), p);
                assert_eq!(p.read_unaligned(), [0; 3]);
                assert_eq!(space_w(p, root.as_ptr()), p);
                assert_eq!(p.read_unaligned()[0], cap);
                assert_eq!(space(p, ptr::null()), p);
                assert_eq!(p.read_unaligned(), [0; 3]);
                info.check();
            }
            out.check();
            buffer.check();
        });
    }

    #[test]
    fn local_pipe_status_consumes_one_instance_and_reports_busy() {
        use crate::kernel32::file::CreateNamedPipeW;
        type Stat = unsafe extern "win64" fn(*const u16, *mut i32) -> i32;
        sandbox(|_| unsafe {
            let name = to_wide_z(&format!(
                r"\\.\PiPe\msvcp-status-{}-{}",
                std::process::id(),
                libc::arc4random()
            ));
            let path = name.as_ptr();
            for dll in MODERN.into_iter().chain(LEGACY) {
                let legacy = LEGACY.contains(&dll);
                let resolve = |op| -> Stat {
                    if legacy {
                        tr(dll, op, "YA?AW4file_type@123@PEB_WAEAH@Z")
                    } else {
                        load(dll, &format!("_{op}"))
                    }
                };
                let pipe = CreateNamedPipeW(path, 3, 0, 1, 1024, 1024, 0, ptr::null_mut());
                assert_ne!(pipe, INVALID_HANDLE_VALUE);
                let mut out = -1;
                assert_eq!(resolve("Stat")(path, &mut out), if legacy { 2 } else { 1 });
                assert_eq!(out, if legacy { 0 } else { 0o777 });
                out = -9;
                assert_eq!(resolve("Lstat")(path, &mut out), if legacy { 0 } else { 8 });
                assert_eq!(out, if legacy { 231 } else { -9 });
                assert_eq!(GetLastError(), 231); // ERROR_PIPE_BUSY
                assert_eq!(CloseHandle(pipe), 1);
            }
        });
    }

    #[test]
    fn file_resize_and_timestamp_roundtrips_share_seconds_and_ticks() {
        type Resize = unsafe extern "win64" fn(*const u16, u64) -> i32;
        type Time<C> = unsafe extern "win64" fn(*const C) -> i64;
        type Set = unsafe extern "win64" fn(*const u16, i64) -> i32;
        type SetOld<C> = unsafe extern "win64" fn(*const C, i64);
        sandbox(|dir| unsafe {
            let wide = to_wide_z("data");
            let (file, file_a) = (wide.as_ptr(), c"data".as_ptr().cast());
            let gone = to_wide_z("missing");
            let seconds = 1_670_000_000i64;
            let ticks = seconds * TICKS_PER_SECOND + 1_234_560;
            for dll in MODERN {
                let truncate: Resize = load(dll, "_Resize");
                let get: Time<u16> = load(dll, "_Last_write_time");
                let set: Set = load(dll, "_Set_last_write_time");
                fs::write(dir.join("data"), b"testing").unwrap();
                assert_eq!(truncate(file, 3), 0);
                assert_eq!(fs::read(dir.join("data")).unwrap(), b"tes");
                assert_eq!(truncate(file, 6), 0);
                assert_eq!(fs::read(dir.join("data")).unwrap(), b"tes\0\0\0");
                assert_eq!(truncate(file, u64::MAX), 131);
                assert_eq!(fs::metadata(dir.join("data")).unwrap().len(), 6);
                assert_eq!(truncate(gone.as_ptr(), 0), 2);
                assert_eq!(get(ptr::null()), -1);
                assert_eq!(get(gone.as_ptr()), -1);
                assert_eq!(set(gone.as_ptr(), ticks), 0);
                assert_eq!(set(file, 0), 1);
                assert_eq!(get(file), 0);
                assert_eq!(set(file, ticks), 1);
                assert_eq!(get(file), ticks);
                assert_eq!(set(file, -(EPOCH_DIFF_100NS as i64)), 0);
                assert_eq!(set(file, i64::MAX), 0);
                assert_eq!(get(file), ticks);
                for old in LEGACY {
                    let read: Time<u8> = tr(old, "Last_write_time", "YA_JPEBD@Z");
                    let read_w: Time<u16> = tr(old, "Last_write_time", "YA_JPEB_W@Z");
                    let write: SetOld<u8> = tr(old, "Last_write_time", "YAXPEBD_J@Z");
                    let write_w: SetOld<u16> = tr(old, "Last_write_time", "YAXPEB_W_J@Z");
                    assert_eq!(read(file_a), seconds);
                    assert_eq!(read_w(gone.as_ptr()), 0);
                    assert_eq!(read(ptr::null()), 0);
                    write(file_a, seconds + 42);
                    assert_eq!(read_w(file), seconds + 42);
                    assert_eq!(get(file), (seconds + 42) * TICKS_PER_SECOND);
                    let before_epoch = -3 * TICKS_PER_SECOND - 1;
                    assert_eq!(set(file, before_epoch), 1);
                    assert_eq!(get(file), before_epoch);
                    assert_eq!(read(file_a), -3);
                    write_w(file, seconds);
                    assert_eq!(get(file), seconds * TICKS_PER_SECOND);
                }
            }
        });
    }

    #[test]
    fn file_copy_rename_and_links_preserve_contents_and_identity_on_failure() {
        type Pair<C> = unsafe extern "win64" fn(*const C, *const C) -> i32;
        type Copy = unsafe extern "win64" fn(*const u16, *const u16) -> u32;
        type OldCopy<C> = unsafe extern "win64" fn(*const C, *const C, u8) -> i32;
        type Delete<C> = unsafe extern "win64" fn(*const C) -> i32;
        sandbox(|dir| unsafe {
            let [src, dst, new, hard, sym, invalid, root] =
                ["src", "dst", "new", "hard", "sym", "bad?name", ROOT].map(to_wide_z);
            let (a, b, c) = (src.as_ptr(), dst.as_ptr(), new.as_ptr());
            let (h, s) = (hard.as_ptr(), sym.as_ptr());
            let (source, target) = (c"src".as_ptr().cast(), c"dst".as_ptr().cast());
            fs::write(dir.join("src"), b"one").unwrap();
            for dll in MODERN {
                let copy: Copy = load(dll, "_Copy_file");
                let rename: Pair<u16> = load(dll, "_Rename");
                let same: Pair<u16> = load(dll, "_Equivalent");
                let hardlink: Pair<u16> = load(dll, "_Link");
                let symlink: Pair<u16> = load(dll, "_Symlink");
                let delete: Delete<u16> = load(dll, "_Unlink");
                fs::write(dir.join("dst"), b"two").unwrap();
                assert_eq!(rename(a, a), 0);
                assert_eq!(rename(c, c), 2);
                assert_eq!(rename(a, b), 183);
                assert_eq!(fs::read(dir.join("dst")).unwrap(), b"two");
                assert_eq!(rename(a, invalid.as_ptr()), 123);
                assert_eq!(rename(c, invalid.as_ptr()), 2);
                assert_eq!(rename(ptr::null(), c), 3);
                assert_eq!(copy(ptr::null(), b), 87);
                assert_eq!(GetLastError(), 87);
                assert_eq!(copy(root.as_ptr(), b), 5);
                assert_eq!(GetLastError(), 5);
                assert_eq!(copy(a, b), 0);
                assert_eq!(GetLastError(), 0);
                assert_eq!(fs::read(dir.join("dst")).unwrap(), b"one");
                assert_eq!(same(a, b), 0);
                assert_eq!(same(root.as_ptr(), root.as_ptr()), 1);
                assert_eq!(same(c, c), -1);
                assert_eq!(same(ptr::null(), a), 0);
                assert_eq!(same(a, c), 0);
                assert_eq!(rename(b, c), 0);
                assert_eq!(same(b, b), -1);
                assert_eq!(hardlink(c, h), 0);
                assert_eq!(same(c, h), 1);
                assert_eq!(symlink(c, s), 0);
                assert_eq!(same(h, s), 1);
                let size: unsafe extern "win64" fn(*const u16) -> u64 = load(dll, "_File_size");
                assert_eq!(size(h), 3);
                assert_eq!(size(s), 0);
                assert_eq!(delete(s), 0);
                assert_eq!(delete(h), 0);
                assert_eq!(fs::read(dir.join("new")).unwrap(), b"one");
                assert_eq!(delete(c), 0);
                assert_eq!(delete(c), 2);
                assert_eq!(symlink(c, s), 0);
                assert_eq!(size(s), 0);
                assert_eq!(delete(s), 0);
                assert_eq!(delete(ptr::null()), 3);
                assert_eq!(delete(root.as_ptr()), 5);
            }
            for dll in LEGACY {
                let copy: OldCopy<u8> = tr(dll, "Copy_file", "YAHPEBD0_N@Z");
                let copy_w: OldCopy<u16> = tr(dll, "Copy_file", "YAHPEB_W0_N@Z");
                let rename: Pair<u8> = tr(dll, "Rename", "YAHPEBD0@Z");
                let same: Pair<u16> = tr(dll, "Equivalent", "YAHPEB_W0@Z");
                let hardlink: Pair<u8> = tr(dll, "Link", "YAHPEBD0@Z");
                let symlink: Pair<u8> = tr(dll, "Symlink", "YAHPEBD0@Z");
                let delete: Delete<u8> = tr(dll, "Unlink", "YAHPEBD@Z");
                assert_eq!(copy(source, target, 1), 0);
                fs::write(dir.join("dst"), b"two").unwrap();
                assert_eq!(copy(source, target, 1), 80);
                assert_eq!(fs::read(dir.join("dst")).unwrap(), b"two");
                assert_eq!(copy_w(a, b, 0), 0);
                assert_eq!(fs::read(dir.join("dst")).unwrap(), b"one");
                assert_eq!(rename(ptr::null(), target), 87);
                assert_eq!(rename(source, target), 183);
                assert_eq!(same(root.as_ptr(), root.as_ptr()), -1);
                assert_eq!(delete(target), 0);
                assert_eq!(hardlink(source, target), 0);
                assert_eq!(same(a, b), 1);
                assert_eq!(delete(target), 0);
                assert_eq!(symlink(source, target), 0);
                assert_eq!(same(a, b), 1);
                assert_eq!(delete(target), 0);
                assert_eq!(hardlink(source, ptr::null()), 87);
                assert_eq!(symlink(ptr::null(), target), 87);
            }
        });
    }

    #[test]
    fn current_directory_pointer_bool_and_directory_creation_results() {
        type Get<C> = unsafe extern "win64" fn(*mut C) -> *mut C;
        type GetBool = unsafe extern "win64" fn(*mut u16) -> i32;
        type Change<C> = unsafe extern "win64" fn(*const C) -> u8;
        type Make<C> = unsafe extern "win64" fn(*const C) -> i32;
        sandbox(|dir| unsafe {
            let [base, child, invalid] = [ROOT, "child", "bad?name"].map(to_wide_z);
            let mut wide = Odd::<522>::new();
            let mut narrow = Odd::<262>::new();
            let w = wide.ptr::<u16>();
            let a = narrow.ptr::<u8>();
            for dll in MODERN {
                let get: GetBool = load(dll, "_Current_get");
                let temp: Get<u16> = load(dll, "_Temp_get");
                let set: Change<u16> = load(dll, "_Current_set");
                let make: Make<u16> = load(dll, "_Make_dir");
                let remove: Change<u16> = load(dll, "_Remove_dir");
                assert_eq!(get(w), 1);
                assert_eq!(from_wide(w), ROOT);
                assert_eq!(get(ptr::null_mut()), 0);
                assert_eq!(temp(w), w);
                assert_eq!(from_wide(w), format!("{ROOT}\\"));
                assert_eq!(set(child.as_ptr()), 0);
                assert_eq!(make(invalid.as_ptr()), -1);
                assert_eq!(make(child.as_ptr()), 1);
                assert_eq!(make(child.as_ptr()), 0);
                assert_eq!(set(child.as_ptr()), 1);
                assert_eq!(get(w), 1);
                assert_eq!(from_wide(w), format!("{ROOT}\\child"));
                assert_eq!(set(base.as_ptr()), 1);
                assert_eq!(remove(child.as_ptr()), 1);
                assert_eq!(remove(child.as_ptr()), 0);
            }
            for dll in LEGACY {
                let old = dll == "msvcp110.dll";
                let a_get: Get<u8> = tr(
                    dll,
                    "Current_get",
                    if old {
                        "YAPEADPEAD@Z"
                    } else {
                        "YAPEADAEAY0BAE@D@Z"
                    },
                );
                let w_get: Get<u16> = tr(
                    dll,
                    "Current_get",
                    if old {
                        "YAPEA_WPEA_W@Z"
                    } else {
                        "YAPEA_WAEAY0BAE@_W@Z"
                    },
                );
                let set: Change<u8> = tr(dll, "Current_set", "YA_NPEBD@Z");
                let make: Make<u8> = tr(dll, "Make_dir", "YAHPEBD@Z");
                let remove: Change<u8> = tr(dll, "Remove_dir", "YA_NPEBD@Z");
                let name = c"child".as_ptr().cast();
                assert_eq!(make(ptr::null()), -1);
                assert_eq!(make(name), 1);
                assert_eq!(set(name), 1);
                assert_eq!(a_get(a), a);
                assert_eq!(w_get(w), w);
                assert_eq!(from_ansi(a), format!("{ROOT}\\child"));
                assert_eq!(from_wide(w), from_ansi(a));
                assert_eq!(set(c"..".as_ptr().cast()), 1);
                assert_eq!(remove(name), 1);
                assert_eq!(remove(name), 0);
                assert_eq!(remove(ptr::null()), 0);
            }
            wide.check();
            narrow.check();
            assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
        });
    }

    #[test]
    fn directory_iteration_skips_dots_handles_empty_and_rejects_stale_handles() {
        type Open<C> = unsafe extern "win64" fn(*mut C, *const C, *mut i32, *mut i32) -> HANDLE;
        type Read<C> = unsafe extern "win64" fn(*mut C, HANDLE, *mut i32) -> *mut C;
        type Close = unsafe extern "win64" fn(HANDLE);
        sandbox(|dir| unsafe {
            fs::create_dir(dir.join("nested")).unwrap();
            fs::write(dir.join("水.bin"), b"content").unwrap();
            let [root, nested, missing, long] =
                [ROOT, "nested", "no_dir", &"x".repeat(258)].map(to_wide_z);
            let mut name = Odd::<522>::new();
            let mut output = Odd::<262>::new();
            let mut errbuf = Odd::<6>::new();
            let mut typebuf = Odd::<6>::new();
            let (w, a) = (name.ptr::<u16>(), output.ptr::<u8>());
            let (code, kind) = (errbuf.ptr::<i32>(), typebuf.ptr::<i32>());
            for dll in MODERN.into_iter().chain(LEGACY) {
                let legacy = LEGACY.contains(&dll);
                let vc11 = dll == "msvcp110.dll";
                let (open, read, close): (Open<u16>, Read<u16>, Close) = if legacy {
                    (
                        tr(
                            dll,
                            "Open_dir",
                            if vc11 {
                                "YAPEAXPEA_WPEB_WAEAHAEAW4file_type@123@@Z"
                            } else {
                                "YAPEAXAEAY0BAE@_WPEB_WAEAHAEAW4file_type@123@@Z"
                            },
                        ),
                        tr(
                            dll,
                            "Read_dir",
                            if vc11 {
                                "YAPEA_WPEA_WPEAXAEAW4file_type@123@@Z"
                            } else {
                                "YAPEA_WAEAY0BAE@_WPEAXAEAW4file_type@123@@Z"
                            },
                        ),
                        tr(dll, "Close_dir", "YAXPEAX@Z"),
                    )
                } else {
                    (
                        load(dll, "_Open_dir"),
                        load(dll, "_Read_dir"),
                        load(dll, "_Close_dir"),
                    )
                };
                let eof = if legacy { 0 } else { 8 };
                let regular = if legacy { 2 } else { 1 };
                for path in [&long, &missing] {
                    kind.write_unaligned(-7);
                    w.write_unaligned(0xffff);
                    assert!(open(w, path.as_ptr(), code, kind).is_null());
                    assert_eq!(w.read_unaligned(), 0);
                    assert_eq!(code.read_unaligned(), 161);
                    assert_eq!(kind.read_unaligned(), -7);
                }
                assert!(open(w, nested.as_ptr(), code, kind).is_null());
                assert_eq!(code.read_unaligned(), 0);
                assert_eq!(kind.read_unaligned(), eof);
                let handle = open(w, root.as_ptr(), code, kind);
                assert!(!handle.is_null());
                assert_eq!(code.read_unaligned(), 0);
                let mut entries = Vec::new();
                while w.read_unaligned() != 0 {
                    entries.push((from_wide(w), kind.read_unaligned()));
                    assert!(entries.len() <= 2);
                    assert_eq!(read(w, handle, kind), w);
                }
                entries.sort();
                assert_eq!(
                    entries,
                    [
                        ("nested".to_string(), regular + 1),
                        ("水.bin".to_string(), regular)
                    ]
                );
                assert_eq!(kind.read_unaligned(), eof);
                close(handle);
                kind.write_unaligned(-7);
                assert_eq!(read(w, handle, kind), w);
                assert_eq!(GetLastError(), err::ERROR_INVALID_HANDLE);
                assert_eq!(w.read_unaligned(), 0);
                assert_eq!(kind.read_unaligned(), eof);
                if legacy {
                    let open: Open<u8> = tr(
                        dll,
                        "Open_dir",
                        "YAPEAXAEAY0BAE@DPEBDAEAHAEAW4file_type@123@@Z",
                    );
                    let read: Read<u8> = tr(
                        dll,
                        "Read_dir",
                        if vc11 {
                            "YAPEADPEADPEAXAEAW4file_type@123@@Z"
                        } else {
                            "YAPEADAEAY0BAE@DPEAXAEAW4file_type@123@@Z"
                        },
                    );
                    let handle = open(a, c".".as_ptr().cast(), code, kind);
                    assert!(!handle.is_null());
                    assert_eq!(code.read_unaligned(), 0);
                    let mut narrow = Vec::new();
                    while a.read_unaligned() != 0 {
                        narrow.push((from_ansi(a), kind.read_unaligned()));
                        assert!(narrow.len() <= 2);
                        assert_eq!(read(a, handle, kind), a);
                    }
                    narrow.sort();
                    assert_eq!(narrow, entries);
                    assert_eq!(kind.read_unaligned(), 0);
                    close(handle);
                }
                name.check();
                output.check();
                errbuf.check();
                typebuf.check();
            }
        });
    }
    #[test]
    fn experimental_filesystem_counts_links_changes_only_write_access_and_sets_sentinels() {
        sandbox(|dir| unsafe {
            fs::write(dir.join("sample"), b"one").unwrap();
            fs::hard_link(dir.join("sample"), dir.join("copy")).unwrap();
            let [name, unavailable, root] = ["sample", "bad?name", ROOT].map(to_wide_z);
            for dll in MODERN {
                let links: unsafe extern "win64" fn(*const u16) -> u64 = load(dll, "_Hard_links");
                let chmod: unsafe extern "win64" fn(*const u16, u32) -> i32 = load(dll, "_Chmod");
                let read: unsafe extern "win64" fn(*mut u16, *const u16) -> *mut u16 =
                    load(dll, "_Symlink_get");
                let space: unsafe extern "win64" fn(*mut [u64; 3], *const u16) -> *mut [u64; 3] =
                    load(dll, "_Statvfs");
                let path = name.as_ptr();
                assert_eq!(links(path), 2);
                assert_eq!(links(unavailable.as_ptr()), u64::MAX);
                assert_eq!(chmod(unavailable.as_ptr(), 0o444), -1);
                assert_eq!(chmod(path, 0o555), 0);
                assert_eq!(GetFileAttributesW(path) & FILE_ATTRIBUTE_READONLY, 1);
                assert_eq!(chmod(path, 0o002), 0);
                assert_eq!(GetFileAttributesW(path) & FILE_ATTRIBUTE_READONLY, 0);
                let mut data = Odd::<26>::new();
                let out = data.ptr::<[u64; 3]>();
                assert_eq!(space(out, root.as_ptr()), out);
                let [total, free, available] = out.read_unaligned();
                assert_ne!(total, u64::MAX);
                assert!(total > 0 && total >= free && free >= available);
                assert_eq!(space(out, ptr::null()), out);
                assert_eq!(out.read_unaligned(), [u64::MAX; 3]);
                assert!(space(ptr::null_mut(), path).is_null());
                data.check();
                let mut raw = Odd::<6>::new();
                let dst = raw.ptr::<u16>();
                assert_eq!(read(dst, path), dst);
                assert_eq!(raw.0, [0xa5, 0, 0, 0xa5, 0xa5, 0xa5]);
            }
            assert_eq!(fs::read(dir.join("sample")).unwrap(), b"one");
        });
    }
}
