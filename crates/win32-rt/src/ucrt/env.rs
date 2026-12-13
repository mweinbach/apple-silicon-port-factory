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
use crate::process as pr;
use crate::types::err;
use crate::strings::{from_ansi, from_wide, leak_ansi_z, leak_wide_z};
use std::collections::HashMap;
use std::sync::Mutex;

// ---------------------------------------------------------------------------
// Environment
// ---------------------------------------------------------------------------

/// Stable pointers for getenv results: (NAME, value) -> leaked string.
static GETENV_CACHE: Mutex<Option<HashMap<(String, String), (usize, usize)>>> = Mutex::new(None);

fn cached(name: &str, value: &str) -> (usize, usize) {
    let mut g = GETENV_CACHE.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    *m.entry((name.to_ascii_uppercase(), value.to_string()))
        .or_insert_with(|| (leak_ansi_z(value) as usize, leak_wide_z(value) as usize))
}

pub unsafe extern "win64" fn getenv(name: *const u8) -> *mut u8 {
    if name.is_null() {
        errno::set(EINVAL);
        return std::ptr::null_mut();
    }
    let n = from_ansi(name);
    match pr::get_env(&n) {
        Some(v) => cached(&n, &v).0 as *mut u8,
        None => std::ptr::null_mut(),
    }
}
pub unsafe extern "win64" fn _wgetenv(name: *const u16) -> *mut u16 {
    if name.is_null() {
        errno::set(EINVAL);
        return std::ptr::null_mut();
    }
    let n = from_wide(name);
    match pr::get_env(&n) {
        Some(v) => cached(&n, &v).1 as *mut u16,
        None => std::ptr::null_mut(),
    }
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
        pr::get_env(&from_ansi(p)).map(String::into_bytes)
    })
}

pub unsafe extern "win64" fn _wgetenv_s(
    req: *mut usize,
    buf: *mut u16,
    n: usize,
    name: *const u16,
) -> i32 {
    getenv_checked(req, buf, n, name, |p| {
        pr::get_env(&from_wide(p)).map(|s| s.encode_utf16().collect())
    })
}

pub unsafe extern "win64" fn _dupenv_s(out: *mut *mut u8, len: *mut usize, name: *const u8) -> i32 {
    dupenv_checked(out, len, name, |p| {
        pr::get_env(&from_ansi(p)).map(String::into_bytes)
    })
}

pub unsafe extern "win64" fn _wdupenv_s(
    out: *mut *mut u16,
    len: *mut usize,
    name: *const u16,
) -> i32 {
    dupenv_checked(out, len, name, |p| {
        pr::get_env(&from_wide(p)).map(|s| s.encode_utf16().collect())
    })
}

