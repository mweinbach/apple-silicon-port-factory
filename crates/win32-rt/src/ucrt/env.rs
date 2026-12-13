//! ucrt environment (`getenv` & co., `_getcwd`) and filesystem helpers
//! (`_stat64` family, `_access`, `_mkdir`, `remove`, `rename`, ...).
//! Paths are Windows paths mapped through [`crate::path`].
//!
//! Drive, directory, search and secure environment behavior adapted from
//! Wine 12.0-rc2 dlls/msvcrt/{dir,environ,file}.c, LGPL-2.1-or-later.
//! Copyright 1996,1998 Marcus Meissner, 1996 Jukka Iivonen,
//! 1997,2000 Uwe Bonnes, 2000 Jon Griffiths, 2004 Eric Pouech and Juan Lang.

use super::errno::{self, EACCES, EINVAL, ENOENT, ERANGE};
use crate::kernel32::file;
use crate::types::err;
use crate::strings::{cstr_slice, from_ansi, from_wide, wide_vec_unaligned};

// ---------------------------------------------------------------------------
// Environment
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn getenv(name: *const u8) -> *mut u8 {
    if name.is_null() {
        errno::set(EINVAL);
        return std::ptr::null_mut();
    }
    super::runtime::env_value(&from_ansi(name)).map_or(std::ptr::null_mut(), |v| v.0)
}
pub unsafe extern "win64" fn _wgetenv(name: *const u16) -> *mut u16 {
    if name.is_null() {
        errno::set(EINVAL);
        return std::ptr::null_mut();
    }
    super::runtime::env_value(&from_wide(name)).map_or(std::ptr::null_mut(), |v| v.1)
}

fn invalid_env(what: &str) -> i32 {
    errno::set(EINVAL);
    super::runtime::invalid_parameter(what);
    EINVAL
}

unsafe fn getenv_checked<T: Copy + Default>(
    req: *mut usize,
    buf: *mut T,
    len: usize,
    name: *const T,
    lookup: impl FnOnce(*const T) -> Option<Vec<T>>,
) -> i32 {
    if req.is_null() {
        return invalid_env("getenv_s: null length");
    }
    req.write_unaligned(0);
    if buf.is_null() != (len == 0) {
        return invalid_env("getenv_s: invalid buffer size");
    }
    if !buf.is_null() {
        buf.write_unaligned(T::default());
    }
    if name.is_null() {
        return 0;
    }
    let Some(value) = lookup(name) else { return 0 };
    req.write_unaligned(value.len() + 1);
    if len == 0 {
        return 0;
    }
    if len <= value.len() {
        return ERANGE;
    }
    copy_units(buf, &value);
    0
}

unsafe fn dupenv_checked<T: Copy + Default>(
    out: *mut *mut T,
    len: *mut usize,
    name: *const T,
    lookup: impl FnOnce(*const T) -> Option<Vec<T>>,
) -> i32 {
    if out.is_null() || name.is_null() {
        return invalid_env("_dupenv_s: null output or name");
    }
    out.write_unaligned(std::ptr::null_mut());
    if !len.is_null() {
        len.write_unaligned(0);
    }
    let Some(value) = lookup(name) else { return 0 };
    let count = value.len() + 1;
    let ptr = crate::heap::alloc(count * std::mem::size_of::<T>(), false).cast::<T>();
    if ptr.is_null() {
        errno::set(errno::ENOMEM);
        return errno::ENOMEM;
    }
    copy_units(ptr, &value);
    out.write_unaligned(ptr);
    if !len.is_null() {
        len.write_unaligned(count);
    }
    0
}

pub unsafe extern "win64" fn getenv_s(
    req: *mut usize,
    buf: *mut u8,
    n: usize,
    name: *const u8,
) -> i32 {
    getenv_checked(req, buf, n, name, |p| {
        super::runtime::env_value(&from_ansi(p)).map(|(value, _)| cstr_slice(value).to_owned())
    })
}

pub unsafe extern "win64" fn _wgetenv_s(
    req: *mut usize,
    buf: *mut u16,
    n: usize,
    name: *const u16,
) -> i32 {
    getenv_checked(req, buf, n, name, |p| {
        super::runtime::env_value(&from_wide(p)).map(|(_, value)| wide_vec_unaligned(value))
    })
}

pub unsafe extern "win64" fn _dupenv_s(out: *mut *mut u8, len: *mut usize, name: *const u8) -> i32 {
    dupenv_checked(out, len, name, |p| {
        super::runtime::env_value(&from_ansi(p)).map(|(value, _)| cstr_slice(value).to_owned())
    })
}

pub unsafe extern "win64" fn _wdupenv_s(
    out: *mut *mut u16,
    len: *mut usize,
    name: *const u16,
) -> i32 {
    dupenv_checked(out, len, name, |p| {
        super::runtime::env_value(&from_wide(p)).map(|(_, value)| wide_vec_unaligned(value))
    })
}

fn putenv_kv(name: &str, value: &str) -> i32 {
    if name.is_empty() || name.contains('=') {
        errno::set(EINVAL);
        return -1;
    }
    super::runtime::update_env(name, (!value.is_empty()).then_some(value));
    0
}

pub unsafe extern "win64" fn _putenv(s: *const u8) -> i32 {
    if s.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    let s = from_ansi(s);
    match s.split_once('=') {
        Some((k, v)) => putenv_kv(k, v),
        None => {
            errno::set(EINVAL);
            -1
        }
    }
}
pub unsafe extern "win64" fn _wputenv(s: *const u16) -> i32 {
    if s.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    let s = from_wide(s);
    match s.split_once('=') {
        Some((k, v)) => putenv_kv(k, v),
        None => {
            errno::set(EINVAL);
            -1
        }
    }
}
pub unsafe extern "win64" fn _putenv_s(k: *const u8, v: *const u8) -> i32 {
    if k.is_null() || v.is_null() {
        return invalid_env("_putenv_s: null name or value");
    }
    if putenv_kv(&from_ansi(k), &from_ansi(v)) != 0 {
        EINVAL
    } else {
        0
    }
}
pub unsafe extern "win64" fn _wputenv_s(k: *const u16, v: *const u16) -> i32 {
    if k.is_null() || v.is_null() {
        return invalid_env("_wputenv_s: null name or value");
    }
    if putenv_kv(&from_wide(k), &from_wide(v)) != 0 {
        EINVAL
    } else {
        0
    }
}

// ---------------------------------------------------------------------------
// Current directory
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum FileCrt {
    Legacy,
    Vc,
    Ucrt,
}

impl FileCrt {
    fn invalid(self, error: i32, what: &str) -> i32 {
        unsafe { errno::_set_doserrno(0) };
        errno::set(error);
        match self {
            Self::Legacy => {}
            Self::Vc => crate::msvcrt::compat::msvcr120_invalid_parameter(what),
            Self::Ucrt => super::runtime::invalid_parameter(what),
        }
        -1
    }
}

/// Use byte copies even for UTF-16. The guest may put the result at an odd address.
unsafe fn copy_units<T: Copy + Default>(out: *mut T, units: &[T]) {
    std::ptr::copy_nonoverlapping(
        units.as_ptr().cast::<u8>(),
        out.cast::<u8>(),
        std::mem::size_of_val(units),
    );
    out.add(units.len()).write_unaligned(T::default());
}

unsafe fn dir_result<T: Copy + Default>(units: &[T], buf: *mut T, max: i32) -> *mut T {
    let need = units.len() + 1;
    let capacity = max.max(0) as usize;
    let out = if buf.is_null() {
        let bytes = capacity.max(need) * std::mem::size_of::<T>();
        let ptr = crate::heap::alloc(bytes, false).cast::<T>();
        if ptr.is_null() {
            errno::set(errno::ENOMEM);
            return ptr;
        }
        ptr
    } else if capacity < need {
        errno::set(ERANGE);
        return std::ptr::null_mut();
    } else {
        buf
    };
    if buf.is_null() {
        copy_units(out, units);
    } else {
        // Stage only the produced string. A caller may supply a large count
        // even when the result fits exactly beside a protected guest page.
        let width = std::mem::size_of::<T>();
        let bytes = std::slice::from_raw_parts(units.as_ptr().cast::<u8>(), units.len() * width);
        use crate::kernel32::memory;
        if !memory::guest_io_accessible(out as usize, need * width, true)
            || memory::write_guest_io_bytes(out.cast(), bytes).is_err()
            || memory::write_guest_io_bytes(out.add(units.len()).cast(), &[0; 2][..width]).is_err()
        {
            errno::set(errno::EFAULT);
            return std::ptr::null_mut();
        }
    }
    out
}

unsafe fn directory_string<T>(s: &str, buf: *mut T, max: i32) -> *mut T {
    if std::mem::size_of::<T>() == 1 {
        dir_result(s.as_bytes(), buf.cast(), max).cast()
    } else {
        dir_result(&s.encode_utf16().collect::<Vec<_>>(), buf.cast(), max).cast()
    }
}

pub unsafe extern "win64" fn _getcwd(buf: *mut u8, max: i32) -> *mut u8 {
    getdcwd_impl(FileCrt::Ucrt, 0, buf, max)
}

pub unsafe extern "win64" fn _wgetcwd(buf: *mut u16, max: i32) -> *mut u16 {
    getdcwd_impl(FileCrt::Ucrt, 0, buf, max)
}

pub unsafe extern "win64" fn _getdrives() -> u32 {
    file::GetLogicalDrives()
}

pub unsafe extern "win64" fn _getdrive() -> i32 {
    let cwd = crate::path::cwd();
    let bytes = cwd.as_bytes();
    if bytes.get(1) == Some(&b':') && bytes[0].is_ascii_alphabetic() {
        (bytes[0].to_ascii_uppercase() - b'A' + 1) as i32
    } else {
        0
    }
}

unsafe fn drive_directory(drive: i32) -> Option<String> {
    if drive == 0 || drive == _getdrive() {
        return Some(crate::path::cwd());
    }
    if !(1..=26).contains(&drive) || _getdrives() & (1 << (drive - 1)) == 0 {
        errno::set(EACCES);
        return None;
    }
    Some(format!("{}:\\", (b'@' + drive as u8) as char))
}

unsafe fn getdcwd_impl<T>(crt: FileCrt, drive: i32, buf: *mut T, max: i32) -> *mut T {
    // Asking the CRT to allocate the result with no minimum size is valid.
    if crt != FileCrt::Legacy && (max < 0 || (max == 0 && !buf.is_null())) {
        crt.invalid(EINVAL, "_getdcwd: invalid buffer length");
        return std::ptr::null_mut();
    }
    let Some(s) = drive_directory(drive) else {
        crt.invalid(EACCES, "_getdcwd: unavailable drive");
        return std::ptr::null_mut();
    };
    directory_string(&s, buf, max)
}

pub unsafe extern "win64" fn _getdcwd(drive: i32, buf: *mut u8, max: i32) -> *mut u8 {
    getdcwd_impl(FileCrt::Ucrt, drive, buf, max)
}

pub unsafe extern "win64" fn _wgetdcwd(drive: i32, buf: *mut u16, max: i32) -> *mut u16 {
    getdcwd_impl(FileCrt::Ucrt, drive, buf, max)
}

// Wine dlls/msvcrt/errno.c, msvcrt_set_errno. Preserve both CRT error slots.
unsafe fn dir_error(code: u32) -> u32 {
    errno::_set_doserrno(code);
    errno::set(match code {
        err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND | err::ERROR_NO_MORE_FILES
        | 15 /* ERROR_INVALID_DRIVE */ => ENOENT,
        err::ERROR_INVALID_HANDLE => errno::EBADF,
        err::ERROR_TOO_MANY_OPEN_FILES => errno::EMFILE,
        err::ERROR_ACCESS_DENIED | err::ERROR_SHARING_VIOLATION => EACCES,
        err::ERROR_OUTOFMEMORY | err::ERROR_NOT_ENOUGH_MEMORY => errno::ENOMEM,
        _ => EINVAL,
    });
    code
}

pub unsafe extern "win64" fn _chdrive(drive: i32) -> i32 {
    if !(1..=26).contains(&drive) {
        dir_error(15);
        if drive <= 0 {
            errno::set(EACCES);
        }
        return -1;
    }
    let Some(dir) = drive_directory(drive) else {
        dir_error(15);
        return -1;
    };
    let wide = crate::strings::to_wide_z(&dir);
    if file::SetCurrentDirectoryW(wide.as_ptr()) == 0 {
        dir_error(crate::teb::last_error());
        return -1;
    }
    0
}

pub unsafe extern "win64" fn _getdiskfree(drive: u32, out: *mut u32) -> u32 {
    getdiskfree_impl(FileCrt::Ucrt, drive, out)
}