fn putenv_kv(name: &str, value: &str) -> i32 {
    if name.is_empty() || name.contains('=') {
        errno::set(EINVAL);
        return -1;
    }
    pr::set_env(name, if value.is_empty() { None } else { Some(value) });
    unsafe { super::runtime::rebuild_environ() };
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
        return EINVAL;
    }
    if putenv_kv(&from_ansi(k), &from_ansi(v)) != 0 {
        EINVAL
    } else {
        0
    }
}
pub unsafe extern "win64" fn _wputenv_s(k: *const u16, v: *const u16) -> i32 {
    if k.is_null() || v.is_null() {
        return EINVAL;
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
    copy_units(out, units);
    out
}

pub unsafe extern "win64" fn _getcwd(buf: *mut u8, max: i32) -> *mut u8 {
    _getdcwd(0, buf, max)
}

pub unsafe extern "win64" fn _wgetcwd(buf: *mut u16, max: i32) -> *mut u16 {
    _wgetdcwd(0, buf, max)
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

pub unsafe extern "win64" fn _getdcwd(drive: i32, buf: *mut u8, max: i32) -> *mut u8 {
    match drive_directory(drive) {
        Some(s) => dir_result(s.as_bytes(), buf, max),
        None => std::ptr::null_mut(),
    }
}

pub unsafe extern "win64" fn _wgetdcwd(drive: i32, buf: *mut u16, max: i32) -> *mut u16 {
    match drive_directory(drive) {
        Some(s) => dir_result(&s.encode_utf16().collect::<Vec<_>>(), buf, max),
        None => std::ptr::null_mut(),
    }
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
    if drive > 26 || out.is_null() {
        return err::ERROR_INVALID_PARAMETER;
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
    out.cast::<[u32; 4]>()
        .write_unaligned([total, free, sectors, bytes]);
    0
}

#[derive(Clone, Copy)]
enum FindLayout {
    Time32,
    Time64Size32,
    Time64Size64,
}

// Convert the shared WIN32_FIND_DATA prefix and a name at offset 44 to the
// three layouts in Wine include/msvcrt/corecrt_io.h. Do not overwrite the
// alignment gap before time_create or the tail after the terminating NUL.
unsafe fn write_find_data(data: *const u8, out: *mut u8, wide: bool, layout: FindLayout) {
    let attrs = data.cast::<u32>().read_unaligned();
    out.cast::<u32>()
        .write_unaligned(if attrs == 0x80 { 0 } else { attrs });
    for i in 0..3 {
        let ticks = data.add(4 + 8 * i).cast::<u64>().read_unaligned();
        let seconds = (ticks / 10_000_000) as i64 - 11_644_473_600;
        match layout {
            FindLayout::Time32 => out
                .add(4 + 4 * i)
                .cast::<i32>()
                .write_unaligned(seconds as i32),
            _ => out.add(8 + 8 * i).cast::<i64>().write_unaligned(seconds),
        }
    }
    let low = data.add(32).cast::<u32>().read_unaligned();
    let name_offset = match layout {
        FindLayout::Time32 => {
            out.add(16).cast::<u32>().write_unaligned(low);
            20
        }
        FindLayout::Time64Size32 => {
            out.add(32).cast::<u32>().write_unaligned(low);
            36
        }
        FindLayout::Time64Size64 => {
            let high = data.add(28).cast::<u32>().read_unaligned();
            out.add(32)
                .cast::<u64>()
                .write_unaligned((high as u64) << 32 | low as u64);
            40
        }
    };
    let name = data.add(44);
    let unit = if wide { 2 } else { 1 };
    let len = (0..260)
        .find(|&i| {
            if wide {
                name.cast::<u16>().add(i).read_unaligned() == 0
            } else {
                *name.add(i) == 0
            }
        })
        .unwrap_or(259);
    std::ptr::copy_nonoverlapping(name, out.add(name_offset), (len + 1) * unit);
}

unsafe fn find_first<T>(spec: *const T, out: *mut u8, layout: FindLayout) -> isize {
    if spec.is_null() || out.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    // Keep Win32's internal WCHAR buffer aligned even for an unaligned CRT guest.
    let mut storage = [0u64; 592 / 8];
    let data = storage.as_mut_ptr().cast::<u8>();
    let wide = std::mem::size_of::<T>() == 2;
    let handle = if wide {
        file::FindFirstFileW(spec.cast(), data)
    } else {
        file::FindFirstFileA(spec.cast(), data)
    };
    if handle == file::INVALID_HANDLE_VALUE {
        dir_error(crate::teb::last_error());
        return -1;
    }
    write_find_data(data, out, wide, layout);
    handle as isize
}

unsafe fn find_next(handle: isize, out: *mut u8, wide: bool, layout: FindLayout) -> i32 {
    if out.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    let mut storage = [0u64; 592 / 8];
    let data = storage.as_mut_ptr().cast::<u8>();
    let ok = if wide {
        file::FindNextFileW(handle as _, data)
    } else {
        file::FindNextFileA(handle as _, data)
    };
    if ok == 0 {
        dir_error(crate::teb::last_error());
        return -1;
    }
    write_find_data(data, out, wide, layout);
    0
}

macro_rules! find_exports {
    ($first:ident, $next:ident, $unit:ty, $layout:ident) => {
        pub unsafe extern "win64" fn $first(spec: *const $unit, out: *mut u8) -> isize {
            find_first(spec, out, FindLayout::$layout)
        }
        pub unsafe extern "win64" fn $next(handle: isize, out: *mut u8) -> i32 {
            find_next(
                handle,
                out,
                std::mem::size_of::<$unit>() == 2,
                FindLayout::$layout,
            )
        }
    };
}

// @exports _findfirst32 _findnext32 _findfirst64i32 _findnext64i32 _findfirst64 _findnext64
// @exports _wfindfirst32 _wfindnext32 _wfindfirst64i32 _wfindnext64i32 _wfindfirst64 _wfindnext64
find_exports!(_findfirst32, _findnext32, u8, Time32);
find_exports!(_findfirst64i32, _findnext64i32, u8, Time64Size32);
find_exports!(_findfirst64, _findnext64, u8, Time64Size64);
find_exports!(_wfindfirst32, _wfindnext32, u16, Time32);
find_exports!(_wfindfirst64i32, _wfindnext64i32, u16, Time64Size32);
find_exports!(_wfindfirst64, _wfindnext64, u16, Time64Size64);

pub unsafe extern "win64" fn _findclose(handle: isize) -> i32 {
    if file::FindClose(handle as _) == 0 {
        dir_error(crate::teb::last_error());
        return -1;
    }
    0
}

fn chdir_str(p: &str) -> i32 {
    match crate::path::to_host(p) {
        Some(h) if h.is_dir() => {
            crate::path::set_cwd(p);
            0
        }
        _ => {
            errno::set(ENOENT);
            -1
        }
    }
}
pub unsafe extern "win64" fn _chdir(p: *const u8) -> i32 {
    if p.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    chdir_str(&from_ansi(p))
}
pub unsafe extern "win64" fn _wchdir(p: *const u16) -> i32 {
    if p.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    chdir_str(&from_wide(p))
}

// ---------------------------------------------------------------------------
// stat family
// ---------------------------------------------------------------------------

struct StatInfo {
    mode: u16,
    size: i64,
    atime: i64,
    mtime: i64,
    ctime: i64,
    rdev_dev: u32,
}

fn mode_bits(st: &libc::stat, win_path: Option<&str>) -> u16 {
    let fmt = st.st_mode as u32 & libc::S_IFMT as u32;
    let mut m: u16 = match fmt {
        x if x == libc::S_IFDIR as u32 => 0x4000,
        x if x == libc::S_IFREG as u32 => 0x8000,
        x if x == libc::S_IFIFO as u32 => 0x1000,
        _ => 0x2000,
    };
    let mut perm: u16 = 0x100; // read
    if st.st_mode as u32 & 0o200 != 0 {
        perm |= 0x80;
    }
    let exec_ext = win_path.is_some_and(|p| {
        let l = p.to_ascii_lowercase();
        [".exe", ".com", ".bat", ".cmd"].iter().any(|e| l.ends_with(e))
    });
    if m == 0x4000 || exec_ext {
        perm |= 0x40;
    }
    m |= perm | (perm >> 3) | (perm >> 6);
    m
}

fn stat_host(st: &libc::stat, win: Option<&str>) -> StatInfo {
    let drive = win.and_then(|p| p.as_bytes().first().copied()).filter(|c| c.is_ascii_alphabetic()).map(|c| (c.to_ascii_uppercase() - b'A') as u32);
    StatInfo {
        mode: mode_bits(st, win),
        size: st.st_size,
        atime: st.st_atime,
        mtime: st.st_mtime,
        ctime: st.st_ctime,
        rdev_dev: drive.unwrap_or(2),
    }
}

fn stat_path(win: &str) -> Option<StatInfo> {
    let full = crate::path::absolute(win);
    let Some(h) = crate::path::to_host(&full) else {
        errno::set(ENOENT);
        return None;
    };
    let c = std::ffi::CString::new(h.as_os_str().as_encoded_bytes()).ok()?;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::stat(c.as_ptr(), &mut st) } != 0 {
        errno::set_from_host();
        return None;
    }
    Some(stat_host(&st, Some(&full)))
}

fn stat_fd(fd: i32) -> Option<StatInfo> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        errno::set(super::errno::EBADF);
        return None;
    }
    let mut i = stat_host(&st, None);
    if i.mode & 0xF000 != 0x8000 {
        i.rdev_dev = fd as u32;
    } else {
        i.rdev_dev = 0;
    }
    Some(i)
}

/// Layouts: (size field offset, size is 64-bit, times are 64-bit).
#[derive(Clone, Copy)]
enum Layout {
    S64,    // _stat64: size i64 @24, times i64 @32
    S64i32, // _stat64i32: size i32 @20, times i64 @24
    S32i64, // _stat32i64: size i64 @24, times i32 @32
    S32,    // _stat32: size i32 @20, times i32 @24
}

unsafe fn fill(p: *mut u8, i: &StatInfo, l: Layout) {
    let w16 = |o: usize, v: u16| std::ptr::write_unaligned(p.add(o) as *mut u16, v);
    let w32 = |o: usize, v: u32| std::ptr::write_unaligned(p.add(o) as *mut u32, v);
    let w64 = |o: usize, v: u64| std::ptr::write_unaligned(p.add(o) as *mut u64, v);
    let size = match l {
        Layout::S64 => 56,
        Layout::S64i32 | Layout::S32i64 => 48,
        Layout::S32 => 36,
    };
    std::ptr::write_bytes(p, 0, size);
    w32(0, i.rdev_dev);
    w16(6, i.mode);
    w16(8, 1);
    w32(16, i.rdev_dev);
    match l {
        Layout::S64 => {
            w64(24, i.size as u64);
            w64(32, i.atime as u64);
            w64(40, i.mtime as u64);
            w64(48, i.ctime as u64);
        }
        Layout::S64i32 => {
            w32(20, i.size as u32);
            w64(24, i.atime as u64);
            w64(32, i.mtime as u64);
            w64(40, i.ctime as u64);
        }
        Layout::S32i64 => {
            w64(24, i.size as u64);
            w32(32, i.atime as u32);
            w32(36, i.mtime as u32);
            w32(40, i.ctime as u32);
        }
        Layout::S32 => {
            w32(20, i.size as u32);
            w32(24, i.atime as u32);
            w32(28, i.mtime as u32);
            w32(32, i.ctime as u32);
        }
    }
}