unsafe fn getdiskfree_impl(crt: FileCrt, drive: u32, out: *mut u32) -> u32 {
    if drive > 26 || out.is_null() {
        if crt == FileCrt::Legacy {
            return err::ERROR_INVALID_PARAMETER;
        }
        crt.invalid(EINVAL, "_getdiskfree: invalid drive or output");
        return EINVAL as u32;
    }
    let root = [(b'@' as u32 + drive) as u16, b':' as u16, b'\\' as u16, 0];
    let dir = if drive == 0 {
        std::ptr::null()
    } else {
        root.as_ptr()
    };
    let (mut sectors, mut bytes, mut free, mut total) = (0, 0, 0, 0);
    if file::GetDiskFreeSpaceW(dir, &mut sectors, &mut bytes, &mut free, &mut total) == 0 {
        return dir_error(crate::teb::last_error());
    }
    // _diskfree_t reverses the order used by GetDiskFreeSpaceW.
    let mut fields = [0u8; 16];
    for (field, n) in fields.chunks_exact_mut(4).zip([total, free, sectors, bytes]) {
        field.copy_from_slice(&n.to_le_bytes());
    }
    use crate::kernel32::memory;
    if !memory::guest_io_accessible(out as usize, fields.len(), true)
        || memory::write_guest_io_bytes(out.cast(), &fields).is_err()
    {
        errno::set(errno::EFAULT);
        return errno::EFAULT as u32;
    }
    0
}

#[derive(Clone, Copy)]
enum FindLayout {
    Time32,
    Time32Size64,
    Time64Size32,
    Time64Size64,
}

// Convert the shared WIN32_FIND_DATA prefix and a name at offset 44 to the
// four layouts in Wine include/msvcrt/corecrt_io.h. Do not overwrite the
// alignment gap before time_create or the tail after the terminating NUL.
unsafe fn write_find_data(
    data: *const u8,
    dst: *mut u8,
    wide: bool,
    layout: FindLayout,
    crt: FileCrt,
) -> bool {
    use crate::kernel32::memory;
    let mut record = [0u8; 560];
    let out = record.as_mut_ptr();
    let attrs = data.cast::<u32>().read_unaligned();
    out.cast::<u32>().write_unaligned(if attrs == 0x80 { 0 } else { attrs });
    let time32 = matches!(layout, FindLayout::Time32 | FindLayout::Time32Size64);
    let maximum = if time32 { i32::MAX as i64 } else { super::time::MAX_TIME64 };
    for i in 0..3 {
        let ticks = data.add(4 + 8 * i).cast::<u64>().read_unaligned();
        let mut seconds = (ticks / 10_000_000) as i64 - 11_644_473_600;
        if crt == FileCrt::Ucrt && !(0..=maximum).contains(&seconds) {
            seconds = -1;
        }
        if time32 {
            out.add(4 + 4 * i).cast::<i32>().write_unaligned(seconds as i32);
        } else {
            out.add(8 + 8 * i).cast::<i64>().write_unaligned(seconds);
        }
    }
    let low = data.add(32).cast::<u32>().read_unaligned();
    let size_offset = if time32 { 16 } else { 32 };
    let name_offset = match layout {
        FindLayout::Time32 | FindLayout::Time64Size32 => {
            out.add(size_offset).cast::<u32>().write_unaligned(low);
            size_offset + 4
        }
        FindLayout::Time32Size64 | FindLayout::Time64Size64 => {
            let high = data.add(28).cast::<u32>().read_unaligned();
            out.add(size_offset)
                .cast::<u64>()
                .write_unaligned((high as u64) << 32 | low as u64);
            size_offset + 8
        }
    };
    let name = data.add(44);
    let unit = if wide { 2 } else { 1 };
    let len = (0..260).find(|&i| {
        if wide {
            name.cast::<u16>().add(i).read_unaligned() == 0
        } else {
            *name.add(i) == 0
        }
    });
    let Some(len) = len else {
        errno::set(ERANGE);
        return false;
    };
    let bytes = (len + 1) * unit;
    let end = name_offset + bytes;
    std::ptr::copy_nonoverlapping(name, out.add(name_offset), bytes);
    let ok = memory::guest_io_accessible(dst as usize, end, true)
        && if time32 {
            memory::write_guest_io_bytes(dst, &record[..end]).is_ok()
        } else {
            memory::write_guest_io_bytes(dst, &record[..4]).is_ok()
                && memory::write_guest_io_bytes(dst.add(8), &record[8..end]).is_ok()
        };
    if !ok {
        errno::set(errno::EFAULT);
    }
    ok
}

fn find_error(crt: FileCrt) -> i32 {
    let error = crate::teb::last_error();
    if crt == FileCrt::Ucrt {
        errno::set(match error {
            err::ERROR_NO_MORE_FILES | err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND => ENOENT,
            err::ERROR_NOT_ENOUGH_MEMORY => errno::ENOMEM,
            _ => EINVAL,
        });
    } else {
        unsafe { dir_error(error) };
    }
    -1
}

unsafe fn find_first<T>(crt: FileCrt, spec: *const T, out: *mut u8, layout: FindLayout) -> isize {
    if spec.is_null() || out.is_null() {
        return crt.invalid(EINVAL, "_findfirst: null pattern or output") as isize;
    }
    let Some(pattern) = file_path(spec) else { return -1 };
    let mut storage = [0u64; 592 / 8];
    let data = storage.as_mut_ptr().cast::<u8>();
    let wide = std::mem::size_of::<T>() == 2;
    let handle = if wide {
        let text = crate::strings::to_wide_z(&pattern);
        file::FindFirstFileW(text.as_ptr(), data)
    } else {
        let mut text = pattern.into_bytes();
        text.push(0);
        file::FindFirstFileA(text.as_ptr(), data)
    };
    if handle == file::INVALID_HANDLE_VALUE {
        return find_error(crt) as isize;
    }
    if !write_find_data(data, out, wide, layout, crt) {
        file::FindClose(handle);
        return -1;
    }
    handle as isize
}

unsafe fn find_next(crt: FileCrt, handle: isize, out: *mut u8, wide: bool, layout: FindLayout) -> i32 {
    if out.is_null() || (crt != FileCrt::Legacy && matches!(handle, 0 | -1)) {
        return crt.invalid(EINVAL, "_findnext: invalid handle or null output");
    }
    let mut storage = [0u64; 592 / 8];
    let data = storage.as_mut_ptr().cast::<u8>();
    let ok = if wide {
        file::FindNextFileW(handle as _, data)
    } else {
        file::FindNextFileA(handle as _, data)
    };
    if ok == 0 {
        return find_error(crt);
    }
    if !write_find_data(data, out, wide, layout, crt) {
        return -1;
    }
    0
}

unsafe fn find_close(crt: FileCrt, handle: isize) -> i32 {
    if file::FindClose(handle as _) == 0 {
        if crt == FileCrt::Ucrt {
            errno::set(ENOENT);
        } else {
            dir_error(crate::teb::last_error());
        }
        return -1;
    }
    0
}

pub unsafe extern "win64" fn _findclose(handle: isize) -> i32 {
    find_close(FileCrt::Ucrt, handle)
}

pub unsafe extern "win64" fn _findfirst32(spec: *const u8, out: *mut u8) -> isize {
    find_first(FileCrt::Ucrt, spec, out, FindLayout::Time32)
}
pub unsafe extern "win64" fn _findnext32(handle: isize, out: *mut u8) -> i32 {
    find_next(FileCrt::Ucrt, handle, out, false, FindLayout::Time32)
}

pub unsafe extern "win64" fn _findfirst32i64(spec: *const u8, out: *mut u8) -> isize {
    find_first(FileCrt::Ucrt, spec, out, FindLayout::Time32Size64)
}
pub unsafe extern "win64" fn _findnext32i64(handle: isize, out: *mut u8) -> i32 {
    find_next(FileCrt::Ucrt, handle, out, false, FindLayout::Time32Size64)
}

pub unsafe extern "win64" fn _findfirst64i32(spec: *const u8, out: *mut u8) -> isize {
    find_first(FileCrt::Ucrt, spec, out, FindLayout::Time64Size32)
}
pub unsafe extern "win64" fn _findnext64i32(handle: isize, out: *mut u8) -> i32 {
    find_next(FileCrt::Ucrt, handle, out, false, FindLayout::Time64Size32)
}

pub unsafe extern "win64" fn _findfirst64(spec: *const u8, out: *mut u8) -> isize {
    find_first(FileCrt::Ucrt, spec, out, FindLayout::Time64Size64)
}
pub unsafe extern "win64" fn _findnext64(handle: isize, out: *mut u8) -> i32 {
    find_next(FileCrt::Ucrt, handle, out, false, FindLayout::Time64Size64)
}

pub unsafe extern "win64" fn _wfindfirst32(spec: *const u16, out: *mut u8) -> isize {
    find_first(FileCrt::Ucrt, spec, out, FindLayout::Time32)
}
pub unsafe extern "win64" fn _wfindnext32(handle: isize, out: *mut u8) -> i32 {
    find_next(FileCrt::Ucrt, handle, out, true, FindLayout::Time32)
}

pub unsafe extern "win64" fn _wfindfirst32i64(spec: *const u16, out: *mut u8) -> isize {
    find_first(FileCrt::Ucrt, spec, out, FindLayout::Time32Size64)
}
pub unsafe extern "win64" fn _wfindnext32i64(handle: isize, out: *mut u8) -> i32 {
    find_next(FileCrt::Ucrt, handle, out, true, FindLayout::Time32Size64)
}

pub unsafe extern "win64" fn _wfindfirst64i32(spec: *const u16, out: *mut u8) -> isize {
    find_first(FileCrt::Ucrt, spec, out, FindLayout::Time64Size32)
}
pub unsafe extern "win64" fn _wfindnext64i32(handle: isize, out: *mut u8) -> i32 {
    find_next(FileCrt::Ucrt, handle, out, true, FindLayout::Time64Size32)
}

pub unsafe extern "win64" fn _wfindfirst64(spec: *const u16, out: *mut u8) -> isize {
    find_first(FileCrt::Ucrt, spec, out, FindLayout::Time64Size64)
}
pub unsafe extern "win64" fn _wfindnext64(handle: isize, out: *mut u8) -> i32 {
    find_next(FileCrt::Ucrt, handle, out, true, FindLayout::Time64Size64)
}

// Keep mutations in kernel32. In particular, the file APIs reserve delete
// access against existing CRT and Win32 opens and maintain link identity.
fn path_failure(error: u32) -> i32 {
    super::process::dosmaperr(error);
    -1
}

// Lexical expansion treats empty input as a request for the guest CWD.
// File operations must reject it before the VFS could act on that directory.
fn file_path<T>(p: *const T) -> Option<String> {
    let name = path_operand(p)?;
    if name.is_empty() {
        path_failure(err::ERROR_PATH_NOT_FOUND);
        return None;
    }
    Some(name)
}

fn path_operand<T>(p: *const T) -> Option<String> {
    if p.is_null() {
        path_failure(err::ERROR_INVALID_PARAMETER);
        return None;
    }
    match super::process::path_string(p) {
        Ok(name) => Some(name),
        Err(e) => {
            let (win, crt) = match e {
                errno::EFAULT => (err::ERROR_NOACCESS, errno::EFAULT),
                errno::E2BIG => (206 /* ERROR_FILENAME_EXCED_RANGE */, errno::ENAMETOOLONG),
                errno::EILSEQ => (err::ERROR_NO_UNICODE_TRANSLATION, errno::EILSEQ),
                _ => (err::ERROR_NOT_ENOUGH_MEMORY, errno::ENOMEM),
            };
            super::process::dosmaperr(win);
            errno::set(crt);
            None
        }
    }
}

fn chdir_checked<T>(p: *const T, invalid: fn(&str)) -> i32 {
    if p.is_null() {
        super::process::dosmaperr(0);
        invalid("_chdir: null directory");
        return -1;
    }
    let Some(name) = file_path(p) else { return -1 };
    let wide = crate::strings::to_wide_z(&name);
    if unsafe { file::SetCurrentDirectoryW(wide.as_ptr()) } == 0 {
        return path_failure(crate::teb::last_error());
    }
    0
}

pub(crate) unsafe fn chdir_impl(p: *const u8, invalid: fn(&str)) -> i32 {
    chdir_checked(p, invalid)
}
pub(crate) unsafe fn wchdir_impl(p: *const u16, invalid: fn(&str)) -> i32 {
    chdir_checked(p, invalid)
}
pub unsafe extern "win64" fn _chdir(p: *const u8) -> i32 {
    chdir_impl(p, super::runtime::invalid_parameter)
}
pub unsafe extern "win64" fn _wchdir(p: *const u16) -> i32 {
    wchdir_impl(p, super::runtime::invalid_parameter)
}

// ---------------------------------------------------------------------------
// stat family
// ---------------------------------------------------------------------------

struct StatInfo {
    mode: u16,
    nlink: u16,
    size: i64,
    atime: i64,
    mtime: i64,
    ctime: i64,
    rdev_dev: u32,
}