macro_rules! stat_fns {
    ($($name:ident, $wname:ident, $fname:ident => $layout:expr;)*) => {$(
        pub unsafe extern "win64" fn $name(path: *const u8, buf: *mut u8) -> i32 {
            if path.is_null() || buf.is_null() { errno::set(EINVAL); return -1; }
            match stat_path(&from_ansi(path)) { Some(i) => { fill(buf, &i, $layout); 0 } None => -1 }
        }
        pub unsafe extern "win64" fn $wname(path: *const u16, buf: *mut u8) -> i32 {
            if path.is_null() || buf.is_null() { errno::set(EINVAL); return -1; }
            match stat_path(&from_wide(path)) { Some(i) => { fill(buf, &i, $layout); 0 } None => -1 }
        }
        pub unsafe extern "win64" fn $fname(fd: i32, buf: *mut u8) -> i32 {
            if buf.is_null() { errno::set(EINVAL); return -1; }
            match stat_fd(fd) { Some(i) => { fill(buf, &i, $layout); 0 } None => -1 }
        }
    )*};
}

// @exports _stat64 _wstat64 _fstat64 _stat64i32 _wstat64i32 _fstat64i32 _stat32i64 _wstat32i64 _fstat32i64 _stat32 _wstat32 _fstat32
stat_fns! {
    _stat64, _wstat64, _fstat64 => Layout::S64;
    _stat64i32, _wstat64i32, _fstat64i32 => Layout::S64i32;
    _stat32i64, _wstat32i64, _fstat32i64 => Layout::S32i64;
    _stat32, _wstat32, _fstat32 => Layout::S32;
}

// ---------------------------------------------------------------------------
// access / mkdir / rmdir / remove / rename
// ---------------------------------------------------------------------------

fn access_str(p: &str, mode: i32) -> i32 {
    let Some(i) = stat_path(p) else { return errno::ENOENT };
    if mode & 2 != 0 && i.mode & 0x80 == 0 {
        return EACCES;
    }
    if mode & !6 != 0 {
        return EINVAL;
    }
    0
}
pub unsafe extern "win64" fn _access(p: *const u8, mode: i32) -> i32 {
    if p.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    match access_str(&from_ansi(p), mode) {
        0 => 0,
        e => {
            errno::set(e);
            -1
        }
    }
}
pub unsafe extern "win64" fn _waccess(p: *const u16, mode: i32) -> i32 {
    if p.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    match access_str(&from_wide(p), mode) {
        0 => 0,
        e => {
            errno::set(e);
            -1
        }
    }
}
pub unsafe extern "win64" fn _access_s(p: *const u8, mode: i32) -> i32 {
    if p.is_null() {
        return EINVAL;
    }
    access_str(&from_ansi(p), mode)
}
pub unsafe extern "win64" fn _waccess_s(p: *const u16, mode: i32) -> i32 {
    if p.is_null() {
        return EINVAL;
    }
    access_str(&from_wide(p), mode)
}

fn io_err(e: std::io::Error) -> i32 {
    let code = e.raw_os_error().map(errno::from_host).unwrap_or(EINVAL);
    errno::set(code);
    -1
}

fn host_or_enoent(p: &str) -> Option<std::path::PathBuf> {
    let h = crate::path::to_host(p);
    if h.is_none() {
        errno::set(ENOENT);
    }
    h
}

fn mkdir_str(p: &str) -> i32 {
    let Some(h) = host_or_enoent(p) else { return -1 };
    if crate::path::is_protected_host_write(&h) {
        errno::set(EACCES);
        return -1;
    }
    std::fs::create_dir(&h).map(|_| 0).unwrap_or_else(io_err)
}
fn rmdir_str(p: &str) -> i32 {
    let Some(h) = host_or_enoent(p) else { return -1 };
    if crate::path::is_protected_host_remove_or_rename(&h) {
        errno::set(EACCES);
        return -1;
    }
    std::fs::remove_dir(&h).map(|_| 0).unwrap_or_else(io_err)
}
fn remove_str(p: &str) -> i32 {
    let Some(h) = host_or_enoent(p) else { return -1 };
    if crate::path::is_protected_host_remove_or_rename(&h) {
        errno::set(EACCES);
        return -1;
    }
    if h.is_dir() {
        errno::set(EACCES);
        return -1;
    }
    std::fs::remove_file(&h).map(|_| 0).unwrap_or_else(io_err)
}
fn rename_str(a: &str, b: &str) -> i32 {
    let (Some(ha), Some(hb)) = (host_or_enoent(a), host_or_enoent(b)) else { return -1 };
    if crate::path::is_protected_host_remove_or_rename(&ha)
        || crate::path::is_protected_host_remove_or_rename(&hb)
    {
        errno::set(EACCES);
        return -1;
    }
    if !ha.exists() {
        errno::set(ENOENT);
        return -1;
    }
    // Windows rename() fails if the destination exists.
    if hb.exists() && !hb.as_os_str().eq_ignore_ascii_case(ha.as_os_str()) {
        errno::set(EACCES);
        return -1;
    }
    std::fs::rename(&ha, &hb).map(|_| 0).unwrap_or_else(io_err)
}