impl StatInfo {
    fn device(fd: i32, pipe: Option<u32>) -> Self {
        Self {
            mode: if pipe.is_some() { 0x1000 } else { 0x2000 },
            nlink: 1,
            size: pipe.unwrap_or_default() as i64,
            atime: 0,
            mtime: 0,
            ctime: 0,
            rdev_dev: fd as u32,
        }
    }

    fn disk(
        crt: FileCrt,
        attrs: u32,
        size: i64,
        times: file::Times,
        path: Option<&str>,
        links: u16,
    ) -> Self {
        let directory = attrs & file::FILE_ATTRIBUTE_DIRECTORY != 0;
        let mut mode = if directory { 0x4000 | 0o111 } else { 0x8000 };
        mode |= if attrs & file::FILE_ATTRIBUTE_READONLY == 0 { 0o666 } else { 0o444 };
        let mut drive = 0;
        if let Some(path) = path {
            let bytes = path.as_bytes();
            drive = if bytes.get(1) == Some(&b':') && bytes[0].is_ascii_alphabetic() {
                u32::from(bytes[0].to_ascii_uppercase() - b'A')
            } else {
                (unsafe { _getdrive() } - 1) as u32
            };
            if let Some((_, ext)) = path.rsplit_once('.') {
                if ["exe", "com", "bat", "cmd"].iter().any(|e| ext.eq_ignore_ascii_case(e)) {
                    mode |= 0o111;
                }
            }
        }
        let seconds = |t: u64| {
            (t as i128 - crate::types::EPOCH_DIFF_100NS as i128).div_euclid(10_000_000) as i64
        };
        let mtime = if times.write == 0 { 0 } else { seconds(times.write) };
        Self {
            mode,
            // The UCRT stat record uses one link for disk files. Legacy
            // _fstat uses the actual count from FileStandardInformation.
            nlink: if crt == FileCrt::Ucrt || path.is_some() { 1 } else { links },
            size: if directory { 0 } else { size },
            atime: if times.access == 0 { mtime } else { seconds(times.access) },
            ctime: if crt == FileCrt::Ucrt && times.create != 0 {
                seconds(times.create)
            } else {
                mtime
            },
            mtime,
            rdev_dev: drive,
        }
    }
}