pub unsafe extern "win64" fn _mkdir(p: *const u8) -> i32 {
    mkdir_str(&from_ansi(p))
}
pub unsafe extern "win64" fn _wmkdir(p: *const u16) -> i32 {
    mkdir_str(&from_wide(p))
}
pub unsafe extern "win64" fn _rmdir(p: *const u8) -> i32 {
    rmdir_str(&from_ansi(p))
}
pub unsafe extern "win64" fn _wrmdir(p: *const u16) -> i32 {
    rmdir_str(&from_wide(p))
}
pub unsafe extern "win64" fn remove(p: *const u8) -> i32 {
    remove_str(&from_ansi(p))
}
pub unsafe extern "win64" fn _wremove(p: *const u16) -> i32 {
    remove_str(&from_wide(p))
}
pub unsafe extern "win64" fn _unlink(p: *const u8) -> i32 {
    remove_str(&from_ansi(p))
}
pub unsafe extern "win64" fn _wunlink(p: *const u16) -> i32 {
    remove_str(&from_wide(p))
}
pub unsafe extern "win64" fn rename(a: *const u8, b: *const u8) -> i32 {
    rename_str(&from_ansi(a), &from_ansi(b))
}
pub unsafe extern "win64" fn _wrename(a: *const u16, b: *const u16) -> i32 {
    rename_str(&from_wide(a), &from_wide(b))
}

pub unsafe extern "win64" fn _chmod(path: *const u8, flags: i32) -> i32 {
    if path.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    let wide = crate::strings::to_wide_z(&from_ansi(path));
    _wchmod(wide.as_ptr(), flags)
}

pub unsafe extern "win64" fn _wchmod(path: *const u16, flags: i32) -> i32 {
    if path.is_null() {
        errno::set(EINVAL);
        return -1;
    }
    let attrs = file::GetFileAttributesW(path);
    if attrs != file::INVALID_FILE_ATTRIBUTES {
        // _S_IWRITE is the only mode bit that participates in the DOS attribute change.
        let update = if flags & 0o200 != 0 {
            attrs & !file::FILE_ATTRIBUTE_READONLY
        } else {
            attrs | file::FILE_ATTRIBUTE_READONLY
        };
        if update == attrs || file::SetFileAttributesW(path, update) != 0 {
            return 0;
        }
    }
    dir_error(crate::teb::last_error());
    -1
}

pub unsafe extern "win64" fn _fullpath(buf: *mut u8, p: *const u8, max: usize) -> *mut u8 {
    let full = if p.is_null() || *p == 0 {
        crate::path::cwd()
    } else {
        crate::path::absolute(&from_ansi(p))
    };
    let cap = if buf.is_null() {
        0
    } else {
        max.min(i32::MAX as usize) as i32
    };
    dir_result(full.as_bytes(), buf, cap)
}

pub unsafe extern "win64" fn _wfullpath(buf: *mut u16, p: *const u16, max: usize) -> *mut u16 {
    let full = if p.is_null() || p.read_unaligned() == 0 {
        crate::path::cwd()
    } else {
        crate::path::absolute(&from_wide(p))
    };
    let cap = if buf.is_null() {
        0
    } else {
        max.min(i32::MAX as usize) as i32
    };
    dir_result(&full.encode_utf16().collect::<Vec<_>>(), buf, cap)
}