fn stat_path(crt: FileCrt, win: &str) -> Result<StatInfo, u32> {
    let win = win.trim_end_matches(' ');
    let bytes = win.as_bytes();
    let slash = win.ends_with(['\\', '/']);
    if bytes.is_empty() || (bytes.len() == 2 && bytes[1] == b':')
        || (crt != FileCrt::Ucrt && slash && bytes.len() > 1 && bytes[bytes.len() - 2] != b':')
    {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    if crt == FileCrt::Ucrt && crate::path::device_name(win).is_some() {
        // A CON alias is usable only while the guest has a console.
        const FILE_READ_ATTRIBUTES: u32 = 0x80;
        const OPEN_EXISTING: u32 = 3;
        let handle = file::create_file(win, FILE_READ_ATTRIBUTES, OPEN_EXISTING, 0)?;
        let kind = unsafe { file::GetFileType(handle) };
        unsafe { crate::kernel32::threads::CloseHandle(handle) };
        return if kind == 2 /* FILE_TYPE_CHAR */ {
            Ok(StatInfo::device(-1, None))
        } else {
            Err(err::ERROR_FILE_NOT_FOUND)
        };
    }
    let (attrs, metadata) = file::win_attrs(win)?;
    if slash && attrs & file::FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    Ok(StatInfo::disk(crt, attrs, metadata.len() as i64, file::meta_times(&metadata), Some(win), 1))
}

fn stat_fd(crt: FileCrt, fd: i32) -> Result<StatInfo, i32> {
    use super::stdio::DescriptorStat;
    Ok(match super::stdio::descriptor_stat(fd)? {
        DescriptorStat::Character => StatInfo::device(fd, None),
        DescriptorStat::Pipe(bytes) => {
            StatInfo::device(fd, Some(if crt == FileCrt::Ucrt { bytes } else { 0 }))
        }
        DescriptorStat::Disk(st) => StatInfo::disk(
            crt, file::stat_attrs(&st, ""), st.st_size, file::stat_times(&st), None, st.st_nlink as u16,
        ),
    })
}

#[derive(Clone, Copy)]
enum Layout {
    S64,    // _stat64: size i64 @24, times i64 @32
    S64i32, // _stat64i32: size i32 @20, times i64 @24
    S32i64, // _stat32i64: size i64 @24, times i32 @32
    S32,    // _stat32: size i32 @20, times i32 @24
}

impl Layout {
    fn size(self) -> usize {
        match self {
            Self::S64 => 56,
            Self::S64i32 | Self::S32i64 => 48,
            Self::S32 => 36,
        }
    }

    fn init(self, crt: FileCrt, out: *mut u8) -> bool {
        use crate::kernel32::memory;
        if out.is_null() {
            crt.invalid(EINVAL, "_stat: null output");
            return false;
        }
        // The UCRT clears the result before checking the path or descriptor.
        // Older CRTs leave failed query buffers intact.
        if !memory::guest_io_accessible(out as usize, self.size(), true)
            || (crt == FileCrt::Ucrt
                && unsafe { memory::write_guest_io_bytes(out, &[0; 56][..self.size()]) }.is_err())
        {
            errno::set(errno::EFAULT);
            return false;
        }
        true
    }

    fn write(self, crt: FileCrt, out: *mut u8, info: StatInfo) -> i32 {
        let wide_size = matches!(self, Self::S64 | Self::S32i64);
        let wide_time = matches!(self, Self::S64 | Self::S64i32);
        if crt == FileCrt::Ucrt && (info.size < 0 || (!wide_size && info.size > i32::MAX as i64)) {
            errno::set(errno::EOVERFLOW);
            return -1;
        }
        let mut record = [0u8; 56];
        record[0..4].copy_from_slice(&info.rdev_dev.to_le_bytes());
        record[6..8].copy_from_slice(&info.mode.to_le_bytes());
        record[8..10].copy_from_slice(&info.nlink.to_le_bytes());
        record[16..20].copy_from_slice(&info.rdev_dev.to_le_bytes());
        let mut offset = if wide_size {
            record[24..32].copy_from_slice(&info.size.to_le_bytes());
            32
        } else {
            record[20..24].copy_from_slice(&(info.size as i32).to_le_bytes());
            24
        };
        let last_time = if wide_time { super::time::MAX_TIME64 } else { i32::MAX as i64 };
        for mut t in [info.atime, info.mtime, info.ctime] {
            if crt == FileCrt::Ucrt && !(0..=last_time).contains(&t) {
                t = -1;
            }
            let count = if wide_time { 8 } else { 4 };
            record[offset..offset + count].copy_from_slice(&t.to_le_bytes()[..count]);
            offset += count;
        }
        if unsafe { crate::kernel32::memory::write_guest_io_bytes(out, &record[..self.size()]) }.is_err() {
            errno::set(errno::EFAULT);
            return -1;
        }
        0
    }
}

fn stat_impl<T>(crt: FileCrt, path: *const T, out: *mut u8, layout: Layout) -> i32 {
    if !layout.init(crt, out) {
        return -1;
    }
    if path.is_null() {
        return crt.invalid(EINVAL, "_stat: null path");
    }
    let Some(win) = file_path(path) else { return -1 };
    match stat_path(crt, &win) {
        Ok(info) => layout.write(crt, out, info),
        Err(e) => {
            path_failure(e);
            errno::set(ENOENT);
            -1
        }
    }
}

fn fstat_impl(crt: FileCrt, fd: i32, out: *mut u8, layout: Layout) -> i32 {
    if !layout.init(crt, out) {
        return -1;
    }
    match stat_fd(crt, fd) {
        Ok(info) => layout.write(crt, out, info),
        // -2 is the reserved descriptor for an unattached standard stream.
        Err(errno::EBADF) if fd != -2 => crt.invalid(errno::EBADF, "_fstat: invalid descriptor"),
        Err(e) => {
            unsafe { errno::_set_doserrno(0) };
            errno::set(e);
            -1
        }
    }
}

macro_rules! stat_fns {
    ($crt:expr; $($name:ident, $wname:ident, $fname:ident => $layout:expr;)*) => {$(
        pub unsafe extern "win64" fn $name(path: *const u8, buf: *mut u8) -> i32 {
            stat_impl($crt, path, buf, $layout)
        }
        pub unsafe extern "win64" fn $wname(path: *const u16, buf: *mut u8) -> i32 {
            stat_impl($crt, path, buf, $layout)
        }
        pub unsafe extern "win64" fn $fname(fd: i32, buf: *mut u8) -> i32 {
            fstat_impl($crt, fd, buf, $layout)
        }
    )*};
}

pub unsafe extern "win64" fn _stat64(path: *const u8, buf: *mut u8) -> i32 {
    stat_impl(FileCrt::Ucrt, path, buf, Layout::S64)
}
pub unsafe extern "win64" fn _wstat64(path: *const u16, buf: *mut u8) -> i32 {
    stat_impl(FileCrt::Ucrt, path, buf, Layout::S64)
}
pub unsafe extern "win64" fn _fstat64(fd: i32, buf: *mut u8) -> i32 {
    fstat_impl(FileCrt::Ucrt, fd, buf, Layout::S64)
}

pub unsafe extern "win64" fn _stat64i32(path: *const u8, buf: *mut u8) -> i32 {
    stat_impl(FileCrt::Ucrt, path, buf, Layout::S64i32)
}
pub unsafe extern "win64" fn _wstat64i32(path: *const u16, buf: *mut u8) -> i32 {
    stat_impl(FileCrt::Ucrt, path, buf, Layout::S64i32)
}
pub unsafe extern "win64" fn _fstat64i32(fd: i32, buf: *mut u8) -> i32 {
    fstat_impl(FileCrt::Ucrt, fd, buf, Layout::S64i32)
}

pub unsafe extern "win64" fn _stat32i64(path: *const u8, buf: *mut u8) -> i32 {
    stat_impl(FileCrt::Ucrt, path, buf, Layout::S32i64)
}
pub unsafe extern "win64" fn _wstat32i64(path: *const u16, buf: *mut u8) -> i32 {
    stat_impl(FileCrt::Ucrt, path, buf, Layout::S32i64)
}
pub unsafe extern "win64" fn _fstat32i64(fd: i32, buf: *mut u8) -> i32 {
    fstat_impl(FileCrt::Ucrt, fd, buf, Layout::S32i64)
}

pub unsafe extern "win64" fn _stat32(path: *const u8, buf: *mut u8) -> i32 {
    stat_impl(FileCrt::Ucrt, path, buf, Layout::S32)
}
pub unsafe extern "win64" fn _wstat32(path: *const u16, buf: *mut u8) -> i32 {
    stat_impl(FileCrt::Ucrt, path, buf, Layout::S32)
}
pub unsafe extern "win64" fn _fstat32(fd: i32, buf: *mut u8) -> i32 {
    fstat_impl(FileCrt::Ucrt, fd, buf, Layout::S32)
}

// The older CRTs use an errno-only or process-wide validation callback.
// Keeping the choice explicit also covers re-entry from a guest handler.
macro_rules! legacy_file_queries {
    ($crt:expr;
     $cwd:ident, $wcwd:ident, $dcwd:ident, $wdcwd:ident, $free:ident, $chmod:ident, $wchmod:ident, $close:ident;
     $($first:ident, $next:ident, $unit:ty, $layout:ident;)*) => {
        pub unsafe extern "win64" fn $cwd(out: *mut u8, max: i32) -> *mut u8 {
            super::getdcwd_impl($crt, 0, out, max)
        }
        pub unsafe extern "win64" fn $wcwd(out: *mut u16, max: i32) -> *mut u16 {
            super::getdcwd_impl($crt, 0, out, max)
        }
        pub unsafe extern "win64" fn $dcwd(drive: i32, out: *mut u8, max: i32) -> *mut u8 {
            super::getdcwd_impl($crt, drive, out, max)
        }
        pub unsafe extern "win64" fn $wdcwd(drive: i32, out: *mut u16, max: i32) -> *mut u16 {
            super::getdcwd_impl($crt, drive, out, max)
        }
        pub unsafe extern "win64" fn $free(drive: u32, out: *mut u32) -> u32 {
            super::getdiskfree_impl($crt, drive, out)
        }
        pub unsafe extern "win64" fn $chmod(path: *const u8, flags: i32) -> i32 {
            super::chmod_impl($crt, path, flags)
        }
        pub unsafe extern "win64" fn $wchmod(path: *const u16, flags: i32) -> i32 {
            super::chmod_impl($crt, path, flags)
        }
        pub unsafe extern "win64" fn $close(handle: isize) -> i32 {
            super::find_close($crt, handle)
        }
        $(
            pub unsafe extern "win64" fn $first(spec: *const $unit, out: *mut u8) -> isize {
                super::find_first($crt, spec, out, super::FindLayout::$layout)
            }
            pub unsafe extern "win64" fn $next(handle: isize, out: *mut u8) -> i32 {
                super::find_next(
                    $crt, handle, out, std::mem::size_of::<$unit>() == 2, super::FindLayout::$layout,
                )
            }
        )*
    };
}

pub(crate) mod legacy_stats {
    use super::{fstat_impl, stat_impl, Layout, FileCrt};
    stat_fns! {
        FileCrt::Legacy;
        _stat64, _wstat64, _fstat64 => Layout::S64;
        _stat64i32, _wstat64i32, _fstat64i32 => Layout::S64i32;
    }
    legacy_file_queries! {
        FileCrt::Legacy;
        _getcwd, _wgetcwd, _getdcwd, _wgetdcwd, _getdiskfree, _chmod, _wchmod, _findclose;
        _findfirst32, _findnext32, u8, Time32;
        _findfirst64i32, _findnext64i32, u8, Time64Size32;
        _findfirst64, _findnext64, u8, Time64Size64;
        _wfindfirst32, _wfindnext32, u16, Time32;
        _wfindfirst64i32, _wfindnext64i32, u16, Time64Size32;
        _wfindfirst64, _wfindnext64, u16, Time64Size64;
    }
}

pub(crate) mod vc_stats {
    use super::{fstat_impl, stat_impl, Layout, FileCrt};
    stat_fns! {
        FileCrt::Vc;
        _stat64, _wstat64, _fstat64 => Layout::S64;
        _stat64i32, _wstat64i32, _fstat64i32 => Layout::S64i32;
        _stat32i64, _wstat32i64, _fstat32i64 => Layout::S32i64;
        _stat32, _wstat32, _fstat32 => Layout::S32;
    }
    legacy_file_queries! {
        FileCrt::Vc;
        _getcwd, _wgetcwd, _getdcwd, _wgetdcwd, _getdiskfree, _chmod, _wchmod, _findclose;
        _findfirst32, _findnext32, u8, Time32;
        _findfirst32i64, _findnext32i64, u8, Time32Size64;
        _findfirst64i32, _findnext64i32, u8, Time64Size32;
        _findfirst64, _findnext64, u8, Time64Size64;
        _wfindfirst32, _wfindnext32, u16, Time32;
        _wfindfirst32i64, _wfindnext32i64, u16, Time32Size64;
        _wfindfirst64i32, _wfindnext64i32, u16, Time64Size32;
        _wfindfirst64, _wfindnext64, u16, Time64Size64;
    }
}

// ---------------------------------------------------------------------------
// access / mkdir / rmdir / remove / rename
// ---------------------------------------------------------------------------

// Windows checks the read-only file attribute, not the host's effective
// uid. Directory write tests check only for existence. Validate the mode
// before querying attributes so an invalid argument wins over ENOENT.
unsafe fn access_checked<T>(
    p: *const T,
    mode: i32,
    secure: bool,
    invalid: fn(&str),
) -> i32 {
    if p.is_null() || mode & !6 != 0 {
        errno::set(EINVAL);
        invalid("_access: invalid path or mode");
        return if secure { EINVAL } else { -1 };
    }
    let Some(name) = file_path(p) else {
        return if secure { errno::get() } else { -1 };
    };
    let wide = crate::strings::to_wide_z(&name);
    let attrs = file::GetFileAttributesW(wide.as_ptr());
    if attrs == file::INVALID_FILE_ATTRIBUTES {
        super::process::dosmaperr(crate::teb::last_error());
    } else if mode & 2 != 0
        && attrs & (file::FILE_ATTRIBUTE_READONLY | file::FILE_ATTRIBUTE_DIRECTORY)
            == file::FILE_ATTRIBUTE_READONLY
    {
        super::process::dosmaperr(err::ERROR_ACCESS_DENIED);
    } else {
        return 0;
    }
    if secure { errno::get() } else { -1 }
}

pub(crate) unsafe fn access_impl(
    p: *const u8,
    mode: i32,
    secure: bool,
    invalid: fn(&str),
) -> i32 {
    access_checked(p, mode, secure, invalid)
}

pub(crate) unsafe fn waccess_impl(
    p: *const u16,
    mode: i32,
    secure: bool,
    invalid: fn(&str),
) -> i32 {
    access_checked(p, mode, secure, invalid)
}

pub unsafe extern "win64" fn _access(p: *const u8, mode: i32) -> i32 {
    access_impl(p, mode, false, super::runtime::invalid_parameter)
}
pub unsafe extern "win64" fn _waccess(p: *const u16, mode: i32) -> i32 {
    waccess_impl(p, mode, false, super::runtime::invalid_parameter)
}
pub unsafe extern "win64" fn _access_s(p: *const u8, mode: i32) -> i32 {
    access_impl(p, mode, true, super::runtime::invalid_parameter)
}
pub unsafe extern "win64" fn _waccess_s(p: *const u16, mode: i32) -> i32 {
    waccess_impl(p, mode, true, super::runtime::invalid_parameter)
}

fn mkdir_checked<T>(p: *const T) -> i32 {
    let Some(name) = file_path(p) else { return -1 };
    let wide = crate::strings::to_wide_z(&name);
    if unsafe { file::CreateDirectoryW(wide.as_ptr(), std::ptr::null_mut()) } == 0 {
        return path_failure(crate::teb::last_error());
    }
    0
}

fn is_current_or_root(name: &str) -> bool {
    let absolute = crate::path::absolute(name);
    if absolute.ends_with(":\\") || absolute.encode_utf16().map(crate::ntdll::upcase_unit)
        .eq(crate::path::cwd().encode_utf16().map(crate::ntdll::upcase_unit))
    {
        return true;
    }
    if crate::path::is_unc_path(&absolute) {
        let body = absolute.trim_start_matches('\\');
        return crate::path::unc_parts(body).is_some_and(|(_, _, tail)| tail.trim_matches('\\').is_empty());
    }
    false
}

fn rmdir_checked<T>(p: *const T) -> i32 {
    let Some(name) = file_path(p) else { return -1 };
    let wide = crate::strings::to_wide_z(&name);
    // MS CRT _rmdir reports ENOTEMPTY for a non-directory, root or CWD.
    if is_current_or_root(&name) {
        return path_failure(err::ERROR_DIR_NOT_EMPTY);
    }
    let attrs = unsafe { file::GetFileAttributesW(wide.as_ptr()) };
    if attrs == u32::MAX {
        return path_failure(crate::teb::last_error());
    }
    if attrs & file::FILE_ATTRIBUTE_DIRECTORY == 0 {
        return path_failure(err::ERROR_DIR_NOT_EMPTY);
    }
    if unsafe { file::RemoveDirectoryW(wide.as_ptr()) } == 0 {
        return path_failure(crate::teb::last_error());
    }
    0
}

fn unlink_checked<T>(p: *const T) -> i32 {
    let Some(name) = file_path(p) else { return -1 };
    let wide = crate::strings::to_wide_z(&name);
    if unsafe { file::DeleteFileW(wide.as_ptr()) } == 0 {
        return path_failure(crate::teb::last_error());
    }
    0
}

fn rename_checked<T>(src: *const T, dst: *const T) -> i32 {
    const MOVEFILE_COPY_ALLOWED: u32 = 2;
    let Some(from) = file_path(src) else { return -1 };
    let Some(to) = file_path(dst) else { return -1 };
    if is_current_or_root(&from) {
        return path_failure(err::ERROR_ACCESS_DENIED);
    }
    if file::move_file(&from, &to, MOVEFILE_COPY_ALLOWED) == 0 {
        let error = crate::teb::last_error();
        super::process::dosmaperr(error);
        if matches!(error, err::ERROR_ALREADY_EXISTS | err::ERROR_FILE_EXISTS) {
            // rename reports EACCES for a collision, while mkdir reports EEXIST.
            errno::set(EACCES);
        }
        return -1;
    }
    0
}

pub unsafe extern "win64" fn _mkdir(p: *const u8) -> i32 {
    mkdir_checked(p)
}
pub unsafe extern "win64" fn _wmkdir(p: *const u16) -> i32 {
    mkdir_checked(p)
}
pub unsafe extern "win64" fn _rmdir(p: *const u8) -> i32 {
    rmdir_checked(p)
}
pub unsafe extern "win64" fn _wrmdir(p: *const u16) -> i32 {
    rmdir_checked(p)
}
pub unsafe extern "win64" fn remove(p: *const u8) -> i32 {
    unlink_checked(p)
}
pub unsafe extern "win64" fn _wremove(p: *const u16) -> i32 {
    unlink_checked(p)
}
pub unsafe extern "win64" fn _unlink(p: *const u8) -> i32 {
    unlink_checked(p)
}
pub unsafe extern "win64" fn _wunlink(p: *const u16) -> i32 {
    unlink_checked(p)
}
pub unsafe extern "win64" fn rename(a: *const u8, b: *const u8) -> i32 {
    rename_checked(a, b)
}
pub unsafe extern "win64" fn _wrename(a: *const u16, b: *const u16) -> i32 {
    rename_checked(a, b)
}

unsafe fn chmod_impl<T>(crt: FileCrt, name: *const T, flags: i32) -> i32 {
    if name.is_null() {
        return crt.invalid(EINVAL, "_chmod: null path");
    }
    let Some(name) = file_path(name) else { return -1 };
    let wide = crate::strings::to_wide_z(&name);
    let attrs = file::GetFileAttributesW(wide.as_ptr());
    if attrs != file::INVALID_FILE_ATTRIBUTES {
        // _S_IWRITE is the only mode bit that participates in the DOS attribute change.
        let update = if flags & 0o200 != 0 {
            attrs & !file::FILE_ATTRIBUTE_READONLY
        } else {
            attrs | file::FILE_ATTRIBUTE_READONLY
        };
        if update == attrs || file::SetFileAttributesW(wide.as_ptr(), update) != 0 {
            return 0;
        }
    }
    path_failure(crate::teb::last_error())
}

pub unsafe extern "win64" fn _chmod(path: *const u8, flags: i32) -> i32 {
    chmod_impl(FileCrt::Ucrt, path, flags)
}

pub unsafe extern "win64" fn _wchmod(path: *const u16, flags: i32) -> i32 {
    chmod_impl(FileCrt::Ucrt, path, flags)
}

unsafe fn fullpath_impl<T>(buf: *mut T, path: *const T, max: usize) -> *mut T {
    let name = if path.is_null() {
        crate::path::cwd()
    } else {
        let Some(name) = path_operand(path) else { return std::ptr::null_mut() };
        if name.is_empty() {
            crate::path::cwd()
        } else {
            file::full_path_preserving_trailing_sep(&name)
        }
    };
    let cap = if buf.is_null() { 0 } else { max.min(i32::MAX as usize) as i32 };
    directory_string(&name, buf, cap)
}

pub unsafe extern "win64" fn _fullpath(buf: *mut u8, p: *const u8, max: usize) -> *mut u8 {
    fullpath_impl(buf, p, max)
}

pub unsafe extern "win64" fn _wfullpath(buf: *mut u16, p: *const u16, max: usize) -> *mut u16 {
    fullpath_impl(buf, p, max)
}

// Quoted semicolons belong to the directory name. Empty components do
// not end the search. Both _searchenv and the spawn/exec 'p' forms use
// the guest environment and search the current directory separately.
pub(super) fn search_directories(paths: &str) -> impl Iterator<Item = String> + '_ {
    let mut quoted = false;
    paths.split(move |ch| {
        if ch == '"' {
            quoted = !quoted;
        }
        ch == ';' && !quoted
    }).filter_map(|part| {
        let mut directory = part.replace('"', "");
        if directory.is_empty() {
            return None;
        }
        if !directory.ends_with(['\\', '/']) {
            directory.push('\\');
        }
        Some(directory)
    })
}

unsafe fn search_path<T: Copy + Default>(
    filename: *const T,
    env: *const T,
    out: *mut T,
    count: usize,
    read: unsafe fn(*const T) -> String,
    encode: impl Fn(&str) -> Vec<T>,
    invalid: fn(&str),
    before_lookup: fn(),
) -> i32 {
    if filename.is_null() || out.is_null() || count == 0 {
        errno::set(EINVAL);
        invalid("_searchenv_s: invalid path or output");
        return EINVAL;
    }
    let name = read(filename);
    out.write_unaligned(T::default());
    let exists = |s: &str| {
        let wide = crate::strings::to_wide_z(s);
        file::GetFileAttributesW(wide.as_ptr()) != file::INVALID_FILE_ATTRIBUTES
    };
    if !name.is_empty() && exists(&name) {
        let abs = encode(&crate::path::absolute(&name));
        if abs.len() >= count {
            errno::set(ERANGE);
            return ERANGE;
        }
        copy_units(out, &abs);
        return 0;
    }

    // Read the CRT environment. Quoted semicolons belong to the
    // directory name, and an empty element does not terminate the search.
    if !name.is_empty() && !env.is_null() {
        before_lookup();
        if let Some(paths) = super::runtime::getenv_string(&read(env)) {
            for mut dir in search_directories(&paths) {
                dir.push_str(&name);
                let candidate = encode(&dir);
                if candidate.len() < 260 && exists(&dir) {
                    if candidate.len() >= count {
                        errno::set(ERANGE);
                        invalid("_searchenv_s: output too small");
                        return ERANGE;
                    }
                    copy_units(out, &candidate);
                    return 0;
                }
            }
        }
    }
    errno::set(ENOENT);
    ENOENT
}

pub unsafe extern "win64" fn _searchenv_s(
    filename: *const u8,
    env: *const u8,
    out: *mut u8,
    count: usize,
) -> i32 {
    searchenv_s_impl(filename, env, out, count, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn searchenv_s_impl(
    filename: *const u8,
    env: *const u8,
    out: *mut u8,
    count: usize,
    invalid: fn(&str),
) -> i32 {
    search_path(filename, env, out, count, from_ansi, |s| s.as_bytes().to_vec(), invalid, || {})
}

pub unsafe extern "win64" fn _wsearchenv_s(
    filename: *const u16,
    env: *const u16,
    out: *mut u16,
    count: usize,
) -> i32 {
    wsearchenv_s_impl(filename, env, out, count, super::runtime::invalid_parameter, || {})
}

pub(crate) unsafe fn wsearchenv_s_impl(
    filename: *const u16,
    env: *const u16,
    out: *mut u16,
    count: usize,
    invalid: fn(&str),
    before_lookup: fn(),
) -> i32 {
    search_path(filename, env, out, count, from_wide, crate::strings::to_wide, invalid, before_lookup)
}

pub unsafe extern "win64" fn _searchenv(filename: *const u8, env: *const u8, out: *mut u8) {
    let _ = _searchenv_s(filename, env, out, 260);
}

pub unsafe extern "win64" fn _wsearchenv(filename: *const u16, env: *const u16, out: *mut u16) {
    let _ = _wsearchenv_s(filename, env, out, 260);
}

// Walk the original bytes/code units. A DBCS trail byte can be a backslash,
// and a lone UTF-16 surrogate must round trip unchanged.
pub(crate) unsafe fn split_path_units<T: Copy + Default + Into<u32>>(
    path: *const T,
    outputs: [(*mut T, usize); 4],
    invalid: fn(&str),
) -> i32 {
    if path.is_null() || outputs.iter().any(|(p, n)| p.is_null() != (*n == 0)) {
        errno::set(EINVAL);
        invalid("_splitpath_s: invalid input or output size");
        return EINVAL;
    }
    let mut s = Vec::new();
    loop {
        let unit = path.add(s.len()).read_unaligned();
        if unit.into() == 0 {
            break;
        }
        s.push(unit);
    }
    let drive = if s.len() >= 2 && s[1].into() == b':' as u32 {
        2
    } else {
        0
    };
    let mut base = drive;
    let mut dot = None;
    let mut i = drive;
    while i < s.len() {
        let c = s[i].into();
        if std::mem::size_of::<T>() == 1 && super::locale::_ismbblead(c) != 0 {
            i += 2;
            continue;
        }
        if c == b'\\' as u32 || c == b'/' as u32 {
            base = i + 1;
            dot = None;
        } else if c == b'.' as u32 {
            dot = Some(i);
        }
        i += 1;
    }
    let dot = dot.unwrap_or(s.len());
    let parts = [&s[..drive], &s[drive..base], &s[base..dot], &s[dot..]];
    if outputs
        .iter()
        .zip(parts)
        .any(|(&(p, n), part)| !p.is_null() && n <= part.len())
    {
        for (p, _) in outputs {
            if !p.is_null() {
                p.write_unaligned(T::default());
            }
        }
        errno::set(ERANGE);
        return ERANGE;
    }
    for ((p, _), part) in outputs.into_iter().zip(parts) {
        if !p.is_null() {
            copy_units(p, part);
        }
    }
    0
}

pub unsafe extern "win64" fn _splitpath_s(
    path: *const u8,
    drive: *mut u8,
    drive_sz: usize,
    dir: *mut u8,
    dir_sz: usize,
    fname: *mut u8,
    fname_sz: usize,
    ext: *mut u8,
    ext_sz: usize,
) -> i32 {
    split_path_units(
        path,
        [
            (drive, drive_sz),
            (dir, dir_sz),
            (fname, fname_sz),
            (ext, ext_sz),
        ],
        super::runtime::invalid_parameter,
    )
}

pub unsafe extern "win64" fn _wsplitpath_s(
    path: *const u16,
    drive: *mut u16,
    drive_sz: usize,
    dir: *mut u16,
    dir_sz: usize,
    fname: *mut u16,
    fname_sz: usize,
    ext: *mut u16,
    ext_sz: usize,
) -> i32 {
    split_path_units(
        path,
        [
            (drive, drive_sz),
            (dir, dir_sz),
            (fname, fname_sz),
            (ext, ext_sz),
        ],
        super::runtime::invalid_parameter,
    )
}

unsafe fn split_unchecked<T: Copy + Default + Into<u32>>(path: *const T, outputs: [*mut T; 4]) {
    let mut sizes = [3, 256, 256, 256].into_iter();
    let parts = outputs.map(|p| {
        let cap = sizes.next().unwrap();
        (p, if p.is_null() { 0 } else { cap })
    });
    let _ = split_path_units(path, parts, |_| {});
}

pub unsafe extern "win64" fn _splitpath(
    path: *const u8,
    drive: *mut u8,
    dir: *mut u8,
    fname: *mut u8,
    ext: *mut u8,
) {
    split_unchecked(path, [drive, dir, fname, ext]);
}

pub unsafe extern "win64" fn _wsplitpath(
    path: *const u16,
    drive: *mut u16,
    dir: *mut u16,
    fname: *mut u16,
    ext: *mut u16,
) {
    split_unchecked(path, [drive, dir, fname, ext]);
}

fn narrow_dir_ends_with_sep(dir: &[u8]) -> bool {
    if dir.is_empty() {
        return false;
    }
    let cp = unsafe { super::locale::_getmbcp().max(0) as u32 };
    if cp == 0 || cp == 65001 {
        return matches!(dir.last(), Some(b'\\' | b'/'));
    }
    // Walk DBCS character boundaries so a 0x5C trail byte (e.g. CP932 '表' = [0x95, 0x5C])
    // is not mistaken for a trailing backslash separator.
    let mut i = 0usize;
    let mut last_single = None;
    while i < dir.len() {
        if unsafe { crate::kernel32::string::IsDBCSLeadByteEx(cp, dir[i]) != 0 } && i + 1 < dir.len() {
            last_single = None;
            i += 2;
        } else {
            last_single = Some(dir[i]);
            i += 1;
        }
    }
    matches!(last_single, Some(b'\\' | b'/'))
}

fn compose_win_path_bytes(
    drive: Option<&[u8]>,
    dir: Option<&[u8]>,
    fname: Option<&[u8]>,
    ext: Option<&[u8]>,
) -> Vec<u8> {
    let mut out = Vec::new();
    if let Some(d) = drive {
        if let Some(&b0) = d.first() {
            out.push(b0);
            out.push(b':');
        }
    }
    if let Some(dr) = dir {
        if !dr.is_empty() {
            out.extend_from_slice(dr);
            if !narrow_dir_ends_with_sep(dr) {
                out.push(b'\\');
            }
        }
    }
    if let Some(f) = fname {
        out.extend_from_slice(f);
    }
    if let Some(e) = ext {
        if !e.is_empty() {
            if e[0] != b'.' {
                out.push(b'.');
            }
            out.extend_from_slice(e);
        }
    }
    out
}

fn compose_win_path_wide(
    drive: Option<&[u16]>,
    dir: Option<&[u16]>,
    fname: Option<&[u16]>,
    ext: Option<&[u16]>,
) -> Vec<u16> {
    let mut out = Vec::new();
    if let Some(d) = drive {
        if let Some(&u0) = d.first() {
            out.push(u0);
            out.push(b':' as u16);
        }
    }
    if let Some(dr) = dir {
        if !dr.is_empty() {
            out.extend_from_slice(dr);
            if !matches!(dr.last().copied(), Some(0x005C | 0x002F)) {
                out.push(b'\\' as u16);
            }
        }
    }
    if let Some(f) = fname {
        out.extend_from_slice(f);
    }
    if let Some(e) = ext {
        if !e.is_empty() {
            if e[0] != b'.' as u16 {
                out.push(b'.' as u16);
            }
            out.extend_from_slice(e);
        }
    }
    out
}

pub unsafe extern "win64" fn _makepath_s(
    path: *mut u8,
    size: usize,
    drive: *const u8,
    dir: *const u8,
    fname: *const u8,
    ext: *const u8,
) -> i32 {
    makepath_s_impl(path, size, drive, dir, fname, ext, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn makepath_s_impl(
    path: *mut u8,
    size: usize,
    drive: *const u8,
    dir: *const u8,
    fname: *const u8,
    ext: *const u8,
    invalid: fn(&str),
) -> i32 {
    if path.is_null() || size == 0 {
        errno::set(EINVAL);
        invalid("_makepath_s");
        return EINVAL;
    }
    let d = if drive.is_null() { None } else { Some(crate::strings::cstr_slice(drive)) };
    let dr = if dir.is_null() { None } else { Some(crate::strings::cstr_slice(dir)) };
    let f = if fname.is_null() { None } else { Some(crate::strings::cstr_slice(fname)) };
    let e = if ext.is_null() { None } else { Some(crate::strings::cstr_slice(ext)) };
    let bytes = compose_win_path_bytes(d, dr, f, e);
    if bytes.len() >= size {
        *path = 0;
        errno::set(ERANGE);
        invalid("_makepath_s");
        return ERANGE;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), path, bytes.len());
    *path.add(bytes.len()) = 0;
    0
}

pub unsafe extern "win64" fn _makepath(
    path: *mut u8,
    drive: *const u8,
    dir: *const u8,
    fname: *const u8,
    ext: *const u8,
) {
    let _ = _makepath_s(path, usize::MAX, drive, dir, fname, ext);
}

pub unsafe extern "win64" fn _wmakepath_s(
    path: *mut u16,
    size: usize,
    drive: *const u16,
    dir: *const u16,
    fname: *const u16,
    ext: *const u16,
) -> i32 {
    wmakepath_s_impl(path, size, drive, dir, fname, ext, super::runtime::invalid_parameter)
}

pub(crate) unsafe fn wmakepath_s_impl(
    path: *mut u16,
    size: usize,
    drive: *const u16,
    dir: *const u16,
    fname: *const u16,
    ext: *const u16,
    invalid: fn(&str),
) -> i32 {
    if path.is_null() || size == 0 {
        errno::set(EINVAL);
        invalid("_wmakepath_s");
        return EINVAL;
    }
    let d = if drive.is_null() {
        None
    } else {
        Some(crate::strings::read_wide_units_z(drive, crate::strings::DEFAULT_MAX_STR_LEN))
    };
    let dr = if dir.is_null() {
        None
    } else {
        Some(crate::strings::read_wide_units_z(dir, crate::strings::DEFAULT_MAX_STR_LEN))
    };
    let f = if fname.is_null() {
        None
    } else {
        Some(crate::strings::read_wide_units_z(fname, crate::strings::DEFAULT_MAX_STR_LEN))
    };
    let e = if ext.is_null() {
        None
    } else {
        Some(crate::strings::read_wide_units_z(ext, crate::strings::DEFAULT_MAX_STR_LEN))
    };
    let units = compose_win_path_wide(d.as_deref(), dr.as_deref(), f.as_deref(), e.as_deref());
    if units.len() >= size {
        path.write_unaligned(0);
        errno::set(ERANGE);
        invalid("_wmakepath_s");
        return ERANGE;
    }
    for (i, &u) in units.iter().enumerate() {
        path.add(i).write_unaligned(u);
    }
    path.add(units.len()).write_unaligned(0);
    0
}

pub unsafe extern "win64" fn _wmakepath(
    path: *mut u16,
    drive: *const u16,
    dir: *const u16,
    fname: *const u16,
    ext: *const u16,
) {
    let _ = _wmakepath_s(path, usize::MAX, drive, dir, fname, ext);
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::process as pr;
    #[test]
    fn find_layouts_preserve_time_width_size_and_guards() {
        unsafe {
            let mut data = [0u8; 592];
            data[..4].copy_from_slice(&0x80u32.to_le_bytes());
            let seconds = [1_234_567_890i64, 2_234_567_890, 5_234_567_890];
            for (i, t) in seconds.into_iter().enumerate() {
                let ticks = (t + 11_644_473_600) * 10_000_000;
                data[4 + 8 * i..12 + 8 * i].copy_from_slice(&ticks.to_le_bytes());
            }
            data[28..32].copy_from_slice(&7u32.to_le_bytes());
            data[32..36].copy_from_slice(&13u32.to_le_bytes());
            data[44..46].copy_from_slice(b"q\0");
            for (layout, name) in [
                (FindLayout::Time32, 20),
                (FindLayout::Time32Size64, 24),
                (FindLayout::Time64Size32, 36),
                (FindLayout::Time64Size64, 40),
            ] {
                let mut buf = [0xa5u8; 64];
                let dst = buf.as_mut_ptr().add(1);
                assert!(write_find_data(data.as_ptr(), dst, false, layout, FileCrt::Legacy));
                assert_eq!(dst.cast::<u32>().read_unaligned(), 0);
                if matches!(layout, FindLayout::Time32 | FindLayout::Time32Size64) {
                    assert_eq!(
                        dst.add(12).cast::<i32>().read_unaligned(),
                        seconds[2] as i32
                    );
                    assert!(write_find_data(data.as_ptr(), dst, false, layout, FileCrt::Ucrt));
                    assert_eq!(dst.add(8).cast::<i32>().read_unaligned(), -1);
                    assert_eq!(dst.add(12).cast::<i32>().read_unaligned(), -1);
                    assert_eq!(dst.add(16).cast::<u32>().read_unaligned(), 13);
                    if name == 24 {
                        assert_eq!(dst.add(16).cast::<u64>().read_unaligned(), (7u64 << 32) + 13);
                    }
                } else {
                    assert_eq!(dst.add(4).cast::<u32>().read_unaligned(), 0xa5a5a5a5);
                    assert_eq!(dst.add(24).cast::<i64>().read_unaligned(), seconds[2]);
                    assert_eq!(dst.add(32).cast::<u32>().read_unaligned(), 13);
                    if name == 40 {
                        assert_eq!(
                            dst.add(32).cast::<u64>().read_unaligned(),
                            (7u64 << 32) + 13
                        );
                    }
                }
                assert_eq!(&buf[name + 1..name + 4], b"q\0\xa5");
                assert_eq!(buf[0], 0xa5);
            }
        }
    }

    #[test]
    fn directory_queries_validate_before_consuming_guest_outputs() {
        use crate::ucrt::runtime;
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn invalid(
            _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            CALLS.fetch_add(1, Ordering::Relaxed);
            0
        }

        let mut buf = [0x5au8; 578];
        unsafe {
            let dest = buf.as_mut_ptr().add(1);
            let null = std::ptr::null();
            let set = runtime::_set_thread_local_invalid_parameter_handler;
            CALLS.store(0, Ordering::Relaxed);
            let saved = set(invalid as *const () as usize);
            let cd1 = _getcwd(dest, 0);
            let cd2 = _wgetdcwd(27, dest.cast(), 256);
            let drive_error = errno::get();
            let cd3 = _getdcwd(0, dest, -1);
            let free1 = _getdiskfree(27, dest.cast());
            let free2 = _getdiskfree(0, std::ptr::null_mut());
            let c1 = _chmod(null, 0o600);
            let c2 = _wchmod(std::ptr::null(), 0o600);
            let f1 = _findfirst64(null, dest);
            let f2 = _wfindfirst32i64([0u16].as_ptr(), std::ptr::null_mut());
            let n1 = _findnext32(0, dest);
            let n2 = _wfindnext64i32(-1, dest);
            let n3 = _findnext64(12, std::ptr::null_mut());
            let last = errno::get();
            let bad_legacy = legacy_stats::_getdiskfree(27, dest.cast());
            let old_null = legacy_stats::_chmod(null, 0);
            set(saved);
            assert!(cd1.is_null() && cd2.is_null() && cd3.is_null());
            assert_eq!(drive_error, EACCES);
            assert_eq!((free1, free2), (EINVAL as u32, EINVAL as u32));
            assert_eq!((c1, c2, f1, f2, n1, n2, n3), (-1, -1, -1, -1, -1, -1, -1));
            assert_eq!(last, EINVAL);
            assert_eq!((old_null, bad_legacy), (-1, err::ERROR_INVALID_PARAMETER));
            assert_eq!(CALLS.load(Ordering::Relaxed), 12);
            assert_eq!(buf, [0x5a; 578]);
        }
    }

    #[test]
    fn lexical_fullpath_preserves_separators_and_empty_chmod_cannot_mutate_cwd() {
        use crate::strings::to_wide_z;
        let private = PrivateDir::new();
        let _mount = crate::path::tests::scoped_mount_for_test("S:\\", &private.0);
        struct Restore(String);
        impl Drop for Restore {
            fn drop(&mut self) {
                crate::path::set_cwd(&self.0);
            }
        }
        let _restore = Restore(crate::path::cwd());
        crate::path::set_cwd("S:\\");
        let mut buf = [0xa5u8; 66];
        unsafe {
            let attrs = file::GetFileAttributesW(to_wide_z("S:\\").as_ptr());
            assert_ne!(attrs, file::INVALID_FILE_ATTRIBUTES);
            assert_eq!(_chmod(b"\0".as_ptr(), 0), -1);
            assert_eq!(errno::get(), ENOENT);
            assert_eq!(_wchmod([0u16].as_ptr(), 0), -1);
            assert_eq!(errno::get(), ENOENT);
            assert_eq!(_chmod(b"S:\\\xff\0".as_ptr(), 0), -1);
            assert_eq!(errno::get(), errno::EILSEQ);
            assert_eq!(file::GetFileAttributesW(to_wide_z("S:\\").as_ptr()), attrs);

            let dst = buf.as_mut_ptr().add(1);
            let query = b"notreal/../next/\0".as_ptr();
            assert!(_fullpath(dst, query, 8).is_null());
            assert_eq!(errno::get(), ERANGE);
            assert_eq!(_fullpath(dst, query, 9), dst);
            assert_eq!(cstr_slice(dst), b"S:\\next\\");
            assert_eq!(buf[10], 0xa5);
            let wide = dst.cast::<u16>();
            let input = to_wide_z("a\\..\\α/");
            assert_eq!(_wfullpath(wide, input.as_ptr(), 6), wide);
            assert_eq!(from_wide(wide), "S:\\α\\");
            assert_eq!((buf[0], buf[13]), (0xa5, 0xa5));
            assert_eq!(_wgetcwd(wide, 4), wide);
            assert_eq!(from_wide(wide), "S:\\");
            let owned = _getcwd(std::ptr::null_mut(), 0);
            assert!(!owned.is_null());
            let value = from_ansi(owned);
            super::super::heap::free(owned.cast());
            assert_eq!(value, "S:\\");
        }
    }

    #[test]
    fn secure_environment_roundtrips_utf16_unaligned_and_owns_its_copy() {
        let key = "WIN32_RT_UCRT_DUPENV_TEST";
        let name = crate::strings::to_wide_z(key);
        let value = "a😀";
        let previous = pr::get_env(key);
        super::super::runtime::update_env(key, Some(value));
        unsafe {
            let mut lengths = [0xa5u8; 10];
            let len = lengths.as_mut_ptr().add(1).cast::<usize>();
            let mut slots = [0xa5u8; 10];
            let out = slots.as_mut_ptr().add(1).cast::<*mut u16>();
            assert_eq!(_wdupenv_s(out, len, name.as_ptr()), 0);
            let copy = out.read_unaligned();
            assert_eq!(len.read_unaligned(), 4);
            let mut buffer = [0xa5u8; 10];
            let buf = buffer.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(_wgetenv_s(len, buf, 3, name.as_ptr()), ERANGE);
            assert_eq!(len.read_unaligned(), 4);
            assert_eq!(buf.read_unaligned(), 0);
            assert_eq!(_wgetenv_s(len, buf, 4, name.as_ptr()), 0);
            assert_eq!(from_wide(buf), value);
            super::super::runtime::update_env(key, None);
            assert_eq!(from_wide(copy), value);
            assert!(crate::heap::free(copy.cast()));
            assert_eq!(_wdupenv_s(out, len, name.as_ptr()), 0);
            assert!(out.read_unaligned().is_null());
            assert_eq!(len.read_unaligned(), 0);
            for array in [buffer, lengths, slots] {
                assert_eq!((array[0], array[9]), (0xa5, 0xa5));
            }
        }
        super::super::runtime::update_env(key, previous.as_deref());
    }

    #[test]
    fn splitpath_validates_sizes_and_preserves_dbcs_and_utf16() {
        unsafe {
            let z = std::ptr::null_mut();
            let mut drive = [0xa5u8; 4];
            let mut name = [0xa5u8; 8];
            let mut ext = [0xa5u8; 5];
            let input = b"Z:\\d.e\\file.bin\0";
            assert_eq!(
                _splitpath_s(
                    input.as_ptr(),
                    drive.as_mut_ptr(),
                    3,
                    z,
                    0,
                    name.as_mut_ptr(),
                    4,
                    ext.as_mut_ptr(),
                    5
                ),
                ERANGE
            );
            assert_eq!((drive[0], name[0], ext[0]), (0, 0, 0));
            use std::sync::atomic::{AtomicUsize, Ordering};
            static INVALID: AtomicUsize = AtomicUsize::new(0);
            unsafe extern "win64" fn count(
                _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
            ) -> u64 {
                INVALID.fetch_add(1, Ordering::Relaxed);
                0
            }
            INVALID.store(0, Ordering::Relaxed);
            let set = crate::ucrt::runtime::_set_thread_local_invalid_parameter_handler;
            let old = set(count as *const () as usize);
            let result = _splitpath_s(input.as_ptr(), z, 3, z, 0, z, 0, z, 0);
            let wide = std::ptr::null_mut();
            let second = _wsplitpath_s(wide, wide, 0, wide, 0, wide, 0, wide, 0);
            let access = _access(input.as_ptr(), 3);
            let waccess = _waccess_s(wide, 2);
            let cd = _chdir(std::ptr::null());
            let wcd = _wchdir(std::ptr::null());
            set(old);
            assert_eq!((result, second, access, waccess), (EINVAL, EINVAL, -1, EINVAL));
            assert_eq!((cd, wcd, errno::get(), errno::__doserrno().read_unaligned()), (-1, -1, EINVAL, 0));
            assert_eq!(INVALID.load(Ordering::Relaxed), 6);
            let old = super::super::locale::_getmbcp();
            assert_eq!(super::super::locale::_setmbcp(932), 0);
            _splitpath(
                b"Z:\\dir\\a\x95\x5c.x\0".as_ptr(),
                drive.as_mut_ptr(),
                z,
                name.as_mut_ptr(),
                ext.as_mut_ptr(),
            );
            super::super::locale::_setmbcp(old);
            assert_eq!(&drive[..3], b"Z:\0");
            assert_eq!(&name[..4], b"a\x95\x5c\0");
            assert_eq!(&ext[..3], b".x\0");
            let raw = [b'A' as u16, 0xd800, b'.' as u16, b'z' as u16, 0];
            let mut odd = [0xa5u8; 8];
            let dst = odd.as_mut_ptr().add(1).cast::<u16>();
            let null = std::ptr::null_mut();
            _wsplitpath(raw.as_ptr(), null, null, dst, null);
            assert_eq!(dst.add(1).read_unaligned(), 0xd800);
            assert_eq!(dst.add(2).read_unaligned(), 0);
            assert_eq!((odd[0], odd[7]), (0xa5, 0xa5));
        }
    }

    struct PrivateDir(std::path::PathBuf);

    impl PrivateDir {
        fn new() -> Self {
            let tmp = std::env::temp_dir().join(format!("crt-env-{}-{}", std::process::id(), unsafe {
                libc::arc4random()
            }));
            std::fs::create_dir(&tmp).unwrap();
            Self(tmp)
        }
    }

    impl Drop for PrivateDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn stat_formats_cover_files_directories_links_and_odd_buffers() {
        use crate::strings::to_wide_z;
        use crate::ucrt::stdio;
        let private = PrivateDir::new();
        let _mount = crate::path::tests::scoped_mount_for_test("S:\\", &private.0);
        let host = private.0.join("file.ExE");
        std::fs::write(&host, b"1234567").unwrap();
        std::fs::hard_link(&host, private.0.join("copy.bin")).unwrap();
        std::fs::create_dir(private.0.join("folder")).unwrap();
        let name = b"S:\\file.ExE\0".as_ptr();
        let wide = to_wide_z("s:\\file.ExE");
        let mut buf = [0xa5u8; 58];
        unsafe {
            let dest = buf.as_mut_ptr().add(1);
            let atime = 1_700_000_001i64;
            let mtime = 1_700_000_003i64;
            assert_eq!(stdio::_utime64(name, [atime, mtime].as_ptr()), 0);
            assert_eq!(_wstat64(wide.as_ptr(), dest), 0);
            assert_eq!(dest.cast::<u32>().read_unaligned(), 18);
            assert_eq!(dest.add(6).cast::<u16>().read_unaligned(), 0x8000 | 0o777);
            assert_eq!(dest.add(8).cast::<u16>().read_unaligned(), 1);
            assert_eq!(dest.add(16).cast::<u32>().read_unaligned(), 18);
            assert_eq!(dest.add(24).cast::<i64>().read_unaligned(), 7);
            assert_eq!(dest.add(32).cast::<i64>().read_unaligned(), atime);
            assert_eq!(dest.add(40).cast::<i64>().read_unaligned(), mtime);
            let creation = file::meta_times(&std::fs::metadata(&host).unwrap()).create;
            let creation = ((creation - crate::types::EPOCH_DIFF_100NS) / 10_000_000) as i64;
            assert_eq!(dest.add(48).cast::<i64>().read_unaligned(), creation);
            assert_eq!((buf[0], buf[57]), (0xa5, 0xa5));

            buf.fill(0xa5);
            assert_eq!(_stat32(name, dest), 0);
            assert_eq!(dest.add(20).cast::<u32>().read_unaligned(), 7);
            assert_eq!(dest.add(28).cast::<u32>().read_unaligned(), mtime as u32);
            assert_eq!(buf[37..], [0xa5; 21]);
            assert_eq!(_stat32i64(name, dest), 0);
            assert_eq!(dest.add(24).cast::<i64>().read_unaligned(), 7);
            assert_eq!(dest.add(36).cast::<u32>().read_unaligned(), mtime as u32);
            assert_eq!(buf[49..], [0xa5; 9]);
            assert_eq!(_wstat64i32(wide.as_ptr(), dest), 0);
            assert_eq!(dest.add(20).cast::<u32>().read_unaligned(), 7);
            assert_eq!(dest.add(32).cast::<i64>().read_unaligned(), mtime);
            assert_eq!(buf[49..], [0xa5; 9]);

            let fd = stdio::_open(name, stdio::O_RDONLY | stdio::O_BINARY, 0);
            assert!(fd >= 0);
            let result = _fstat64(fd, dest);
            let mut old = [0u8; 56];
            let legacy = vc_stats::_fstat64(fd, old.as_mut_ptr());
            assert_eq!(stdio::_close(fd), 0);
            assert_eq!((result, legacy), (0, 0));
            assert_eq!(dest.cast::<u32>().read_unaligned(), 0);
            assert_eq!(dest.add(6).cast::<u16>().read_unaligned(), 0x8000 | 0o666);
            assert_eq!(dest.add(48).cast::<i64>().read_unaligned(), creation);
            assert_eq!(old[8..10], 2u16.to_le_bytes());
            assert_eq!(old[48..56], mtime.to_le_bytes());

            assert_eq!(_chmod(name, 0x100), 0);
            assert_eq!(_stat64(b"S:\\file.ExE  \0".as_ptr(), dest), 0);
            assert_eq!(dest.add(6).cast::<u16>().read_unaligned(), 0x8000 | 0o555);
            assert_eq!(_chmod(name, 0x180), 0);
            let directory = b"S:\\folder\\\0".as_ptr();
            assert_eq!(_stat64(directory, dest), 0);
            assert_eq!(dest.add(6).cast::<u16>().read_unaligned() & (0xf000 | 0o111), 0x4000 | 0o111);
            assert_eq!(dest.add(24).cast::<u64>().read_unaligned(), 0);
            let before = buf;
            assert_eq!(legacy_stats::_stat64(directory, dest), -1);
            assert_eq!((errno::get(), buf), (ENOENT, before));
            assert_eq!(vc_stats::_stat64(b"S:\\\0".as_ptr(), dest), 0);
            assert_eq!(_stat64(b"S:\0".as_ptr(), dest), -1);
            assert_eq!(errno::get(), ENOENT);
            assert_eq!(&buf[1..57], &[0; 56]);
            assert_eq!(_stat64(b"S:\\file.ExE/\0".as_ptr(), dest), -1);
            assert_eq!(errno::get(), ENOENT);
            assert_eq!(_stat64(b"NUL\0".as_ptr(), dest), 0);
            assert_eq!(dest.add(6).cast::<u16>().read_unaligned(), 0x2000);
            assert_eq!(dest.cast::<i32>().read_unaligned(), -1);
        }
    }

    #[test]
    fn stat_pipe_snapshot_and_invalid_descriptor_dispatch() {
        use crate::ucrt::{runtime, stdio};
        use std::os::fd::AsRawFd;
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn invalid(
            _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            // Re-enter the descriptor table inside the handler.
            let _ = stdio::descriptor_stat(0);
            CALLS.fetch_add(1, Ordering::Relaxed);
            0
        }
        let mut fds = [-1; 2];
        let mut record = [0u8; 56];
        let dest = record.as_mut_ptr();
        unsafe {
            assert_eq!(stdio::_pipe(fds.as_mut_ptr(), 4096, stdio::O_BINARY), 0);
            assert_eq!(stdio::_write(fds[1], b"abc".as_ptr().cast(), 3), 3);
            assert_eq!(_fstat64(fds[0], dest), 0);
            assert_eq!(record[..4], fds[0].to_le_bytes());
            assert_eq!(record[6..8], 0x1000u16.to_le_bytes());
            assert_eq!(record[16..20], fds[0].to_le_bytes());
            assert_eq!(record[24..32], 3u64.to_le_bytes());
            assert_eq!(record[32..56], [0; 24]);
            assert_eq!(legacy_stats::_fstat64(fds[0], dest), 0);
            assert_eq!(record[24..32], [0; 8]);
            assert_eq!(stdio::_close(fds[0]), 0);
            assert_eq!(stdio::_close(fds[1]), 0);

            let handle = std::fs::File::open("/dev/null").unwrap();
            CALLS.store(0, Ordering::Relaxed);
            let set = runtime::_set_thread_local_invalid_parameter_handler;
            let saved = set(invalid as *const () as usize);
            let host = _fstat64(handle.as_raw_fd(), dest);
            let host_error = errno::get();
            let closed = _fstat64(fds[0], dest);
            let closed_error = errno::get();
            let bad = _wstat64(std::ptr::null(), dest);
            let null_error = errno::get();
            let output = _fstat32(-1, std::ptr::null_mut());
            let output_error = errno::get();
            let reserved = _fstat64(-2, dest);
            set(saved);
            assert_eq!((host, closed, bad, output, reserved), (-1, -1, -1, -1, -1));
            assert_eq!((host_error, closed_error), (errno::EBADF, errno::EBADF));
            assert_eq!((null_error, output_error), (EINVAL, EINVAL));
            assert_eq!(record, [0; 56]);
            assert_eq!(CALLS.load(Ordering::Relaxed), 4);
        }
    }

    #[test]
    fn stat_size_overflow_depends_on_size_width_not_time_width() {
        let info = || StatInfo {
            mode: 0x8000,
            nlink: 1,
            size: 1i64 << 32,
            atime: 1i64 << 32,
            mtime: 0,
            ctime: 0,
            rdev_dev: 0,
        };
        let mut record = [0xa5u8; 56];
        let ptr = record.as_mut_ptr();
        for l in [Layout::S32, Layout::S64i32] {
            assert!(l.init(FileCrt::Ucrt, ptr));
            assert_eq!(l.write(FileCrt::Ucrt, ptr, info()), -1);
            assert_eq!(errno::get(), errno::EOVERFLOW);
            assert_eq!(record[..l.size()], vec![0; l.size()]);
        }
        assert!(Layout::S32i64.init(FileCrt::Ucrt, ptr));
        assert_eq!(Layout::S32i64.write(FileCrt::Ucrt, ptr, info()), 0);
        assert_eq!(record[24..32], (1i64 << 32).to_le_bytes());
        assert_eq!(record[32..36], (-1i32).to_le_bytes());
        assert_eq!(record[48..56], [0xa5; 8]);
    }

    #[test]
    fn file_mutations_respect_alias_sharing_readonly_and_current_directory() {
        use crate::strings::to_wide_z;
        use crate::ucrt::stdio::{_close, _sopen, O_BINARY, O_RDONLY, SH_DENYNO};
        struct Restore(String, i32, u32, u32);
        impl Drop for Restore {
            fn drop(&mut self) {
                crate::path::set_cwd(&self.0);
                errno::set(self.1);
                unsafe { errno::_set_doserrno(self.2) };
                crate::teb::set_last_error(self.3);
            }
        }
        let private = PrivateDir::new();
        let dir = &private.0;
        let _mount = crate::path::tests::scoped_mount_for_test("S:\\", dir);
        let _restore = Restore(
            crate::path::cwd(), errno::get(), unsafe { errno::__doserrno().read_unaligned() },
            crate::teb::last_error(),
        );
        let original = dir.join("one.bin");
        std::fs::write(&original, b"contents").unwrap();
        std::fs::hard_link(&original, dir.join("two.bin")).unwrap();
        std::fs::write(dir.join("existing.bin"), b"keep").unwrap();
        let file = b"S:\\one.bin\0".as_ptr();
        let alias = to_wide_z("S:\\two.bin");
        let target = to_wide_z("S:\\other.bin");
        let folder = to_wide_z("S:\\sub");
        unsafe {
            let fd = _sopen(file, O_RDONLY | O_BINARY, SH_DENYNO, 0);
            assert!(fd >= 0);
            assert_eq!(_wremove(alias.as_ptr()), -1);
            assert_eq!((errno::get(), errno::__doserrno().read_unaligned()), (EACCES, err::ERROR_SHARING_VIOLATION));
            assert_eq!(_wrename(alias.as_ptr(), target.as_ptr()), -1);
            assert_eq!((errno::get(), errno::__doserrno().read_unaligned()), (EACCES, err::ERROR_SHARING_VIOLATION));
            assert_eq!(_close(fd), 0);
            assert_eq!(rename(file, b"S:\\existing.bin\0".as_ptr()), -1);
            assert_eq!(errno::get(), EACCES);
            assert_eq!(std::fs::read(dir.join("existing.bin")).unwrap(), b"keep");
            assert_eq!(std::fs::read(&original).unwrap(), b"contents");
            assert_eq!(_wrename(alias.as_ptr(), target.as_ptr()), 0);
            assert_eq!(_wchmod(target.as_ptr(), 0o400), 0);
            assert_eq!(_wunlink(target.as_ptr()), -1);
            assert_eq!(errno::get(), EACCES);
            assert_eq!(_wchmod(target.as_ptr(), 0o600), 0);
            assert_eq!(_wunlink(target.as_ptr()), 0);
            assert_eq!(_wremove(target.as_ptr()), -1);
            assert_eq!(errno::get(), ENOENT);
            assert_eq!(_rmdir(file), -1);
            assert_eq!(errno::get(), errno::ENOTEMPTY);
            assert_eq!(_wmkdir(folder.as_ptr()), 0);
            assert_eq!(_wmkdir(folder.as_ptr()), -1);
            assert_eq!(errno::get(), errno::EEXIST);
            assert_eq!(_wchdir(folder.as_ptr()), 0);
            assert_eq!(_rmdir(b".\0".as_ptr()), -1);
            assert_eq!(errno::get(), errno::ENOTEMPTY);
            assert_eq!(_rmdir(b"\0".as_ptr()), -1);
            assert_eq!(errno::get(), ENOENT);
            assert_eq!(_chdir(b"S:\\\0".as_ptr()), 0);
            assert_eq!(_wrmdir(folder.as_ptr()), 0);
            assert_eq!(_wrmdir(folder.as_ptr()), -1);
            assert_eq!(errno::get(), ENOENT);
            assert_eq!(_rmdir(b"S:\\\0".as_ptr()), -1);
            assert_eq!(errno::get(), errno::ENOTEMPTY);
            let malformed = [b'S' as u16, 58, 92, 0xd800, 0];
            assert_eq!(_wrename(malformed.as_ptr(), target.as_ptr()), -1);
            assert_eq!(errno::get(), errno::EILSEQ);
            assert_eq!(_unlink(file), 0);
        }
    }

    #[test]
    fn stat_and_dirs() {
        let private = PrivateDir::new();
        let dir = &private.0;
        std::fs::write(dir.join("f.bin"), b"12345").unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test("S:\\", dir);
        unsafe {
            assert_eq!(_chmod(b"S:\\f.bin\0".as_ptr(), 0o400), 0);
            assert!(std::fs::metadata(dir.join("f.bin")).unwrap().permissions().readonly());
            let file = crate::strings::to_wide_z("S:\\f.bin");
            assert_eq!(_access_s(b"S:\\f.bin\0".as_ptr(), 4), 0);
            assert_eq!(_access(b"S:\\f.bin\0".as_ptr(), 6), -1);
            assert_eq!(errno::get(), EACCES);
            assert_eq!(_waccess_s(file.as_ptr(), 2), EACCES);
            assert_eq!(errno::__doserrno().read_unaligned(), err::ERROR_ACCESS_DENIED);
            assert_eq!(_wchmod(file.as_ptr(), 0o600), 0);
            assert_eq!(_waccess(file.as_ptr(), 6), 0);
            assert_eq!(_access_s(b"S:\\missing.test\0".as_ptr(), 0), ENOENT);
            assert_eq!(errno::get(), ENOENT);
            assert!(!std::fs::metadata(dir.join("f.bin")).unwrap().permissions().readonly());
            {
                use crate::ucrt::stdio::*;
                use std::os::unix::fs::MetadataExt;
                let times = [1_234_567_890i32, 1_334_567_891];
                assert_eq!(_utime32(b"S:\\f.bin\0".as_ptr(), times.as_ptr()), 0);
                let meta = std::fs::metadata(dir.join("f.bin")).unwrap();
                assert_eq!((meta.atime(), meta.mtime()), (i64::from(times[0]), i64::from(times[1])));
                let mut unaligned = [0xa5u8; 18];
                let stamp = unaligned.as_mut_ptr().add(1).cast::<i64>();
                stamp.write_unaligned(1_500_000_000);
                stamp.add(1).write_unaligned(1_700_000_001);
                assert_eq!(_wutime64(file.as_ptr(), stamp), 0);
                assert_eq!(std::fs::metadata(dir.join("f.bin")).unwrap().mtime(), 1_700_000_001);
                assert_eq!(_futime64(-1, stamp), -1);
                assert_eq!(errno::get(), errno::EBADF);
                let first = _wopen(file.as_ptr(), O_RDWR | O_BINARY, 0);
                let second = _wopen(file.as_ptr(), O_RDWR | O_BINARY, 0);
                assert!(first >= 0 && second >= 0);
                assert_eq!(_locking(first, 5, 2), -1);
                assert_eq!(errno::get(), EINVAL);
                assert_eq!(_locking(first, 2, 2), 0);
                assert_eq!(_locking(second, 2, 2), -1);
                assert_eq!(errno::get(), EACCES);
                assert_eq!(_locking(first, 0, 2), 0);
                assert_eq!(_locking(second, 2, 2), 0);
                assert_eq!(_close(second), 0);
                assert_eq!(_close(first), 0);
                let old = _umask(0o200);
                let created = _creat(b"S:\\readonly.test\0".as_ptr(), 0o600);
                assert_eq!(_umask(old), 0o200);
                assert!(created >= 0);
                assert_eq!(_close(created), 0);
                assert!(std::fs::metadata(dir.join("readonly.test")).unwrap().permissions().readonly());
            }
            let abs = _wfullpath(std::ptr::null_mut(), file.as_ptr(), 0);
            assert_eq!(from_wide(abs), "S:\\f.bin");
            assert!(crate::heap::free(abs.cast()));
            let sub = dir.join("quoted;dir");
            std::fs::create_dir_all(&sub).unwrap();
            std::fs::write(sub.join("search.test"), b"test").unwrap();
            let key = "WIN32_RT_UCRT_SEARCH_TEST";
            let previous = pr::get_env(key);
            let previous_crt = super::super::runtime::getenv_string(key);
            super::super::runtime::update_env(key, Some("S:\\missing;;\"S:\\quoted;dir\""));
            // A later Win32-only update must not redirect this CRT search.
            pr::set_env(key, Some("S:\\missing"));
            let mut search_result = [0xa5u8; 129];
            let path = search_result.as_mut_ptr().add(1).cast::<u16>();
            let env = crate::strings::to_wide_z(key);
            let fname = crate::strings::to_wide_z("search.test");
            assert_eq!(_wsearchenv_s(fname.as_ptr(), env.as_ptr(), path, 64), 0);
            assert_eq!(from_wide(path), "S:\\quoted;dir\\search.test");
            // Legacy wide CRT initialization is deferred until getenv is needed.
            wsearchenv_s_impl(file.as_ptr(), env.as_ptr(), path, 64,
                |_| panic!("unexpected invalid parameter"),
                || panic!("successful direct lookup should not read the environment"));
            assert_eq!(from_wide(path), "S:\\f.bin");
            assert_eq!(_wsearchenv_s(fname.as_ptr(), env.as_ptr(), path, 64), 0);
            let mut narrow = [0xa5u8; 64];
            let key_z = std::ffi::CString::new(key).unwrap().into_bytes_with_nul();
            assert_eq!(_searchenv_s(b"search.test\0".as_ptr(), key_z.as_ptr(), narrow.as_mut_ptr(), 64), 0);
            assert_eq!(from_ansi(narrow.as_ptr()), from_wide(path));
            super::super::runtime::update_env(key, previous_crt.as_deref());
            pr::set_env(key, previous.as_deref());
            assert_eq!(_searchenv_s(b"missing.test\0".as_ptr(), std::ptr::null(), path.cast(), 64), ENOENT);
            assert_eq!(search_result[1], 0);
            let mut search = [0xa5u8; 570];
            let dst = search.as_mut_ptr().add(1);
            let h = _findfirst64i32(b"S:\\f.bin\0".as_ptr(), dst);
            assert_ne!(h, -1);
            assert_eq!(dst.add(32).cast::<u32>().read_unaligned(), 5);
            assert_eq!(&search[37..44], b"f.bin\0\xa5");
            assert_eq!(_findnext64i32(h, dst), -1);
            assert_eq!(errno::get(), ENOENT);
            assert_eq!(_findclose(h), 0);
            assert_eq!(_findclose(h), -1);
            assert_eq!(errno::get(), ENOENT);
            assert_eq!(legacy_stats::_findclose(h), -1);
            assert_eq!(errno::get(), errno::EBADF);
            let pattern = crate::strings::to_wide_z("S:\\*.bin");
            let first: unsafe extern "win64" fn(*const u16, *mut u8) -> isize =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_wfindfirst32i64").unwrap());
            let h = first(pattern.as_ptr(), dst);
            assert_ne!(h, -1);
            assert_eq!(from_wide(dst.add(24).cast()), "f.bin");
            assert_eq!(dst.add(16).cast::<u64>().read_unaligned(), 5);
            assert_eq!(_wfindnext32i64(h, dst), -1);
            assert_eq!(errno::get(), ENOENT);
            assert_eq!(_findclose(h), 0);
            let h = _findfirst32i64(b"S:\\f.bin\0".as_ptr(), dst);
            assert_ne!(h, -1);
            assert_eq!(dst.add(16).cast::<u64>().read_unaligned(), 5);
            assert_eq!(&search[25..31], b"f.bin\0");
            assert_eq!(_findnext32i64(h, dst), -1);
            assert_eq!(_findclose(h), 0);
            let h = _wfindfirst64(pattern.as_ptr(), dst);
            assert_ne!(h, -1);
            assert_eq!(from_wide(dst.add(40).cast()), "f.bin");
            assert_eq!(dst.add(32).cast::<u64>().read_unaligned(), 5);
            assert_eq!(_findclose(h), 0);
            assert_eq!(_getdrives() & (1 << 18), 1 << 18);
            assert_eq!(_getdiskfree(19, dst.cast()), 0);
            let [total, free, sectors, bytes] = dst.cast::<[u32;4]>().read_unaligned();
            assert!(total >= free && sectors > 0 && bytes > 0);
            assert_eq!(legacy_stats::_getdiskfree(27, dst.cast()), err::ERROR_INVALID_PARAMETER);
            assert_eq!(_wgetdcwd(19, dst.cast(), 1), std::ptr::null_mut());
            assert_eq!(errno::get(), ERANGE);
            assert!(legacy_stats::_getdcwd(27, dst, 8).is_null());
            assert_eq!(errno::get(), EACCES);
            assert_eq!((search[0], search[569]), (0xa5, 0xa5));

            let mut buf = [0u8; 56];
            assert_eq!(_stat64(b"S:\\f.bin\0".as_ptr(), buf.as_mut_ptr()), 0);
            assert_eq!(u16::from_le_bytes([buf[6], buf[7]]) & 0xF000, 0x8000);
            assert_eq!(i64::from_le_bytes(buf[24..32].try_into().unwrap()), 5);
            assert_eq!(_stat64(b"S:\\nope\0".as_ptr(), buf.as_mut_ptr()), -1);
            assert_eq!(errno::get(), ENOENT);
            assert_eq!(_mkdir(b"S:\\d\0".as_ptr()), 0);
            assert_eq!(_mkdir(b"S:\\d\0".as_ptr()), -1);
            assert_eq!(_access(b"S:\\d\0".as_ptr(), 0), 0);
            assert_eq!(rename(b"S:\\f.bin\0".as_ptr(), b"S:\\g.bin\0".as_ptr()), 0);
            assert_eq!(remove(b"S:\\g.bin\0".as_ptr()), 0);
            assert_eq!(_rmdir(b"S:\\d\0".as_ptr()), 0);
        }
    }

    #[test]
    fn makepath_narrow_wide_unaligned_and_errors() {
        unsafe extern "win64" fn noop_iph(
            _: *const u16,
            _: *const u16,
            _: *const u16,
            _: u32,
            _: usize,
        ) {}
        struct IphGuard(usize);
        impl Drop for IphGuard {
            fn drop(&mut self) {
                unsafe {
                    crate::ucrt::runtime::_set_invalid_parameter_handler(self.0);
                }
            }
        }

        unsafe {
            let _iph = IphGuard(crate::ucrt::runtime::_set_invalid_parameter_handler(
                noop_iph as *const () as usize,
            ));

            // Narrow _makepath_s adds ':' to drive, '\\' to dir without separator, '.' to ext without dot.
            let mut out = [0u8; 64];
            assert_eq!(
                _makepath_s(
                    out.as_mut_ptr(),
                    out.len(),
                    b"C\0".as_ptr(),
                    b"\\Shaders\\DXIL\0".as_ptr(),
                    b"pixel\0".as_ptr(),
                    b"hlsl\0".as_ptr(),
                ),
                0
            );
            assert_eq!(from_ansi(out.as_ptr()), "C:\\Shaders\\DXIL\\pixel.hlsl");

            // Already-formatted drive/dir/ext are not doubled; NULL components are omitted cleanly.
            assert_eq!(
                _makepath_s(
                    out.as_mut_ptr(),
                    out.len(),
                    b"D:\0".as_ptr(),
                    b"sub/\0".as_ptr(),
                    std::ptr::null(),
                    b".bin\0".as_ptr(),
                ),
                0
            );
            assert_eq!(from_ansi(out.as_ptr()), "D:sub/.bin");

            // Narrow _makepath_s preserves arbitrary non-UTF-8 bytes verbatim (e.g. CP932)
            // without UTF-8 replacement expansion, and recognizes DBCS 0x5C trail bytes.
            let prev_mbcp = crate::ucrt::locale::_getmbcp();
            assert_eq!(crate::ucrt::locale::_setmbcp(932), 0);
            let mut exact = [0u8; 8]; // "C:\x95\x5C\\\x82\xA0\0" = 8 bytes
            let cp932_dir: [u8; 3] = [0x95, 0x5C, 0]; // '表' ends with 0x5C trail byte, not '\\'
            let cp932_fname: [u8; 3] = [0x82, 0xA0, 0]; // 'あ'
            assert_eq!(
                _makepath_s(
                    exact.as_mut_ptr(),
                    exact.len(),
                    b"C\0".as_ptr(),
                    cp932_dir.as_ptr(),
                    cp932_fname.as_ptr(),
                    std::ptr::null(),
                ),
                0
            );
            assert_eq!(&exact, &[b'C', b':', 0x95, 0x5C, b'\\', 0x82, 0xA0, 0]);
            assert_eq!(crate::ucrt::locale::_setmbcp(prev_mbcp), 0);

            // Wide _wmakepath_s with unaligned input & output buffers.
            let write_odd_wide = |s: &str| -> Vec<u8> {
                let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
                let mut raw = vec![0xAAu8; 1 + units.len() * 2];
                for (i, &u) in units.iter().enumerate() {
                    raw[1 + i * 2..1 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
                }
                raw
            };
            let rd = write_odd_wide("E");
            let rdir = write_odd_wide("\\game\\bin");
            let rf = write_odd_wide("d3d");
            let re = write_odd_wide("dll");
            let mut raw_out = [0xEEu8; 129];
            let odd_out = raw_out.as_mut_ptr().add(1) as *mut u16;
            assert!(!odd_out.is_aligned());
            assert_eq!(
                _wmakepath_s(
                    odd_out,
                    64,
                    rd.as_ptr().add(1) as *const u16,
                    rdir.as_ptr().add(1) as *const u16,
                    rf.as_ptr().add(1) as *const u16,
                    re.as_ptr().add(1) as *const u16,
                ),
                0
            );
            assert_eq!(from_wide(odd_out), "E:\\game\\bin\\d3d.dll");

            // Overflow clears path[0], sets ERANGE, and returns ERANGE; null/zero returns EINVAL.
            odd_out.write_unaligned(b'X' as u16);
            errno::set(0);
            assert_eq!(
                _wmakepath_s(
                    odd_out,
                    4,
                    rd.as_ptr().add(1) as *const u16,
                    rdir.as_ptr().add(1) as *const u16,
                    rf.as_ptr().add(1) as *const u16,
                    re.as_ptr().add(1) as *const u16,
                ),
                ERANGE
            );
            assert_eq!(odd_out.read_unaligned(), 0);
            assert_eq!(errno::get(), ERANGE);

            errno::set(0);
            assert_eq!(
                _wmakepath_s(
                    std::ptr::null_mut(),
                    16,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                ),
                EINVAL
            );
            assert_eq!(errno::get(), EINVAL);
        }
    }
}