unsafe fn search_path<T: Copy + Default>(
    filename: *const T,
    env: *const T,
    out: *mut T,
    count: usize,
    read: unsafe fn(*const T) -> String,
    encode: impl Fn(&str) -> Vec<T>,
) -> i32 {
    if filename.is_null() || out.is_null() || count == 0 {
        return invalid_env("_searchenv_s: invalid path or output");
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

    // Use the guest process environment. Quoted semicolons belong to the
    // directory name, and an empty element does not terminate the search.
    if !name.is_empty() && !env.is_null() {
        if let Some(paths) = pr::get_env(&read(env)) {
            let mut quoted = false;
            let mut dir = String::new();
            for ch in paths.chars().map(Some).chain(std::iter::once(None)) {
                match ch {
                    Some('"') => {
                        quoted = !quoted;
                        continue;
                    }
                    Some(';') if !quoted => {}
                    Some(c) => {
                        dir.push(c);
                        continue;
                    }
                    None => {}
                }
                if dir.is_empty() {
                    continue;
                }
                if !dir.ends_with(['\\', '/']) {
                    dir.push('\\');
                }
                dir.push_str(&name);
                let candidate = encode(&dir);
                if candidate.len() < 260 && exists(&dir) {
                    if candidate.len() >= count {
                        errno::set(ERANGE);
                        super::runtime::invalid_parameter("_searchenv_s: output too small");
                        return ERANGE;
                    }
                    copy_units(out, &candidate);
                    return 0;
                }
                dir.clear();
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
    search_path(filename, env, out, count, from_ansi, |s| {
        s.as_bytes().to_vec()
    })
}

pub unsafe extern "win64" fn _wsearchenv_s(
    filename: *const u16,
    env: *const u16,
    out: *mut u16,
    count: usize,
) -> i32 {
    search_path(
        filename,
        env,
        out,
        count,
        from_wide,
        crate::strings::to_wide,
    )
}

pub unsafe extern "win64" fn _searchenv(filename: *const u8, env: *const u8, out: *mut u8) {
    let _ = _searchenv_s(filename, env, out, 260);
}

pub unsafe extern "win64" fn _wsearchenv(filename: *const u16, env: *const u16, out: *mut u16) {
    let _ = _wsearchenv_s(filename, env, out, 260);
}

// Walk the original bytes/code units. A DBCS trail byte can be a backslash,
// and a lone UTF-16 surrogate must round trip unchanged.
unsafe fn split_path_units<T: Copy + Default + Into<u32>>(
    path: *const T,
    outputs: [(*mut T, usize); 4],
) -> i32 {
    if path.is_null() || outputs.iter().any(|(p, n)| p.is_null() != (*n == 0)) {
        errno::set(EINVAL);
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
    )
}

unsafe fn split_unchecked<T: Copy + Default + Into<u32>>(path: *const T, outputs: [*mut T; 4]) {
    let mut sizes = [3, 256, 256, 256].into_iter();
    let parts = outputs.map(|p| {
        let cap = sizes.next().unwrap();
        (p, if p.is_null() { 0 } else { cap })
    });
    let _ = split_path_units(path, parts);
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
    if path.is_null() || size == 0 {
        errno::set(EINVAL);
        super::runtime::invalid_parameter("_makepath_s");
        return EINVAL;
    }
    let d = if drive.is_null() { None } else { Some(crate::strings::cstr_slice(drive)) };
    let dr = if dir.is_null() { None } else { Some(crate::strings::cstr_slice(dir)) };
    let f = if fname.is_null() { None } else { Some(crate::strings::cstr_slice(fname)) };
    let e = if ext.is_null() { None } else { Some(crate::strings::cstr_slice(ext)) };
    let bytes = compose_win_path_bytes(d, dr, f, e);
    if bytes.len() + 1 > size {
        *path = 0;
        errno::set(ERANGE);
        super::runtime::invalid_parameter("_makepath_s");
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
    if path.is_null() || size == 0 {
        errno::set(EINVAL);
        super::runtime::invalid_parameter("_wmakepath_s");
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
    if units.len() + 1 > size {
        path.write_unaligned(0);
        errno::set(ERANGE);
        super::runtime::invalid_parameter("_wmakepath_s");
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
                (FindLayout::Time64Size32, 36),
                (FindLayout::Time64Size64, 40),
            ] {
                let mut buf = [0xa5u8; 64];
                let dst = buf.as_mut_ptr().add(1);
                write_find_data(data.as_ptr(), dst, false, layout);
                assert_eq!(dst.cast::<u32>().read_unaligned(), 0);
                if matches!(layout, FindLayout::Time32) {
                    assert_eq!(
                        dst.add(12).cast::<i32>().read_unaligned(),
                        seconds[2] as i32
                    );
                    assert_eq!(dst.add(16).cast::<u32>().read_unaligned(), 13);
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
    fn secure_environment_roundtrips_utf16_unaligned_and_owns_its_copy() {
        let key = "WIN32_RT_UCRT_DUPENV_TEST";
        let name = crate::strings::to_wide_z(key);
        let value = "a😀";
        let previous = pr::get_env(key);
        pr::set_env(key, Some(value));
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
            pr::set_env(key, None);
            assert_eq!(from_wide(copy), value);
            assert!(crate::heap::free(copy.cast()));
            assert_eq!(_wdupenv_s(out, len, name.as_ptr()), 0);
            assert!(out.read_unaligned().is_null());
            assert_eq!(len.read_unaligned(), 0);
            for array in [buffer, lengths, slots] {
                assert_eq!((array[0], array[9]), (0xa5, 0xa5));
            }
        }
        pr::set_env(key, previous.as_deref());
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
            assert_eq!(_splitpath_s(input.as_ptr(), z, 3, z, 0, z, 0, z, 0), EINVAL);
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

    #[test]
    fn stat_and_dirs() {
        let dir = std::env::temp_dir().join("aw2_env_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("f.bin"), b"12345").unwrap();
        crate::path::add_mount("S:\\", &dir);
        unsafe {
            assert_eq!(_chmod(b"S:\\f.bin\0".as_ptr(), 0o400), 0);
            assert!(std::fs::metadata(dir.join("f.bin")).unwrap().permissions().readonly());
            let file = crate::strings::to_wide_z("S:\\f.bin");
            assert_eq!(_wchmod(file.as_ptr(), 0o600), 0);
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
            pr::set_env(key, Some("S:\\missing;;\"S:\\quoted;dir\""));
            let mut search_result = [0xa5u8; 129];
            let path = search_result.as_mut_ptr().add(1).cast::<u16>();
            let env = crate::strings::to_wide_z(key);
            let fname = crate::strings::to_wide_z("search.test");
            assert_eq!(_wsearchenv_s(fname.as_ptr(), env.as_ptr(), path, 64), 0);
            assert_eq!(from_wide(path), "S:\\quoted;dir\\search.test");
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
            assert_eq!(errno::get(), errno::EBADF);
            let pattern = crate::strings::to_wide_z("S:\\*.bin");
            let h = _wfindfirst64(pattern.as_ptr(), dst);
            assert_ne!(h, -1);
            assert_eq!(from_wide(dst.add(40).cast()), "f.bin");
            assert_eq!(dst.add(32).cast::<u64>().read_unaligned(), 5);
            assert_eq!(_findclose(h), 0);
            assert_eq!(_getdrives() & (1 << 18), 1 << 18);
            assert_eq!(_getdiskfree(19, dst.cast()), 0);
            let [total, free, sectors, bytes] = dst.cast::<[u32;4]>().read_unaligned();
            assert!(total >= free && sectors > 0 && bytes > 0);
            assert_eq!(_getdiskfree(27, dst.cast()), err::ERROR_INVALID_PARAMETER);
            assert_eq!(_wgetdcwd(19, dst.cast(), 1), std::ptr::null_mut());
            assert_eq!(errno::get(), ERANGE);
            assert!(_getdcwd(27, dst, 8).is_null());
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
