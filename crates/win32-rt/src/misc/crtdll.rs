// Ported from Wine 11.23 dlls/crtdll/ (LGPL-2.1-or-later)
//! `crtdll.dll` — Windows NT 3.x / 4.0 legacy C runtime library.
//!
//! Core C, heap, stdio, string, math, locale, and time exports forward directly to
//! `crate::ucrt`, `crate::msvcrt`, and `crate::misc::vcruntime140`. Legacy `*_dll` data
//! symbols, variadic `printf`/`scanf` wrappers, Bessel/float-formatting helpers, multibyte
//! string helpers, and `crtdll`-specific entry points are implemented here and shared with
//! [`crate::misc::msvcr120`] where applicable.

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

use crate::kernel32::file::{
    FindClose, FindFirstFileA, FindNextFileA, GetCurrentDirectoryA, GetLogicalDrives,
    SetCurrentDirectoryA,
};
use crate::kernel32::module::{FreeLibrary, GetProcAddress, LoadLibraryA};
use crate::kernel32::time::Sleep;
use crate::types::INVALID_HANDLE_VALUE;
use crate::ucrt::printf::{
    LEGACY_MSVCRT_COMPATIBILITY, LEGACY_THREE_DIGIT_EXPONENTS, LEGACY_VSPRINTF_NULL_TERMINATION,
    __stdio_common_vfprintf, __stdio_common_vfwprintf, __stdio_common_vsprintf,
    __stdio_common_vswprintf,
};
use crate::ucrt::scanf::{
    __stdio_common_vfscanf, __stdio_common_vsscanf, __stdio_common_vswscanf,
};
use crate::va::win64_varargs_thunk;
use crate::{Export, Ptr};

pub static ORDINALS: &[(u16, &str)] = &[];

const LEGACY_FMT_OPTS: u64 =
    LEGACY_VSPRINTF_NULL_TERMINATION | LEGACY_MSVCRT_COMPATIBILITY | LEGACY_THREE_DIGIT_EXPONENTS;

mod host_libm {
    extern "C" {
        pub fn j0(x: f64) -> f64;
        pub fn j1(x: f64) -> f64;
        pub fn jn(n: i32, x: f64) -> f64;
        pub fn y0(x: f64) -> f64;
        pub fn y1(x: f64) -> f64;
        pub fn yn(n: i32, x: f64) -> f64;
    }
}

// ---------------------------------------------------------------------------
// Legacy `*_dll` data exports
// ---------------------------------------------------------------------------

#[repr(C)]
pub(crate) struct SyncStatic<T>(pub(crate) T);
unsafe impl<T> Sync for SyncStatic<T> {}

static HUGE_DLL: f64 = f64::INFINITY;
static ARGC_DLL: AtomicI32 = AtomicI32::new(1);
static ARGV0_STR: &[u8] = b"program.exe\0";
static ARGV_ARR: SyncStatic<[*const u8; 2]> = SyncStatic([ARGV0_STR.as_ptr(), ptr::null()]);
static ARGV_DLL: SyncStatic<*const *const u8> = SyncStatic(ARGV_ARR.0.as_ptr());
static ENVIRON_EMPTY: SyncStatic<[*const u8; 1]> = SyncStatic([ptr::null()]);
static ENVIRON_DLL: SyncStatic<*const *const u8> = SyncStatic(ENVIRON_EMPTY.0.as_ptr());
static MB_CUR_MAX_DLL: AtomicI32 = AtomicI32::new(1);
static ACMDLINE_STR: &[u8] = b"program.exe\0";
static ACMDLINE_DLL: SyncStatic<*const u8> = SyncStatic(ACMDLINE_STR.as_ptr());
static PGMPTR_DLL: SyncStatic<*const u8> = SyncStatic(ARGV0_STR.as_ptr());
static AEXIT_RTN_DLL: AtomicUsize = AtomicUsize::new(0);
static BASEMAJOR_DLL: AtomicI32 = AtomicI32::new(10);
static BASEMINOR_DLL: AtomicI32 = AtomicI32::new(0);
static BASEVERSION_DLL: AtomicI32 = AtomicI32::new(0x0a00);
static COMMODE_DLL: AtomicI32 = AtomicI32::new(0);
static CPUMODE_DLL: AtomicI32 = AtomicI32::new(1);
static DAYLIGHT_DLL: AtomicI32 = AtomicI32::new(0);
static FMODE_DLL: AtomicI32 = AtomicI32::new(0x4000); // _O_TEXT
static OSMAJOR_DLL: AtomicI32 = AtomicI32::new(10);
static OSMINOR_DLL: AtomicI32 = AtomicI32::new(0);
static OSMODE_DLL: AtomicI32 = AtomicI32::new(1);
static OSVER_DLL: AtomicI32 = AtomicI32::new(19041);
static OSVERSION_DLL: AtomicI32 = AtomicI32::new(0x0a00);
static WINMAJOR_DLL: AtomicI32 = AtomicI32::new(10);
static WINMINOR_DLL: AtomicI32 = AtomicI32::new(0);
static WINVER_DLL: AtomicI32 = AtomicI32::new(0x0a00);
static TIMEZONE_DLL: AtomicI32 = AtomicI32::new(0);
static TZ_UTC: &[u8] = b"UTC\0";
static TZ_EMPTY: &[u8] = b"\0";
static TZNAME_DLL: SyncStatic<[*const u8; 2]> = SyncStatic([TZ_UTC.as_ptr(), TZ_EMPTY.as_ptr()]);
static SYS_NERR_DLL: AtomicI32 = AtomicI32::new(43);
pub(crate) static SYS_ERRLIST_43: SyncStatic<[*const u8; 43]> = SyncStatic([
    b"No error\0".as_ptr(),
    b"Operation not permitted\0".as_ptr(),
    b"No such file or directory\0".as_ptr(),
    b"No such process\0".as_ptr(),
    b"Interrupted function call\0".as_ptr(),
    b"Input/output error\0".as_ptr(),
    b"No such device or address\0".as_ptr(),
    b"Arg list too long\0".as_ptr(),
    b"Exec format error\0".as_ptr(),
    b"Bad file descriptor\0".as_ptr(),
    b"No child processes\0".as_ptr(),
    b"Resource temporarily unavailable\0".as_ptr(),
    b"Not enough space\0".as_ptr(),
    b"Permission denied\0".as_ptr(),
    b"Bad address\0".as_ptr(),
    b"Unknown error\0".as_ptr(),
    b"Resource device\0".as_ptr(),
    b"File exists\0".as_ptr(),
    b"Improper link\0".as_ptr(),
    b"No such device\0".as_ptr(),
    b"Not a directory\0".as_ptr(),
    b"Is a directory\0".as_ptr(),
    b"Invalid argument\0".as_ptr(),
    b"Too many open files in system\0".as_ptr(),
    b"Too many open files\0".as_ptr(),
    b"Inappropriate I/O control operation\0".as_ptr(),
    b"Unknown error\0".as_ptr(),
    b"File too large\0".as_ptr(),
    b"No space left on device\0".as_ptr(),
    b"Invalid seek\0".as_ptr(),
    b"Read-only file system\0".as_ptr(),
    b"Too many links\0".as_ptr(),
    b"Broken pipe\0".as_ptr(),
    b"Domain error\0".as_ptr(),
    b"Result too large\0".as_ptr(),
    b"Unknown error\0".as_ptr(),
    b"Resource deadlock avoided\0".as_ptr(),
    b"Unknown error\0".as_ptr(),
    b"Filename too long\0".as_ptr(),
    b"No locks available\0".as_ptr(),
    b"Function not implemented\0".as_ptr(),
    b"Directory not empty\0".as_ptr(),
    b"Illegal byte sequence\0".as_ptr(),
]);
static IOB_LEGACY: SyncStatic<[u8; 48 * 3]> = SyncStatic([0u8; 48 * 3]);
static MBCTYPE_TBL: [u8; 257] = [0u8; 257];
static NEW_HANDLER: AtomicUsize = AtomicUsize::new(0);
static UMASK_VAL: AtomicI32 = AtomicI32::new(0);

pub(crate) const fn build_ascii_ctype_table() -> [u16; 257] {
    let mut t = [0u16; 257];
    let mut i = 0usize;
    while i < 128 {
        let b = i as u8;
        let mut m = 0u16;
        if b >= b'A' && b <= b'Z' {
            m |= 0x0001;
        }
        if b >= b'a' && b <= b'z' {
            m |= 0x0002;
        }
        if b >= b'0' && b <= b'9' {
            m |= 0x0004;
        }
        if b == b' ' || (b >= 0x09 && b <= 0x0d) {
            m |= 0x0008;
        }
        if (b >= 0x21 && b <= 0x2f)
            || (b >= 0x3a && b <= 0x40)
            || (b >= 0x5b && b <= 0x60)
            || (b >= 0x7b && b <= 0x7e)
        {
            m |= 0x0010;
        }
        if b <= 0x1f || b == 0x7f {
            m |= 0x0020;
        }
        if b == b' ' {
            m |= 0x0040;
        }
        if (b >= b'0' && b <= b'9') || (b >= b'A' && b <= b'F') || (b >= b'a' && b <= b'f') {
            m |= 0x0080;
        }
        if (b >= b'A' && b <= b'Z') || (b >= b'a' && b <= b'z') {
            m |= 0x0100;
        }
        t[i + 1] = m;
        i += 1;
    }
    t
}

static CTYPE_TBL: [u16; 257] = build_ascii_ctype_table();
static PCTYPE_PTR: SyncStatic<*const u16> = SyncStatic(unsafe { CTYPE_TBL.as_ptr().add(1) });

// ---------------------------------------------------------------------------
// Variadic `printf` / `scanf` exports (auto-exported by `build.rs` via
// `win64_varargs_thunk!` — NOT duplicated in `EXTRA_EXPORTS`)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn printf_impl(args: *const u64) -> i32 {
    let fmt = ptr::read_unaligned(args) as usize as *const u8;
    let va = args.add(1) as *const u8;
    let stdout = crate::ucrt::stdio::__acrt_iob_func(1).cast();
    __stdio_common_vfprintf(LEGACY_FMT_OPTS, stdout, fmt, ptr::null_mut(), va)
}

unsafe extern "win64" fn fprintf_impl(args: *const u64) -> i32 {
    let stream = ptr::read_unaligned(args) as usize as *mut c_void;
    let fmt = ptr::read_unaligned(args.add(1)) as usize as *const u8;
    let va = args.add(2) as *const u8;
    __stdio_common_vfprintf(LEGACY_FMT_OPTS, stream, fmt, ptr::null_mut(), va)
}

unsafe extern "win64" fn sprintf_impl(args: *const u64) -> i32 {
    let buf = ptr::read_unaligned(args) as usize as *mut u8;
    let fmt = ptr::read_unaligned(args.add(1)) as usize as *const u8;
    let va = args.add(2) as *const u8;
    __stdio_common_vsprintf(LEGACY_FMT_OPTS, buf, usize::MAX, fmt, ptr::null_mut(), va)
}

unsafe extern "win64" fn snprintf_impl(args: *const u64) -> i32 {
    let buf = ptr::read_unaligned(args) as usize as *mut u8;
    let count = ptr::read_unaligned(args.add(1)) as usize;
    let fmt = ptr::read_unaligned(args.add(2)) as usize as *const u8;
    let va = args.add(3) as *const u8;
    __stdio_common_vsprintf(LEGACY_FMT_OPTS, buf, count, fmt, ptr::null_mut(), va)
}

unsafe extern "win64" fn wprintf_impl(args: *const u64) -> i32 {
    let fmt = ptr::read_unaligned(args) as usize as *const u16;
    let va = args.add(1) as *const u8;
    let stdout = crate::ucrt::stdio::__acrt_iob_func(1).cast();
    __stdio_common_vfwprintf(LEGACY_FMT_OPTS, stdout, fmt, ptr::null_mut(), va)
}

unsafe extern "win64" fn fwprintf_impl(args: *const u64) -> i32 {
    let stream = ptr::read_unaligned(args) as usize as *mut c_void;
    let fmt = ptr::read_unaligned(args.add(1)) as usize as *const u16;
    let va = args.add(2) as *const u8;
    __stdio_common_vfwprintf(LEGACY_FMT_OPTS, stream, fmt, ptr::null_mut(), va)
}

unsafe extern "win64" fn swprintf_impl(args: *const u64) -> i32 {
    let buf = ptr::read_unaligned(args) as usize as *mut u16;
    let fmt = ptr::read_unaligned(args.add(1)) as usize as *const u16;
    let va = args.add(2) as *const u8;
    __stdio_common_vswprintf(LEGACY_FMT_OPTS, buf, usize::MAX, fmt, ptr::null_mut(), va)
}

unsafe extern "win64" fn snwprintf_impl(args: *const u64) -> i32 {
    let buf = ptr::read_unaligned(args) as usize as *mut u16;
    let count = ptr::read_unaligned(args.add(1)) as usize;
    let fmt = ptr::read_unaligned(args.add(2)) as usize as *const u16;
    let va = args.add(3) as *const u8;
    __stdio_common_vswprintf(LEGACY_FMT_OPTS, buf, count, fmt, ptr::null_mut(), va)
}

unsafe extern "win64" fn sscanf_impl(args: *const u64) -> i32 {
    let buf = ptr::read_unaligned(args) as usize as *const u8;
    let fmt = ptr::read_unaligned(args.add(1)) as usize as *const u8;
    let va = args.add(2) as *const u8;
    __stdio_common_vsscanf(0, buf, usize::MAX, fmt, ptr::null_mut(), va)
}

unsafe extern "win64" fn scanf_impl(args: *const u64) -> i32 {
    let fmt = ptr::read_unaligned(args) as usize as *const u8;
    let va = args.add(1) as *const u8;
    let stdin = crate::ucrt::stdio::__acrt_iob_func(0).cast();
    __stdio_common_vfscanf(0, stdin, fmt, ptr::null_mut(), va)
}

unsafe extern "win64" fn fscanf_impl(args: *const u64) -> i32 {
    let stream = ptr::read_unaligned(args) as usize as *mut c_void;
    let fmt = ptr::read_unaligned(args.add(1)) as usize as *const u8;
    let va = args.add(2) as *const u8;
    __stdio_common_vfscanf(0, stream.cast(), fmt, ptr::null_mut(), va)
}

unsafe extern "win64" fn swscanf_impl(args: *const u64) -> i32 {
    let buf = ptr::read_unaligned(args) as usize as *const u16;
    let fmt = ptr::read_unaligned(args.add(1)) as usize as *const u16;
    let va = args.add(2) as *const u8;
    __stdio_common_vswscanf(0, buf, usize::MAX, fmt, ptr::null_mut(), va)
}

win64_varargs_thunk!(printf => printf_impl);
win64_varargs_thunk!(fprintf => fprintf_impl);
win64_varargs_thunk!(sprintf => sprintf_impl);
win64_varargs_thunk!(_snprintf => snprintf_impl);
win64_varargs_thunk!(wprintf => wprintf_impl);
win64_varargs_thunk!(fwprintf => fwprintf_impl);
win64_varargs_thunk!(swprintf => swprintf_impl);
win64_varargs_thunk!(_snwprintf => snwprintf_impl);
win64_varargs_thunk!(sscanf => sscanf_impl);
win64_varargs_thunk!(scanf => scanf_impl);
win64_varargs_thunk!(fscanf => fscanf_impl);
win64_varargs_thunk!(swscanf => swscanf_impl);

// ---------------------------------------------------------------------------
// Shared `pub(crate)` non-variadic `v*printf` / `v*scanf` wrappers
// ---------------------------------------------------------------------------

pub(crate) unsafe extern "win64" fn crt_vprintf(fmt: *const u8, va: *const u8) -> i32 {
    let stdout = crate::ucrt::stdio::__acrt_iob_func(1).cast();
    __stdio_common_vfprintf(LEGACY_FMT_OPTS, stdout, fmt, ptr::null_mut(), va)
}

pub(crate) unsafe extern "win64" fn crt_vsprintf(buf: *mut u8, fmt: *const u8, va: *const u8) -> i32 {
    __stdio_common_vsprintf(LEGACY_FMT_OPTS, buf, usize::MAX, fmt, ptr::null_mut(), va)
}

pub(crate) unsafe extern "win64" fn crt_vwprintf(fmt: *const u16, va: *const u8) -> i32 {
    let stdout = crate::ucrt::stdio::__acrt_iob_func(1).cast();
    __stdio_common_vfwprintf(LEGACY_FMT_OPTS, stdout, fmt, ptr::null_mut(), va)
}

pub(crate) unsafe extern "win64" fn crt_vfwprintf(
    stream: *mut c_void,
    fmt: *const u16,
    va: *const u8,
) -> i32 {
    __stdio_common_vfwprintf(LEGACY_FMT_OPTS, stream, fmt, ptr::null_mut(), va)
}

pub(crate) unsafe extern "win64" fn crt_vswprintf(
    buf: *mut u16,
    fmt: *const u16,
    va: *const u8,
) -> i32 {
    __stdio_common_vswprintf(LEGACY_FMT_OPTS, buf, usize::MAX, fmt, ptr::null_mut(), va)
}

pub(crate) unsafe extern "win64" fn crt_vsnwprintf(
    buf: *mut u16,
    count: usize,
    fmt: *const u16,
    va: *const u8,
) -> i32 {
    __stdio_common_vswprintf(LEGACY_FMT_OPTS, buf, count, fmt, ptr::null_mut(), va)
}

pub(crate) unsafe extern "win64" fn crt_vsscanf(
    buf: *const u8,
    fmt: *const u8,
    va: *const u8,
) -> i32 {
    __stdio_common_vsscanf(0, buf, usize::MAX, fmt, ptr::null_mut(), va)
}

pub(crate) unsafe extern "win64" fn crt_vswscanf(
    buf: *const u16,
    fmt: *const u16,
    va: *const u8,
) -> i32 {
    __stdio_common_vswscanf(0, buf, usize::MAX, fmt, ptr::null_mut(), va)
}

// ---------------------------------------------------------------------------
// Legacy math (`_cabs`, `_ecvt`, `_fcvt`, `_gcvt`, Bessel `_j*`/`_y*`)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Complex64 {
    pub x: f64,
    pub y: f64,
}

pub(crate) unsafe extern "win64" fn crt_cabs(z: *const Complex64) -> f64 {
    if z.is_null() {
        return 0.0;
    }
    let c = ptr::read_unaligned(z);
    c.x.hypot(c.y)
}
crate::win64_bridge!(fn crt_cabs(*const Complex64) -> f64);

pub(crate) unsafe extern "win64" fn crt_j0(x: f64) -> f64 {
    host_libm::j0(x)
}
crate::win64_bridge!(fn crt_j0(f64) -> f64);

pub(crate) unsafe extern "win64" fn crt_j1(x: f64) -> f64 {
    host_libm::j1(x)
}
crate::win64_bridge!(fn crt_j1(f64) -> f64);

pub(crate) unsafe extern "win64" fn crt_jn(n: i32, x: f64) -> f64 {
    host_libm::jn(n, x)
}
crate::win64_bridge!(fn crt_jn(i32, f64) -> f64);

pub(crate) unsafe extern "win64" fn crt_y0(x: f64) -> f64 {
    host_libm::y0(x)
}
crate::win64_bridge!(fn crt_y0(f64) -> f64);

pub(crate) unsafe extern "win64" fn crt_y1(x: f64) -> f64 {
    host_libm::y1(x)
}
crate::win64_bridge!(fn crt_y1(f64) -> f64);

pub(crate) unsafe extern "win64" fn crt_yn(n: i32, x: f64) -> f64 {
    host_libm::yn(n, x)
}
crate::win64_bridge!(fn crt_yn(i32, f64) -> f64);

thread_local! {
    static CVT_BUF: std::cell::RefCell<[u8; 384]> = const { std::cell::RefCell::new([0u8; 384]) };
}

fn format_ecvt_digits(value: f64, ndigits: i32) -> (Vec<u8>, i32, i32) {
    let sign = i32::from(value.is_sign_negative() && value != 0.0);
    let abs = value.abs();
    let count = ndigits.clamp(0, 340) as usize;
    if count == 0 {
        return (vec![0], 0, sign);
    }
    if abs == 0.0 {
        let mut out = vec![b'0'; count];
        out.push(0);
        return (out, 0, sign);
    }
    let formatted = format!("{:.*}", count.saturating_sub(1), abs);
    let exp_formatted = format!("{:.*e}", count.saturating_sub(1), abs);
    let _ = formatted;
    if let Some((mant, exp_str)) = exp_formatted.split_once('e') {
        let exp: i32 = exp_str.parse().unwrap_or(0);
        let mut digits: Vec<u8> = mant.bytes().filter(|b| b.is_ascii_digit()).collect();
        while digits.len() < count {
            digits.push(b'0');
        }
        digits.truncate(count);
        digits.push(0);
        (digits, exp + 1, sign)
    } else {
        let mut out = vec![b'0'; count];
        out.push(0);
        (out, 0, sign)
    }
}

pub(crate) unsafe extern "win64" fn crt_ecvt(
    value: f64,
    ndigits: i32,
    decpt: *mut i32,
    sign: *mut i32,
) -> *mut u8 {
    let (digits, dp, sg) = format_ecvt_digits(value, ndigits);
    if !decpt.is_null() {
        ptr::write_unaligned(decpt, dp);
    }
    if !sign.is_null() {
        ptr::write_unaligned(sign, sg);
    }
    CVT_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        let n = digits.len().min(buf.len());
        buf[..n].copy_from_slice(&digits[..n]);
        let last = buf.len() - 1;
        buf[last] = 0;
        buf.as_mut_ptr()
    })
}
crate::win64_bridge!(fn crt_ecvt(f64, i32, *mut i32, *mut i32) -> *mut u8);

pub(crate) unsafe extern "win64" fn crt_fcvt(
    value: f64,
    ndigits: i32,
    decpt: *mut i32,
    sign: *mut i32,
) -> *mut u8 {
    let sg = i32::from(value.is_sign_negative() && value != 0.0);
    let abs = value.abs();
    let frac = ndigits.clamp(0, 300) as usize;
    let formatted = format!("{:.*}", frac, abs);
    let dp = match formatted.find('.') {
        Some(pos) => {
            if abs < 1.0 && abs > 0.0 {
                let first_nz = formatted[pos + 1..].find(|c| c != '0');
                match first_nz {
                    Some(k) => -(k as i32),
                    None => 0,
                }
            } else {
                pos as i32
            }
        }
        None => formatted.len() as i32,
    };
    let mut digits: Vec<u8> = formatted
        .bytes()
        .filter(|b| b.is_ascii_digit())
        .skip_while(|&b| abs < 1.0 && abs > 0.0 && b == b'0')
        .collect();
    if digits.is_empty() && frac > 0 {
        digits.resize(frac, b'0');
    }
    digits.push(0);
    if !decpt.is_null() {
        ptr::write_unaligned(decpt, if abs == 0.0 { 0 } else { dp });
    }
    if !sign.is_null() {
        ptr::write_unaligned(sign, sg);
    }
    CVT_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        let n = digits.len().min(buf.len());
        buf[..n].copy_from_slice(&digits[..n]);
        let last = buf.len() - 1;
        buf[last] = 0;
        buf.as_mut_ptr()
    })
}
crate::win64_bridge!(fn crt_fcvt(f64, i32, *mut i32, *mut i32) -> *mut u8);

pub(crate) unsafe extern "win64" fn crt_gcvt(value: f64, ndigits: i32, buf: *mut u8) -> *mut u8 {
    if buf.is_null() {
        return ptr::null_mut();
    }
    let prec = ndigits.clamp(1, 30) as usize;
    let s = format!("{:.*}", prec, value);
    let trimmed = if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    };
    let bytes = trimmed.as_bytes();
    ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
    ptr::write_unaligned(buf.add(bytes.len()), 0);
    buf
}
crate::win64_bridge!(fn crt_gcvt(f64, i32, *mut u8) -> *mut u8);

// ---------------------------------------------------------------------------
// Legacy startup, time, C++ operator new/delete, search, file, and mbs helpers
// ---------------------------------------------------------------------------

unsafe extern "win64" fn crt_get_main_args(
    argc: *mut i32,
    argv: *mut *mut *mut u8,
    envp: *mut *mut *mut u8,
    _expand_wildcards: i32,
) {
    let p_argc = crate::ucrt::runtime::__p___argc();
    let p_argv = crate::ucrt::runtime::__p___argv();
    let p_env = crate::ucrt::runtime::__p__environ();
    if !argc.is_null() && !p_argc.is_null() {
        ptr::write_unaligned(argc, ptr::read_unaligned(p_argc));
    }
    if !argv.is_null() && !p_argv.is_null() {
        ptr::write_unaligned(argv, ptr::read_unaligned(p_argv) as *mut *mut u8);
    }
    if !envp.is_null() && !p_env.is_null() {
        ptr::write_unaligned(envp, ptr::read_unaligned(p_env) as *mut *mut u8);
    }
}

unsafe extern "win64" fn crt_op_new(size: usize) -> *mut c_void {
    crate::ucrt::heap::malloc(size.max(1))
}

unsafe extern "win64" fn crt_op_delete(p: *mut c_void) {
    crate::ucrt::heap::free(p);
}

unsafe extern "win64" fn crt_set_new_handler(h: usize) -> usize {
    NEW_HANDLER.swap(h, Ordering::AcqRel)
}

pub(crate) unsafe extern "win64" fn crt_ctime(t: *const i64) -> *mut u8 {
    let tm = crate::ucrt::time::_localtime64(t);
    if tm.is_null() {
        ptr::null_mut()
    } else {
        crate::ucrt::time::asctime(tm)
    }
}

pub(crate) unsafe extern "win64" fn crt_strdate(buf: *mut u8) -> *mut u8 {
    if buf.is_null() {
        return ptr::null_mut();
    }
    let now = crate::ucrt::time::_time64(ptr::null_mut());
    let tm_p = crate::ucrt::time::_localtime64(&now);
    let s = if tm_p.is_null() {
        "01/01/70\0".to_string()
    } else {
        let tm = ptr::read_unaligned(tm_p);
        format!("{:02}/{:02}/{:02}\0", tm.tm_mon + 1, tm.tm_mday, tm.tm_year % 100)
    };
    ptr::copy_nonoverlapping(s.as_ptr(), buf, s.len());
    buf
}

pub(crate) unsafe extern "win64" fn crt_strtime(buf: *mut u8) -> *mut u8 {
    if buf.is_null() {
        return ptr::null_mut();
    }
    let now = crate::ucrt::time::_time64(ptr::null_mut());
    let tm_p = crate::ucrt::time::_localtime64(&now);
    let s = if tm_p.is_null() {
        "00:00:00\0".to_string()
    } else {
        let tm = ptr::read_unaligned(tm_p);
        format!("{:02}:{:02}:{:02}\0", tm.tm_hour, tm.tm_min, tm.tm_sec)
    };
    ptr::copy_nonoverlapping(s.as_ptr(), buf, s.len());
    buf
}

pub(crate) unsafe extern "win64" fn crt_swab(src: *const u8, dst: *mut u8, n: i32) {
    if src.is_null() || dst.is_null() || n <= 1 {
        return;
    }
    let pairs = (n as usize) / 2;
    for i in 0..pairs {
        let a = ptr::read_unaligned(src.add(i * 2));
        let b = ptr::read_unaligned(src.add(i * 2 + 1));
        ptr::write_unaligned(dst.add(i * 2), b);
        ptr::write_unaligned(dst.add(i * 2 + 1), a);
    }
}

pub(crate) unsafe extern "win64" fn crt_lfind(
    key: *const c_void,
    base: *const c_void,
    num: *mut u32,
    width: u32,
    cmp: usize,
) -> *mut c_void {
    if key.is_null() || base.is_null() || num.is_null() || cmp == 0 {
        return ptr::null_mut();
    }
    let count = ptr::read_unaligned(num) as usize;
    let stride = width as usize;
    for i in 0..count {
        let elem = (base as *const u8).add(i * stride) as *mut c_void;
        let r = crate::call_guest8(cmp, key as u64, elem as u64, 0, 0, 0, 0, 0, 0) as i32;
        if r == 0 {
            return elem;
        }
    }
    ptr::null_mut()
}

pub(crate) unsafe extern "win64" fn crt_lsearch(
    key: *const c_void,
    base: *mut c_void,
    num: *mut u32,
    width: u32,
    cmp: usize,
) -> *mut c_void {
    let found = crt_lfind(key, base, num, width, cmp);
    if !found.is_null() {
        return found;
    }
    if key.is_null() || base.is_null() || num.is_null() {
        return ptr::null_mut();
    }
    let count = ptr::read_unaligned(num) as usize;
    let stride = width as usize;
    let dst = (base as *mut u8).add(count * stride);
    ptr::copy_nonoverlapping(key as *const u8, dst, stride);
    ptr::write_unaligned(num, (count + 1) as u32);
    dst.cast()
}

pub(crate) unsafe extern "win64" fn crt_beep(_freq: u32, dur_ms: u32) {
    if dur_ms > 0 {
        Sleep(dur_ms.min(50));
    }
}

pub(crate) unsafe extern "win64" fn crt_sleep(ms: u32) {
    Sleep(ms);
}

pub(crate) unsafe extern "win64" fn crt_getdrives() -> u32 {
    GetLogicalDrives()
}

pub(crate) unsafe extern "win64" fn crt_getdrive() -> i32 {
    let mut buf = [0u8; 260];
    let n = GetCurrentDirectoryA(buf.len() as u32, buf.as_mut_ptr());
    if n >= 2 && buf[1] == b':' {
        let ch = buf[0].to_ascii_uppercase();
        if ch.is_ascii_uppercase() {
            return (ch - b'A' + 1) as i32;
        }
    }
    3 // C:
}

pub(crate) unsafe extern "win64" fn crt_chdrive(drive: i32) -> i32 {
    if !(1..=26).contains(&drive) {
        return -1;
    }
    let path = [(b'A' + (drive - 1) as u8), b':', b'\\', 0];
    if SetCurrentDirectoryA(path.as_ptr()) != 0 {
        0
    } else {
        -1
    }
}

pub(crate) unsafe extern "win64" fn crt_getdcwd(_drive: i32, buf: *mut u8, maxlen: i32) -> *mut u8 {
    crate::ucrt::env::_getcwd(buf, maxlen)
}

#[repr(C)]
pub(crate) struct DiskFreeT {
    pub total_clusters: u32,
    pub avail_clusters: u32,
    pub sectors_per_cluster: u32,
    pub bytes_per_sector: u32,
}

pub(crate) unsafe extern "win64" fn crt_getdiskfree(_drive: u32, out: *mut DiskFreeT) -> u32 {
    if out.is_null() {
        return 87;
    }
    ptr::write_unaligned(
        out,
        DiskFreeT {
            total_clusters: 1_048_576,
            avail_clusters: 524_288,
            sectors_per_cluster: 8,
            bytes_per_sector: 512,
        },
    );
    0
}

pub(crate) unsafe extern "win64" fn crt_chmod(path: *const u8, _pmode: i32) -> i32 {
    if path.is_null() {
        return -1;
    }
    crate::ucrt::env::_access(path, 0)
}

pub(crate) unsafe extern "win64" fn crt_creat(path: *const u8, pmode: i32) -> i32 {
    // O_CREAT | O_TRUNC | O_RDWR = 0x0100 | 0x0200 | 0x0002
    crate::ucrt::stdio::_open(path, 0x0302, pmode)
}

pub(crate) unsafe extern "win64" fn crt_umask(pmode: i32) -> i32 {
    UMASK_VAL.swap(pmode & 0o600, Ordering::AcqRel)
}

pub(crate) unsafe extern "win64" fn crt_utime(_path: *const u8, _times: *const c_void) -> i32 {
    0
}

pub(crate) unsafe extern "win64" fn crt_futime(_fd: i32, _times: *const c_void) -> i32 {
    0
}

pub(crate) unsafe extern "win64" fn crt_locking(_fd: i32, _mode: i32, _nbytes: i32) -> i32 {
    0
}

pub(crate) unsafe extern "win64" fn crt_mktemp(template: *mut u8) -> *mut u8 {
    static COUNTER: AtomicI32 = AtomicI32::new(1);
    if template.is_null() {
        return ptr::null_mut();
    }
    let len = crate::ucrt::string::strlen(template);
    if len < 6 {
        return ptr::null_mut();
    }
    let tail = template.add(len - 6);
    for i in 0..6 {
        if ptr::read_unaligned(tail.add(i)) != b'X' {
            return ptr::null_mut();
        }
    }
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed) % 1_000_000;
    let digits = format!("{:06}", seq);
    ptr::copy_nonoverlapping(digits.as_ptr(), tail, 6);
    template
}

pub(crate) unsafe extern "win64" fn crt_tmpnam(buf: *mut u8) -> *mut u8 {
    static SEQ: AtomicI32 = AtomicI32::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let name = format!("\\t{:06}.tmp\0", n);
    if !buf.is_null() {
        ptr::copy_nonoverlapping(name.as_ptr(), buf, name.len());
        return buf;
    }
    CVT_BUF.with(|cell| {
        let mut b = cell.borrow_mut();
        b[..name.len()].copy_from_slice(name.as_bytes());
        b.as_mut_ptr()
    })
}

pub(crate) unsafe extern "win64" fn crt_tempnam(dir: *const u8, prefix: *const u8) -> *mut u8 {
    static SEQ: AtomicI32 = AtomicI32::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir_s = if dir.is_null() {
        "C:\\Windows\\Temp".to_string()
    } else {
        let len = crate::ucrt::string::strlen(dir);
        let mut v = vec![0u8; len];
        ptr::copy_nonoverlapping(dir, v.as_mut_ptr(), len);
        String::from_utf8_lossy(&v).into_owned()
    };
    let pfx_s = if prefix.is_null() {
        "tmp".to_string()
    } else {
        let len = crate::ucrt::string::strlen(prefix);
        let mut v = vec![0u8; len];
        ptr::copy_nonoverlapping(prefix, v.as_mut_ptr(), len);
        String::from_utf8_lossy(&v).into_owned()
    };
    let full = format!("{}\\{}{:06}.tmp\0", dir_s.trim_end_matches(['\\', '/']), pfx_s, n);
    let mem = crate::ucrt::heap::malloc(full.len()) as *mut u8;
    if !mem.is_null() {
        ptr::copy_nonoverlapping(full.as_ptr(), mem, full.len());
    }
    mem
}

pub(crate) unsafe extern "win64" fn crt_rmtmp() -> i32 {
    0
}

pub(crate) unsafe extern "win64" fn crt_getw(stream: *mut c_void) -> i32 {
    let mut v: i32 = 0;
    if crate::ucrt::stdio::fread(&mut v as *mut i32 as *mut c_void, 4, 1, stream.cast()) == 1 {
        v
    } else {
        -1
    }
}

pub(crate) unsafe extern "win64" fn crt_putw(val: i32, stream: *mut c_void) -> i32 {
    if crate::ucrt::stdio::fwrite(&val as *const i32 as *const c_void, 4, 1, stream.cast()) == 1 {
        val
    } else {
        -1
    }
}

pub(crate) unsafe extern "win64" fn crt_fgetchar() -> i32 {
    crate::ucrt::stdio::getchar()
}

pub(crate) unsafe extern "win64" fn crt_fputchar(c: i32) -> i32 {
    crate::ucrt::stdio::putchar(c)
}

pub(crate) unsafe extern "win64" fn crt_fgetwchar() -> u16 {
    let stdin = crate::ucrt::stdio::__acrt_iob_func(0);
    crate::ucrt::stdio::fgetwc(stdin) as u16
}

pub(crate) unsafe extern "win64" fn crt_fputwchar(c: u16) -> u16 {
    let stdout = crate::ucrt::stdio::__acrt_iob_func(1);
    crate::ucrt::stdio::fputwc(c, stdout) as u16
}

pub(crate) unsafe extern "win64" fn crt_gets(buf: *mut u8) -> *mut u8 {
    if buf.is_null() {
        return ptr::null_mut();
    }
    let stdin = crate::ucrt::stdio::__acrt_iob_func(0);
    let r = crate::ucrt::stdio::fgets(buf, 4096, stdin);
    if r.is_null() {
        return ptr::null_mut();
    }
    let len = crate::ucrt::string::strlen(buf);
    if len > 0 && ptr::read_unaligned(buf.add(len - 1)) == b'\n' {
        ptr::write_unaligned(buf.add(len - 1), 0);
    }
    buf
}

pub(crate) unsafe extern "win64" fn crt_filbuf(stream: *mut c_void) -> i32 {
    crate::ucrt::stdio::fgetc(stream.cast())
}

pub(crate) unsafe extern "win64" fn crt_flsbuf(ch: i32, stream: *mut c_void) -> i32 {
    crate::ucrt::stdio::fputc(ch, stream.cast())
}

pub(crate) unsafe extern "win64" fn crt_putch(c: i32) -> i32 {
    crate::ucrt::stdio::putchar(c)
}

pub(crate) unsafe extern "win64" fn crt_getche() -> i32 {
    crate::ucrt::runtime::_getch()
}

pub(crate) unsafe extern "win64" fn crt_ungetch(c: i32) -> i32 {
    c
}

pub(crate) unsafe extern "win64" fn crt_is_wctype(wc: u16, desc: u16) -> i32 {
    crate::ucrt::string::iswctype(wc, desc)
}

pub(crate) unsafe extern "win64" fn crt_isleadbyte(_c: i32) -> i32 {
    0
}

pub(crate) unsafe extern "win64" fn crt_matherr(_ex: *mut c_void) -> i32 {
    0
}

pub(crate) unsafe extern "win64" fn crt_heapset(_fill: u32) -> i32 {
    -2 // _HEAPOK
}

pub(crate) unsafe extern "win64" fn crt_seterrormode(_mode: i32) {}

pub(crate) unsafe extern "win64" fn crt_loaddll(name: *const u8) -> isize {
    LoadLibraryA(name) as isize
}

pub(crate) unsafe extern "win64" fn crt_unloaddll(h: isize) -> i32 {
    if FreeLibrary(h as *mut c_void) != 0 {
        0
    } else {
        -1
    }
}

pub(crate) unsafe extern "win64" fn crt_getdllprocaddr(
    h: isize,
    name: *const u8,
    ordinal: isize,
) -> *mut c_void {
    let target = if !name.is_null() { name } else { ordinal as usize as *const u8 };
    GetProcAddress(h as *mut c_void, target) as *mut c_void
}

pub(crate) unsafe extern "win64" fn crt_searchenv(
    filename: *const u8,
    _varname: *const u8,
    pathname: *mut u8,
) {
    if pathname.is_null() {
        return;
    }
    if !filename.is_null() && crate::ucrt::env::_access(filename, 0) == 0 {
        let _ = crate::ucrt::env::_fullpath(pathname, filename, 260);
    } else {
        ptr::write_unaligned(pathname, 0);
    }
}

#[repr(C)]
pub(crate) struct FindData32A {
    pub attrib: u32,
    pub time_create: i32,
    pub time_access: i32,
    pub time_write: i32,
    pub size: u32,
    pub name: [u8; 260],
}

unsafe fn fill_finddata32(win_data: &[u8; 320], out: *mut FindData32A) {
    let attrib = u32::from_le_bytes([win_data[0], win_data[1], win_data[2], win_data[3]]);
    let size = u32::from_le_bytes([win_data[32], win_data[33], win_data[34], win_data[35]]);
    let mut name = [0u8; 260];
    name.copy_from_slice(&win_data[44..304]);
    ptr::write_unaligned(
        out,
        FindData32A {
            attrib,
            time_create: 0,
            time_access: 0,
            time_write: 0,
            size,
            name,
        },
    );
}

pub(crate) unsafe extern "win64" fn crt_findfirst(
    filespec: *const u8,
    out: *mut FindData32A,
) -> isize {
    if filespec.is_null() || out.is_null() {
        return -1;
    }
    let mut wdata = [0u8; 320];
    let h = FindFirstFileA(filespec, wdata.as_mut_ptr());
    if h == INVALID_HANDLE_VALUE {
        return -1;
    }
    fill_finddata32(&wdata, out);
    h as isize
}

pub(crate) unsafe extern "win64" fn crt_findnext(handle: isize, out: *mut FindData32A) -> i32 {
    if handle == -1 || out.is_null() {
        return -1;
    }
    let mut wdata = [0u8; 320];
    if FindNextFileA(handle as *mut c_void, wdata.as_mut_ptr()) == 0 {
        return -1;
    }
    fill_finddata32(&wdata, out);
    0
}

pub(crate) unsafe extern "win64" fn crt_findclose(handle: isize) -> i32 {
    if handle == -1 {
        return -1;
    }
    if FindClose(handle as *mut c_void) != 0 {
        0
    } else {
        -1
    }
}

pub(crate) unsafe extern "win64" fn crt_strdec(start: *const u8, current: *const u8) -> *mut u8 {
    if start.is_null() || current.is_null() || (current as usize) <= (start as usize) {
        ptr::null_mut()
    } else {
        current.sub(1) as *mut u8
    }
}

pub(crate) unsafe extern "win64" fn crt_strinc(current: *const u8) -> *mut u8 {
    if current.is_null() {
        ptr::null_mut()
    } else {
        current.add(1) as *mut u8
    }
}

pub(crate) unsafe extern "win64" fn crt_strninc(current: *const u8, count: usize) -> *mut u8 {
    if current.is_null() {
        return ptr::null_mut();
    }
    let mut p = current;
    for _ in 0..count {
        if ptr::read_unaligned(p) == 0 {
            break;
        }
        p = p.add(1);
    }
    p as *mut u8
}

pub(crate) unsafe extern "win64" fn crt_strncnt(s: *const u8, max_n: usize) -> usize {
    if s.is_null() {
        return 0;
    }
    let mut i = 0;
    while i < max_n && ptr::read_unaligned(s.add(i)) != 0 {
        i += 1;
    }
    i
}

pub(crate) unsafe extern "win64" fn crt_strnextc(s: *const u8) -> u32 {
    if s.is_null() {
        0
    } else {
        ptr::read_unaligned(s) as u32
    }
}

pub(crate) unsafe extern "win64" fn crt_strspnp(s: *const u8, charset: *const u8) -> *mut u8 {
    if s.is_null() || charset.is_null() {
        return ptr::null_mut();
    }
    let off = crate::ucrt::string::strspn(s, charset);
    let p = s.add(off);
    if ptr::read_unaligned(p) == 0 {
        ptr::null_mut()
    } else {
        p as *mut u8
    }
}

pub(crate) unsafe extern "win64" fn crt_strerror_msg(prefix: *const u8) -> *mut u8 {
    let err = ptr::read_unaligned(crate::ucrt::errno::_errno());
    let emsg = crate::ucrt::errno::strerror(err);
    let mut out = String::new();
    if !prefix.is_null() && ptr::read_unaligned(prefix) != 0 {
        let len = crate::ucrt::string::strlen(prefix);
        let mut v = vec![0u8; len];
        ptr::copy_nonoverlapping(prefix, v.as_mut_ptr(), len);
        out.push_str(&String::from_utf8_lossy(&v));
        out.push_str(": ");
    }
    if !emsg.is_null() {
        let len = crate::ucrt::string::strlen(emsg);
        let mut v = vec![0u8; len];
        ptr::copy_nonoverlapping(emsg, v.as_mut_ptr(), len);
        out.push_str(&String::from_utf8_lossy(&v));
    }
    out.push('\n');
    out.push('\0');
    CVT_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        let n = out.len().min(buf.len());
        buf[..n].copy_from_slice(&out.as_bytes()[..n]);
        let last = buf.len() - 1;
        buf[last] = 0;
        buf.as_mut_ptr()
    })
}

// Single-byte locale multibyte (`_mbs*` / `_ismb*`) helpers
pub(crate) unsafe extern "win64" fn crt_mbclen(s: *const u8) -> usize {
    if s.is_null() || ptr::read_unaligned(s) == 0 { 0 } else { 1 }
}

pub(crate) unsafe extern "win64" fn crt_mbccpy(dst: *mut u8, src: *const u8) {
    if !dst.is_null() && !src.is_null() {
        ptr::write_unaligned(dst, ptr::read_unaligned(src));
    }
}

pub(crate) unsafe extern "win64" fn crt_mbbtype(_c: u8, _ctype: i32) -> i32 {
    0 // _MBC_SINGLE
}

pub(crate) unsafe extern "win64" fn crt_mbsbtype(_s: *const u8, _n: usize) -> i32 {
    0
}

pub(crate) unsafe extern "win64" fn crt_mbsnbcnt(s: *const u8, n: usize) -> usize {
    crt_strncnt(s, n)
}

pub(crate) unsafe extern "win64" fn crt_mbsnccnt(s: *const u8, n: usize) -> usize {
    crt_strncnt(s, n)
}

pub(crate) unsafe extern "win64" fn crt_mbsnbcpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    crate::ucrt::string::strncpy(dst, src, n)
}

pub(crate) unsafe extern "win64" fn crt_mbsnbcat(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    crate::ucrt::string::strncat(dst, src, n)
}

pub(crate) unsafe extern "win64" fn crt_mbsnbcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    crate::ucrt::string::strncmp(a, b, n)
}

pub(crate) unsafe extern "win64" fn crt_mbsnbicmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    crate::ucrt::string::_strnicmp(a, b, n)
}

pub(crate) unsafe extern "win64" fn crt_mbsnbset(s: *mut u8, ch: u32, n: usize) -> *mut u8 {
    crate::ucrt::string::_strnset(s, ch as i32, n)
}

pub(crate) unsafe extern "win64" fn crt_ismbc_false(_c: u32) -> i32 {
    0
}

pub(crate) unsafe extern "win64" fn crt_ismbs_false(_s: *const u8, _cur: *const u8) -> i32 {
    0
}

pub(crate) unsafe extern "win64" fn crt_mbc_identity(c: u32) -> u32 {
    c
}

pub(crate) unsafe extern "win64" fn crt_cwait(_term: *mut i32, _pid: isize, _action: i32) -> isize {
    -1
}

pub(crate) unsafe extern "win64" fn crt_spawn_nosup(
    _mode: i32,
    _cmd: *const u8,
    _argv: *const *const u8,
    _envp: *const *const u8,
) -> isize {
    ptr::write_unaligned(crate::ucrt::errno::_errno(), 12); // ENOMEM / unsupported
    -1
}

pub(crate) unsafe extern "win64" fn crt_exec_nosup(
    _cmd: *const u8,
    _argv: *const *const u8,
    _envp: *const *const u8,
) -> isize {
    ptr::write_unaligned(crate::ucrt::errno::_errno(), 12);
    -1
}

// ---------------------------------------------------------------------------
// Export table (all non-varargs exports; 12 varargs exports come from `build.rs`)
// ---------------------------------------------------------------------------

pub static EXTRA_EXPORTS: &[Export] = &[
    // 280 direct forwards to `ucrt`, `msvcrt`, and `vcruntime140`
    Export { name: "_XcptFilter", ptr: Ptr(crate::ucrt::runtime::_XcptFilter as *const ()) },
    Export { name: "__dllonexit", ptr: Ptr(crate::msvcrt::__dllonexit as *const ()) },
    Export { name: "__doserrno", ptr: Ptr(crate::ucrt::errno::__doserrno as *const ()) },
    Export { name: "__fpecode", ptr: Ptr(crate::ucrt::runtime::__fpecode as *const ()) },
    Export { name: "__isascii", ptr: Ptr(crate::ucrt::string::__isascii as *const ()) },
    Export { name: "__iscsym", ptr: Ptr(crate::ucrt::string::__iscsym as *const ()) },
    Export { name: "__iscsymf", ptr: Ptr(crate::ucrt::string::__iscsymf as *const ()) },
    Export { name: "__pxcptinfoptrs", ptr: Ptr(crate::ucrt::runtime::__pxcptinfoptrs as *const ()) },
    Export { name: "__threadhandle", ptr: Ptr(crate::ucrt::runtime::__threadhandle as *const ()) },
    Export { name: "__threadid", ptr: Ptr(crate::ucrt::runtime::__threadid as *const ()) },
    Export { name: "__toascii", ptr: Ptr(crate::ucrt::string::__toascii as *const ()) },
    Export { name: "_access", ptr: Ptr(crate::ucrt::env::_access as *const ()) },
    Export { name: "_amsg_exit", ptr: Ptr(crate::msvcrt::_amsg_exit as *const ()) },
    Export { name: "_assert", ptr: Ptr(crate::ucrt::runtime::_assert as *const ()) },
    Export { name: "_beginthread", ptr: Ptr(crate::ucrt::runtime::_beginthread as *const ()) },
    Export { name: "_c_exit", ptr: Ptr(crate::ucrt::runtime::_c_exit as *const ()) },
    Export { name: "_cexit", ptr: Ptr(crate::ucrt::runtime::_cexit as *const ()) },
    Export { name: "_chdir", ptr: Ptr(crate::ucrt::env::_chdir as *const ()) },
    Export { name: "_chgsign", ptr: Ptr(crate::ucrt::math::_chgsign as *const ()) },
    Export { name: "_chsize", ptr: Ptr(crate::ucrt::stdio::_chsize as *const ()) },
    Export { name: "_clearfp", ptr: Ptr(crate::ucrt::runtime::_clearfp as *const ()) },
    Export { name: "_close", ptr: Ptr(crate::ucrt::stdio::_close as *const ()) },
    Export { name: "_commit", ptr: Ptr(crate::ucrt::stdio::_commit as *const ()) },
    Export { name: "_control87", ptr: Ptr(crate::ucrt::runtime::_control87 as *const ()) },
    Export { name: "_controlfp", ptr: Ptr(crate::ucrt::runtime::_controlfp as *const ()) },
    Export { name: "_copysign", ptr: Ptr(crate::ucrt::math::_copysign as *const ()) },
    Export { name: "_cputs", ptr: Ptr(crate::ucrt::runtime::_cputs as *const ()) },
    Export { name: "_dup", ptr: Ptr(crate::ucrt::stdio::_dup as *const ()) },
    Export { name: "_dup2", ptr: Ptr(crate::ucrt::stdio::_dup2 as *const ()) },
    Export { name: "_endthread", ptr: Ptr(crate::ucrt::runtime::_endthread as *const ()) },
    Export { name: "_eof", ptr: Ptr(crate::ucrt::stdio::_eof as *const ()) },
    Export { name: "_errno", ptr: Ptr(crate::ucrt::errno::_errno as *const ()) },
    Export { name: "_exit", ptr: Ptr(crate::ucrt::runtime::_exit as *const ()) },
    Export { name: "_expand", ptr: Ptr(crate::ucrt::heap::_expand as *const ()) },
    Export { name: "_fcloseall", ptr: Ptr(crate::ucrt::stdio::_fcloseall as *const ()) },
    Export { name: "_fdopen", ptr: Ptr(crate::ucrt::stdio::_fdopen as *const ()) },
    Export { name: "_filelength", ptr: Ptr(crate::ucrt::stdio::_filelength as *const ()) },
    Export { name: "_fileno", ptr: Ptr(crate::ucrt::stdio::_fileno as *const ()) },
    Export { name: "_finite", ptr: Ptr(crate::ucrt::math::_finite as *const ()) },
    Export { name: "_flushall", ptr: Ptr(crate::ucrt::stdio::_flushall as *const ()) },
    Export { name: "_fpclass", ptr: Ptr(crate::ucrt::math::_fpclass as *const ()) },
    Export { name: "_fpreset", ptr: Ptr(crate::ucrt::runtime::_fpreset as *const ()) },
    Export { name: "_fsopen", ptr: Ptr(crate::ucrt::stdio::_fsopen as *const ()) },
    Export { name: "_fullpath", ptr: Ptr(crate::ucrt::env::_fullpath as *const ()) },
    Export { name: "_get_osfhandle", ptr: Ptr(crate::ucrt::stdio::_get_osfhandle as *const ()) },
    Export { name: "_getch", ptr: Ptr(crate::ucrt::runtime::_getch as *const ()) },
    Export { name: "_getcwd", ptr: Ptr(crate::ucrt::env::_getcwd as *const ()) },
    Export { name: "_getpid", ptr: Ptr(crate::ucrt::runtime::_getpid as *const ()) },
    Export { name: "_heapchk", ptr: Ptr(crate::ucrt::heap::_heapchk as *const ()) },
    Export { name: "_heapmin", ptr: Ptr(crate::ucrt::heap::_heapmin as *const ()) },
    Export { name: "_heapwalk", ptr: Ptr(crate::ucrt::heap::_heapwalk as *const ()) },
    Export { name: "_hypot", ptr: Ptr(crate::ucrt::math::_hypot as *const ()) },
    Export { name: "_initterm", ptr: Ptr(crate::ucrt::runtime::_initterm as *const ()) },
    Export { name: "_isatty", ptr: Ptr(crate::ucrt::stdio::_isatty as *const ()) },
    Export { name: "_isctype", ptr: Ptr(crate::ucrt::string::_isctype as *const ()) },
    Export { name: "_isnan", ptr: Ptr(crate::ucrt::math::_isnan as *const ()) },
    Export { name: "_itoa", ptr: Ptr(crate::ucrt::convert::_itoa as *const ()) },
    Export { name: "_itow", ptr: Ptr(crate::ucrt::convert::_itow as *const ()) },
    Export { name: "_kbhit", ptr: Ptr(crate::ucrt::runtime::_kbhit as *const ()) },
    Export { name: "_logb", ptr: Ptr(crate::ucrt::math::_logb as *const ()) },
    Export { name: "_lrotl", ptr: Ptr(crate::ucrt::convert::_lrotl as *const ()) },
    Export { name: "_lrotr", ptr: Ptr(crate::ucrt::convert::_lrotr as *const ()) },
    Export { name: "_lseek", ptr: Ptr(crate::ucrt::stdio::_lseek as *const ()) },
    Export { name: "_ltoa", ptr: Ptr(crate::ucrt::convert::_ltoa as *const ()) },
    Export { name: "_ltow", ptr: Ptr(crate::ucrt::convert::_ltow as *const ()) },
    Export { name: "_makepath", ptr: Ptr(crate::ucrt::env::_makepath as *const ()) },
    Export { name: "_mbscmp", ptr: Ptr(crate::ucrt::string::_mbscmp as *const ()) },
    Export { name: "_mbstrlen", ptr: Ptr(crate::ucrt::string::_mbstrlen as *const ()) },
    Export { name: "_memccpy", ptr: Ptr(crate::ucrt::string::_memccpy as *const ()) },
    Export { name: "_memicmp", ptr: Ptr(crate::ucrt::string::_memicmp as *const ()) },
    Export { name: "_mkdir", ptr: Ptr(crate::ucrt::env::_mkdir as *const ()) },
    Export { name: "_msize", ptr: Ptr(crate::ucrt::heap::_msize as *const ()) },
    Export { name: "_onexit", ptr: Ptr(crate::msvcrt::_onexit as *const ()) },
    Export { name: "_open", ptr: Ptr(crate::ucrt::stdio::_open as *const ()) },
    Export { name: "_open_osfhandle", ptr: Ptr(crate::ucrt::stdio::_open_osfhandle as *const ()) },
    Export { name: "_pclose", ptr: Ptr(crate::ucrt::stdio::_pclose as *const ()) },
    Export { name: "_pipe", ptr: Ptr(crate::ucrt::stdio::_pipe as *const ()) },
    Export { name: "_popen", ptr: Ptr(crate::ucrt::stdio::_popen as *const ()) },
    Export { name: "_purecall", ptr: Ptr(crate::misc::vcruntime140::_purecall as *const ()) },
    Export { name: "_putenv", ptr: Ptr(crate::ucrt::env::_putenv as *const ()) },
    Export { name: "_read", ptr: Ptr(crate::ucrt::stdio::_read as *const ()) },
    Export { name: "_rmdir", ptr: Ptr(crate::ucrt::env::_rmdir as *const ()) },
    Export { name: "_rotl", ptr: Ptr(crate::ucrt::convert::_rotl as *const ()) },
    Export { name: "_rotr", ptr: Ptr(crate::ucrt::convert::_rotr as *const ()) },
    Export { name: "_scalb", ptr: Ptr(crate::ucrt::math::_scalb as *const ()) },
    Export { name: "_setmode", ptr: Ptr(crate::ucrt::stdio::_setmode as *const ()) },
    Export { name: "_sopen", ptr: Ptr(crate::ucrt::stdio::_sopen as *const ()) },
    Export { name: "_splitpath", ptr: Ptr(crate::ucrt::env::_splitpath as *const ()) },
    Export { name: "_statusfp", ptr: Ptr(crate::ucrt::runtime::_statusfp as *const ()) },
    Export { name: "_strcmpi", ptr: Ptr(crate::ucrt::string::_strcmpi as *const ()) },
    Export { name: "_strdup", ptr: Ptr(crate::ucrt::string::_strdup as *const ()) },
    Export { name: "_stricmp", ptr: Ptr(crate::ucrt::string::_stricmp as *const ()) },
    Export { name: "_stricoll", ptr: Ptr(crate::ucrt::string::_stricoll as *const ()) },
    Export { name: "_strlwr", ptr: Ptr(crate::ucrt::string::_strlwr as *const ()) },
    Export { name: "_strnicmp", ptr: Ptr(crate::ucrt::string::_strnicmp as *const ()) },
    Export { name: "_strnset", ptr: Ptr(crate::ucrt::string::_strnset as *const ()) },
    Export { name: "_strrev", ptr: Ptr(crate::ucrt::string::_strrev as *const ()) },
    Export { name: "_strset", ptr: Ptr(crate::ucrt::string::_strset as *const ()) },
    Export { name: "_strupr", ptr: Ptr(crate::ucrt::string::_strupr as *const ()) },
    Export { name: "_tell", ptr: Ptr(crate::ucrt::stdio::_tell as *const ()) },
    Export { name: "_tolower", ptr: Ptr(crate::ucrt::string::_tolower as *const ()) },
    Export { name: "_toupper", ptr: Ptr(crate::ucrt::string::_toupper as *const ()) },
    Export { name: "_tzset", ptr: Ptr(crate::ucrt::time::_tzset as *const ()) },
    Export { name: "_ultoa", ptr: Ptr(crate::ucrt::convert::_ultoa as *const ()) },
    Export { name: "_unlink", ptr: Ptr(crate::ucrt::env::_unlink as *const ()) },
    Export { name: "_vsnprintf", ptr: Ptr(crate::msvcrt::_vsnprintf as *const ()) },
    Export { name: "_wcsdup", ptr: Ptr(crate::ucrt::string::_wcsdup as *const ()) },
    Export { name: "_wcsicmp", ptr: Ptr(crate::ucrt::string::_wcsicmp as *const ()) },
    Export { name: "_wcsicoll", ptr: Ptr(crate::ucrt::string::_wcsicoll as *const ()) },
    Export { name: "_wcslwr", ptr: Ptr(crate::ucrt::string::_wcslwr as *const ()) },
    Export { name: "_wcsnicmp", ptr: Ptr(crate::ucrt::string::_wcsnicmp as *const ()) },
    Export { name: "_wcsnset", ptr: Ptr(crate::ucrt::string::_wcsnset as *const ()) },
    Export { name: "_wcsrev", ptr: Ptr(crate::ucrt::string::_wcsrev as *const ()) },
    Export { name: "_wcsset", ptr: Ptr(crate::ucrt::string::_wcsset as *const ()) },
    Export { name: "_wcsupr", ptr: Ptr(crate::ucrt::string::_wcsupr as *const ()) },
    Export { name: "_write", ptr: Ptr(crate::ucrt::stdio::_write as *const ()) },
    Export { name: "_wtoi", ptr: Ptr(crate::ucrt::convert::_wtoi as *const ()) },
    Export { name: "_wtol", ptr: Ptr(crate::ucrt::convert::_wtol as *const ()) },
    Export { name: "abort", ptr: Ptr(crate::ucrt::runtime::abort as *const ()) },
    Export { name: "abs", ptr: Ptr(crate::ucrt::convert::abs as *const ()) },
    Export { name: "acos", ptr: Ptr(crate::ucrt::math::acos as *const ()) },
    Export { name: "asctime", ptr: Ptr(crate::ucrt::time::asctime as *const ()) },
    Export { name: "asin", ptr: Ptr(crate::ucrt::math::asin as *const ()) },
    Export { name: "atan", ptr: Ptr(crate::ucrt::math::atan as *const ()) },
    Export { name: "atan2", ptr: Ptr(crate::ucrt::math::atan2 as *const ()) },
    Export { name: "atexit", ptr: Ptr(crate::ucrt::runtime::atexit as *const ()) },
    Export { name: "atof", ptr: Ptr(crate::ucrt::convert::atof as *const ()) },
    Export { name: "atoi", ptr: Ptr(crate::ucrt::convert::atoi as *const ()) },
    Export { name: "atol", ptr: Ptr(crate::ucrt::convert::atol as *const ()) },
    Export { name: "bsearch", ptr: Ptr(crate::ucrt::convert::bsearch as *const ()) },
    Export { name: "calloc", ptr: Ptr(crate::ucrt::heap::calloc as *const ()) },
    Export { name: "ceil", ptr: Ptr(crate::ucrt::math::ceil as *const ()) },
    Export { name: "clearerr", ptr: Ptr(crate::ucrt::stdio::clearerr as *const ()) },
    Export { name: "clock", ptr: Ptr(crate::ucrt::time::clock as *const ()) },
    Export { name: "cos", ptr: Ptr(crate::ucrt::math::cos as *const ()) },
    Export { name: "cosh", ptr: Ptr(crate::ucrt::math::cosh as *const ()) },
    Export { name: "div", ptr: Ptr(crate::ucrt::convert::div as *const ()) },
    Export { name: "exit", ptr: Ptr(crate::ucrt::runtime::exit as *const ()) },
    Export { name: "exp", ptr: Ptr(crate::ucrt::math::exp as *const ()) },
    Export { name: "fabs", ptr: Ptr(crate::ucrt::math::fabs as *const ()) },
    Export { name: "fclose", ptr: Ptr(crate::ucrt::stdio::fclose as *const ()) },
    Export { name: "feof", ptr: Ptr(crate::ucrt::stdio::feof as *const ()) },
    Export { name: "ferror", ptr: Ptr(crate::ucrt::stdio::ferror as *const ()) },
    Export { name: "fflush", ptr: Ptr(crate::ucrt::stdio::fflush as *const ()) },
    Export { name: "fgetc", ptr: Ptr(crate::ucrt::stdio::fgetc as *const ()) },
    Export { name: "fgetpos", ptr: Ptr(crate::ucrt::stdio::fgetpos as *const ()) },
    Export { name: "fgets", ptr: Ptr(crate::ucrt::stdio::fgets as *const ()) },
    Export { name: "fgetwc", ptr: Ptr(crate::ucrt::stdio::fgetwc as *const ()) },
    Export { name: "floor", ptr: Ptr(crate::ucrt::math::floor as *const ()) },
    Export { name: "fmod", ptr: Ptr(crate::ucrt::math::fmod as *const ()) },
    Export { name: "fopen", ptr: Ptr(crate::ucrt::stdio::fopen as *const ()) },
    Export { name: "fputc", ptr: Ptr(crate::ucrt::stdio::fputc as *const ()) },
    Export { name: "fputs", ptr: Ptr(crate::ucrt::stdio::fputs as *const ()) },
    Export { name: "fputwc", ptr: Ptr(crate::ucrt::stdio::fputwc as *const ()) },
    Export { name: "fread", ptr: Ptr(crate::ucrt::stdio::fread as *const ()) },
    Export { name: "free", ptr: Ptr(crate::ucrt::heap::free as *const ()) },
    Export { name: "freopen", ptr: Ptr(crate::ucrt::stdio::freopen as *const ()) },
    Export { name: "frexp", ptr: Ptr(crate::ucrt::math::frexp as *const ()) },
    Export { name: "fseek", ptr: Ptr(crate::ucrt::stdio::fseek as *const ()) },
    Export { name: "fsetpos", ptr: Ptr(crate::ucrt::stdio::fsetpos as *const ()) },
    Export { name: "ftell", ptr: Ptr(crate::ucrt::stdio::ftell as *const ()) },
    Export { name: "fwrite", ptr: Ptr(crate::ucrt::stdio::fwrite as *const ()) },
    Export { name: "getc", ptr: Ptr(crate::ucrt::stdio::getc as *const ()) },
    Export { name: "getchar", ptr: Ptr(crate::ucrt::stdio::getchar as *const ()) },
    Export { name: "getenv", ptr: Ptr(crate::ucrt::env::getenv as *const ()) },
    Export { name: "isalnum", ptr: Ptr(crate::ucrt::string::isalnum as *const ()) },
    Export { name: "isalpha", ptr: Ptr(crate::ucrt::string::isalpha as *const ()) },
    Export { name: "iscntrl", ptr: Ptr(crate::ucrt::string::iscntrl as *const ()) },
    Export { name: "isdigit", ptr: Ptr(crate::ucrt::string::isdigit as *const ()) },
    Export { name: "isgraph", ptr: Ptr(crate::ucrt::string::isgraph as *const ()) },
    Export { name: "islower", ptr: Ptr(crate::ucrt::string::islower as *const ()) },
    Export { name: "isprint", ptr: Ptr(crate::ucrt::string::isprint as *const ()) },
    Export { name: "ispunct", ptr: Ptr(crate::ucrt::string::ispunct as *const ()) },
    Export { name: "isspace", ptr: Ptr(crate::ucrt::string::isspace as *const ()) },
    Export { name: "isupper", ptr: Ptr(crate::ucrt::string::isupper as *const ()) },
    Export { name: "iswalnum", ptr: Ptr(crate::ucrt::string::iswalnum as *const ()) },
    Export { name: "iswalpha", ptr: Ptr(crate::ucrt::string::iswalpha as *const ()) },
    Export { name: "iswascii", ptr: Ptr(crate::ucrt::string::iswascii as *const ()) },
    Export { name: "iswcntrl", ptr: Ptr(crate::ucrt::string::iswcntrl as *const ()) },
    Export { name: "iswctype", ptr: Ptr(crate::ucrt::string::iswctype as *const ()) },
    Export { name: "iswdigit", ptr: Ptr(crate::ucrt::string::iswdigit as *const ()) },
    Export { name: "iswgraph", ptr: Ptr(crate::ucrt::string::iswgraph as *const ()) },
    Export { name: "iswlower", ptr: Ptr(crate::ucrt::string::iswlower as *const ()) },
    Export { name: "iswprint", ptr: Ptr(crate::ucrt::string::iswprint as *const ()) },
    Export { name: "iswpunct", ptr: Ptr(crate::ucrt::string::iswpunct as *const ()) },
    Export { name: "iswspace", ptr: Ptr(crate::ucrt::string::iswspace as *const ()) },
    Export { name: "iswupper", ptr: Ptr(crate::ucrt::string::iswupper as *const ()) },
    Export { name: "iswxdigit", ptr: Ptr(crate::ucrt::string::iswxdigit as *const ()) },
    Export { name: "isxdigit", ptr: Ptr(crate::ucrt::string::isxdigit as *const ()) },
    Export { name: "labs", ptr: Ptr(crate::ucrt::convert::labs as *const ()) },
    Export { name: "ldexp", ptr: Ptr(crate::ucrt::math::ldexp as *const ()) },
    Export { name: "ldiv", ptr: Ptr(crate::ucrt::convert::ldiv as *const ()) },
    Export { name: "localeconv", ptr: Ptr(crate::ucrt::locale::localeconv as *const ()) },
    Export { name: "log", ptr: Ptr(crate::ucrt::math::log as *const ()) },
    Export { name: "log10", ptr: Ptr(crate::ucrt::math::log10 as *const ()) },
    Export { name: "longjmp", ptr: Ptr(crate::misc::vcruntime140::longjmp as *const ()) },
    Export { name: "malloc", ptr: Ptr(crate::ucrt::heap::malloc as *const ()) },
    Export { name: "mblen", ptr: Ptr(crate::ucrt::convert::mblen as *const ()) },
    Export { name: "mbstowcs", ptr: Ptr(crate::ucrt::convert::mbstowcs as *const ()) },
    Export { name: "mbtowc", ptr: Ptr(crate::ucrt::convert::mbtowc as *const ()) },
    Export { name: "memchr", ptr: Ptr(crate::ucrt::string::memchr as *const ()) },
    Export { name: "memcmp", ptr: Ptr(crate::ucrt::string::memcmp as *const ()) },
    Export { name: "memcpy", ptr: Ptr(crate::ucrt::string::memcpy as *const ()) },
    Export { name: "memmove", ptr: Ptr(crate::ucrt::string::memmove as *const ()) },
    Export { name: "memset", ptr: Ptr(crate::ucrt::string::memset as *const ()) },
    Export { name: "modf", ptr: Ptr(crate::ucrt::math::modf as *const ()) },
    Export { name: "perror", ptr: Ptr(crate::ucrt::stdio::perror as *const ()) },
    Export { name: "pow", ptr: Ptr(crate::ucrt::math::pow as *const ()) },
    Export { name: "putc", ptr: Ptr(crate::ucrt::stdio::putc as *const ()) },
    Export { name: "putchar", ptr: Ptr(crate::ucrt::stdio::putchar as *const ()) },
    Export { name: "puts", ptr: Ptr(crate::ucrt::stdio::puts as *const ()) },
    Export { name: "qsort", ptr: Ptr(crate::ucrt::convert::qsort as *const ()) },
    Export { name: "raise", ptr: Ptr(crate::ucrt::runtime::raise as *const ()) },
    Export { name: "rand", ptr: Ptr(crate::ucrt::convert::rand as *const ()) },
    Export { name: "realloc", ptr: Ptr(crate::ucrt::heap::realloc as *const ()) },
    Export { name: "remove", ptr: Ptr(crate::ucrt::env::remove as *const ()) },
    Export { name: "rename", ptr: Ptr(crate::ucrt::env::rename as *const ()) },
    Export { name: "rewind", ptr: Ptr(crate::ucrt::stdio::rewind as *const ()) },
    Export { name: "setbuf", ptr: Ptr(crate::ucrt::stdio::setbuf as *const ()) },
    Export { name: "setlocale", ptr: Ptr(crate::ucrt::locale::setlocale as *const ()) },
    Export { name: "setvbuf", ptr: Ptr(crate::ucrt::stdio::setvbuf as *const ()) },
    Export { name: "signal", ptr: Ptr(crate::ucrt::runtime::signal as *const ()) },
    Export { name: "sin", ptr: Ptr(crate::ucrt::math::sin as *const ()) },
    Export { name: "sinh", ptr: Ptr(crate::ucrt::math::sinh as *const ()) },
    Export { name: "sqrt", ptr: Ptr(crate::ucrt::math::sqrt as *const ()) },
    Export { name: "srand", ptr: Ptr(crate::ucrt::convert::srand as *const ()) },
    Export { name: "strcat", ptr: Ptr(crate::ucrt::string::strcat as *const ()) },
    Export { name: "strchr", ptr: Ptr(crate::ucrt::string::strchr as *const ()) },
    Export { name: "strcmp", ptr: Ptr(crate::ucrt::string::strcmp as *const ()) },
    Export { name: "strcoll", ptr: Ptr(crate::ucrt::string::strcoll as *const ()) },
    Export { name: "strcpy", ptr: Ptr(crate::ucrt::string::strcpy as *const ()) },
    Export { name: "strcspn", ptr: Ptr(crate::ucrt::string::strcspn as *const ()) },
    Export { name: "strerror", ptr: Ptr(crate::ucrt::errno::strerror as *const ()) },
    Export { name: "strftime", ptr: Ptr(crate::ucrt::time::strftime as *const ()) },
    Export { name: "strlen", ptr: Ptr(crate::ucrt::string::strlen as *const ()) },
    Export { name: "strncat", ptr: Ptr(crate::ucrt::string::strncat as *const ()) },
    Export { name: "strncmp", ptr: Ptr(crate::ucrt::string::strncmp as *const ()) },
    Export { name: "strncpy", ptr: Ptr(crate::ucrt::string::strncpy as *const ()) },
    Export { name: "strpbrk", ptr: Ptr(crate::ucrt::string::strpbrk as *const ()) },
    Export { name: "strrchr", ptr: Ptr(crate::ucrt::string::strrchr as *const ()) },
    Export { name: "strspn", ptr: Ptr(crate::ucrt::string::strspn as *const ()) },
    Export { name: "strstr", ptr: Ptr(crate::ucrt::string::strstr as *const ()) },
    Export { name: "strtod", ptr: Ptr(crate::ucrt::convert::strtod as *const ()) },
    Export { name: "strtok", ptr: Ptr(crate::ucrt::string::strtok as *const ()) },
    Export { name: "strtol", ptr: Ptr(crate::ucrt::convert::strtol as *const ()) },
    Export { name: "strtoul", ptr: Ptr(crate::ucrt::convert::strtoul as *const ()) },
    Export { name: "strxfrm", ptr: Ptr(crate::ucrt::string::strxfrm as *const ()) },
    Export { name: "system", ptr: Ptr(crate::ucrt::runtime::system as *const ()) },
    Export { name: "tan", ptr: Ptr(crate::ucrt::math::tan as *const ()) },
    Export { name: "tanh", ptr: Ptr(crate::ucrt::math::tanh as *const ()) },
    Export { name: "tmpfile", ptr: Ptr(crate::ucrt::stdio::tmpfile as *const ()) },
    Export { name: "tolower", ptr: Ptr(crate::ucrt::string::tolower as *const ()) },
    Export { name: "toupper", ptr: Ptr(crate::ucrt::string::toupper as *const ()) },
    Export { name: "towlower", ptr: Ptr(crate::ucrt::string::towlower as *const ()) },
    Export { name: "towupper", ptr: Ptr(crate::ucrt::string::towupper as *const ()) },
    Export { name: "ungetc", ptr: Ptr(crate::ucrt::stdio::ungetc as *const ()) },
    Export { name: "ungetwc", ptr: Ptr(crate::ucrt::stdio::ungetwc as *const ()) },
    Export { name: "vfprintf", ptr: Ptr(crate::msvcrt::vfprintf as *const ()) },
    Export { name: "wcscat", ptr: Ptr(crate::ucrt::string::wcscat as *const ()) },
    Export { name: "wcschr", ptr: Ptr(crate::ucrt::string::wcschr as *const ()) },
    Export { name: "wcscmp", ptr: Ptr(crate::ucrt::string::wcscmp as *const ()) },
    Export { name: "wcscoll", ptr: Ptr(crate::ucrt::string::wcscoll as *const ()) },
    Export { name: "wcscpy", ptr: Ptr(crate::ucrt::string::wcscpy as *const ()) },
    Export { name: "wcscspn", ptr: Ptr(crate::ucrt::string::wcscspn as *const ()) },
    Export { name: "wcsftime", ptr: Ptr(crate::ucrt::time::wcsftime as *const ()) },
    Export { name: "wcslen", ptr: Ptr(crate::ucrt::string::wcslen as *const ()) },
    Export { name: "wcsncat", ptr: Ptr(crate::ucrt::string::wcsncat as *const ()) },
    Export { name: "wcsncmp", ptr: Ptr(crate::ucrt::string::wcsncmp as *const ()) },
    Export { name: "wcsncpy", ptr: Ptr(crate::ucrt::string::wcsncpy as *const ()) },
    Export { name: "wcspbrk", ptr: Ptr(crate::ucrt::string::wcspbrk as *const ()) },
    Export { name: "wcsrchr", ptr: Ptr(crate::ucrt::string::wcsrchr as *const ()) },
    Export { name: "wcsspn", ptr: Ptr(crate::ucrt::string::wcsspn as *const ()) },
    Export { name: "wcsstr", ptr: Ptr(crate::ucrt::string::wcsstr as *const ()) },
    Export { name: "wcstod", ptr: Ptr(crate::ucrt::convert::wcstod as *const ()) },
    Export { name: "wcstok", ptr: Ptr(crate::ucrt::string::wcstok as *const ()) },
    Export { name: "wcstol", ptr: Ptr(crate::ucrt::convert::wcstol as *const ()) },
    Export { name: "wcstombs", ptr: Ptr(crate::ucrt::convert::wcstombs as *const ()) },
    Export { name: "wcstoul", ptr: Ptr(crate::ucrt::convert::wcstoul as *const ()) },
    Export { name: "wcsxfrm", ptr: Ptr(crate::ucrt::string::wcsxfrm as *const ()) },
    Export { name: "wctomb", ptr: Ptr(crate::ucrt::convert::wctomb as *const ()) },

    // Legacy `*_dll` data exports
    Export { name: "_HUGE_dll", ptr: Ptr(&HUGE_DLL as *const f64 as *const ()) },
    Export { name: "__argc_dll", ptr: Ptr(&ARGC_DLL as *const AtomicI32 as *const ()) },
    Export { name: "__argv_dll", ptr: Ptr(&ARGV_DLL as *const _ as *const ()) },
    Export { name: "__mb_cur_max_dll", ptr: Ptr(&MB_CUR_MAX_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_acmdln_dll", ptr: Ptr(&ACMDLINE_DLL as *const _ as *const ()) },
    Export { name: "_aexit_rtn_dll", ptr: Ptr(&AEXIT_RTN_DLL as *const AtomicUsize as *const ()) },
    Export { name: "_basemajor_dll", ptr: Ptr(&BASEMAJOR_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_baseminor_dll", ptr: Ptr(&BASEMINOR_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_baseversion_dll", ptr: Ptr(&BASEVERSION_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_commode_dll", ptr: Ptr(&COMMODE_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_cpumode_dll", ptr: Ptr(&CPUMODE_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_ctype", ptr: Ptr(CTYPE_TBL.as_ptr() as *const ()) },
    Export { name: "_daylight_dll", ptr: Ptr(&DAYLIGHT_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_environ_dll", ptr: Ptr(&ENVIRON_DLL as *const _ as *const ()) },
    Export { name: "_fmode_dll", ptr: Ptr(&FMODE_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_iob", ptr: Ptr(&IOB_LEGACY as *const _ as *const ()) },
    Export { name: "_mbctype", ptr: Ptr(MBCTYPE_TBL.as_ptr() as *const ()) },
    Export { name: "_osmajor_dll", ptr: Ptr(&OSMAJOR_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_osminor_dll", ptr: Ptr(&OSMINOR_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_osmode_dll", ptr: Ptr(&OSMODE_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_osver_dll", ptr: Ptr(&OSVER_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_osversion_dll", ptr: Ptr(&OSVERSION_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_pctype_dll", ptr: Ptr(&PCTYPE_PTR as *const _ as *const ()) },
    Export { name: "_pgmptr_dll", ptr: Ptr(&PGMPTR_DLL as *const _ as *const ()) },
    Export { name: "_sys_errlist", ptr: Ptr(&SYS_ERRLIST_43 as *const _ as *const ()) },
    Export { name: "_sys_nerr_dll", ptr: Ptr(&SYS_NERR_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_timezone_dll", ptr: Ptr(&TIMEZONE_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_tzname", ptr: Ptr(&TZNAME_DLL as *const _ as *const ()) },
    Export { name: "_winmajor_dll", ptr: Ptr(&WINMAJOR_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_winminor_dll", ptr: Ptr(&WINMINOR_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_winver_dll", ptr: Ptr(&WINVER_DLL as *const AtomicI32 as *const ()) },

    // Legacy `crtdll`-specific functions, bridged float helpers, and time/stdio/mbs exports
    Export { name: "??2@YAPAXI@Z", ptr: Ptr(crt_op_new as *const ()) },
    Export { name: "??3@YAXPAX@Z", ptr: Ptr(crt_op_delete as *const ()) },
    Export { name: "?_set_new_handler@@YAP6AHI@ZP6AHI@Z@Z", ptr: Ptr(crt_set_new_handler as *const ()) },
    Export { name: "__GetMainArgs", ptr: Ptr(crt_get_main_args as *const ()) },
    Export { name: "_setjmp", ptr: Ptr(crate::misc::vcruntime140::__intrinsic_setjmp as *const ()) },
    Export { name: "vprintf", ptr: Ptr(crt_vprintf as *const ()) },
    Export { name: "vsprintf", ptr: Ptr(crt_vsprintf as *const ()) },
    Export { name: "vwprintf", ptr: Ptr(crt_vwprintf as *const ()) },
    Export { name: "vfwprintf", ptr: Ptr(crt_vfwprintf as *const ()) },
    Export { name: "vswprintf", ptr: Ptr(crt_vswprintf as *const ()) },
    Export { name: "_vsnwprintf", ptr: Ptr(crt_vsnwprintf as *const ()) },
    Export { name: "_cabs", ptr: Ptr(crate::bridge_entry!(crt_cabs)) },
    Export { name: "_ecvt", ptr: Ptr(crate::bridge_entry!(crt_ecvt)) },
    Export { name: "_fcvt", ptr: Ptr(crate::bridge_entry!(crt_fcvt)) },
    Export { name: "_gcvt", ptr: Ptr(crate::bridge_entry!(crt_gcvt)) },
    Export { name: "_j0", ptr: Ptr(crate::bridge_entry!(crt_j0)) },
    Export { name: "_j1", ptr: Ptr(crate::bridge_entry!(crt_j1)) },
    Export { name: "_jn", ptr: Ptr(crate::bridge_entry!(crt_jn)) },
    Export { name: "_y0", ptr: Ptr(crate::bridge_entry!(crt_y0)) },
    Export { name: "_y1", ptr: Ptr(crate::bridge_entry!(crt_y1)) },
    Export { name: "_yn", ptr: Ptr(crate::bridge_entry!(crt_yn)) },
    Export { name: "_nextafter", ptr: Ptr(crate::ucrt::math::nextafter as *const ()) },
    Export { name: "time", ptr: Ptr(crate::ucrt::time::_time64 as *const ()) },
    Export { name: "ctime", ptr: Ptr(crt_ctime as *const ()) },
    Export { name: "difftime", ptr: Ptr(crate::ucrt::time::_difftime64 as *const ()) },
    Export { name: "gmtime", ptr: Ptr(crate::ucrt::time::_gmtime64 as *const ()) },
    Export { name: "localtime", ptr: Ptr(crate::ucrt::time::_localtime64 as *const ()) },
    Export { name: "mktime", ptr: Ptr(crate::ucrt::time::_mktime64 as *const ()) },
    Export { name: "_ftime", ptr: Ptr(crate::ucrt::time::_ftime64 as *const ()) },
    Export { name: "_stat", ptr: Ptr(crate::ucrt::env::_stat64i32 as *const ()) },
    Export { name: "_fstat", ptr: Ptr(crate::ucrt::env::_fstat64i32 as *const ()) },
    Export { name: "_utime", ptr: Ptr(crt_utime as *const ()) },
    Export { name: "_futime", ptr: Ptr(crt_futime as *const ()) },
    Export { name: "_strdate", ptr: Ptr(crt_strdate as *const ()) },
    Export { name: "_strtime", ptr: Ptr(crt_strtime as *const ()) },
    Export { name: "_strdec", ptr: Ptr(crt_strdec as *const ()) },
    Export { name: "_strinc", ptr: Ptr(crt_strinc as *const ()) },
    Export { name: "_strninc", ptr: Ptr(crt_strninc as *const ()) },
    Export { name: "_strncnt", ptr: Ptr(crt_strncnt as *const ()) },
    Export { name: "_strnextc", ptr: Ptr(crt_strnextc as *const ()) },
    Export { name: "_strspnp", ptr: Ptr(crt_strspnp as *const ()) },
    Export { name: "_strerror", ptr: Ptr(crt_strerror_msg as *const ()) },
    Export { name: "_swab", ptr: Ptr(crt_swab as *const ()) },
    Export { name: "_lfind", ptr: Ptr(crt_lfind as *const ()) },
    Export { name: "_lsearch", ptr: Ptr(crt_lsearch as *const ()) },
    Export { name: "_beep", ptr: Ptr(crt_beep as *const ()) },
    Export { name: "_sleep", ptr: Ptr(crt_sleep as *const ()) },
    Export { name: "_getdrives", ptr: Ptr(crt_getdrives as *const ()) },
    Export { name: "_getdrive", ptr: Ptr(crt_getdrive as *const ()) },
    Export { name: "_chdrive", ptr: Ptr(crt_chdrive as *const ()) },
    Export { name: "_getdcwd", ptr: Ptr(crt_getdcwd as *const ()) },
    Export { name: "_getdiskfree", ptr: Ptr(crt_getdiskfree as *const ()) },
    Export { name: "_chmod", ptr: Ptr(crt_chmod as *const ()) },
    Export { name: "_creat", ptr: Ptr(crt_creat as *const ()) },
    Export { name: "_umask", ptr: Ptr(crt_umask as *const ()) },
    Export { name: "_locking", ptr: Ptr(crt_locking as *const ()) },
    Export { name: "_mktemp", ptr: Ptr(crt_mktemp as *const ()) },
    Export { name: "tmpnam", ptr: Ptr(crt_tmpnam as *const ()) },
    Export { name: "_tempnam", ptr: Ptr(crt_tempnam as *const ()) },
    Export { name: "_rmtmp", ptr: Ptr(crt_rmtmp as *const ()) },
    Export { name: "_getw", ptr: Ptr(crt_getw as *const ()) },
    Export { name: "_putw", ptr: Ptr(crt_putw as *const ()) },
    Export { name: "_fgetchar", ptr: Ptr(crt_fgetchar as *const ()) },
    Export { name: "_fputchar", ptr: Ptr(crt_fputchar as *const ()) },
    Export { name: "_fgetwchar", ptr: Ptr(crt_fgetwchar as *const ()) },
    Export { name: "_fputwchar", ptr: Ptr(crt_fputwchar as *const ()) },
    Export { name: "gets", ptr: Ptr(crt_gets as *const ()) },
    Export { name: "_filbuf", ptr: Ptr(crt_filbuf as *const ()) },
    Export { name: "_flsbuf", ptr: Ptr(crt_flsbuf as *const ()) },
    Export { name: "_putch", ptr: Ptr(crt_putch as *const ()) },
    Export { name: "_getche", ptr: Ptr(crt_getche as *const ()) },
    Export { name: "_ungetch", ptr: Ptr(crt_ungetch as *const ()) },
    Export { name: "is_wctype", ptr: Ptr(crt_is_wctype as *const ()) },
    Export { name: "isleadbyte", ptr: Ptr(crt_isleadbyte as *const ()) },
    Export { name: "_matherr", ptr: Ptr(crt_matherr as *const ()) },
    Export { name: "_heapset", ptr: Ptr(crt_heapset as *const ()) },
    Export { name: "_seterrormode", ptr: Ptr(crt_seterrormode as *const ()) },
    Export { name: "_loaddll", ptr: Ptr(crt_loaddll as *const ()) },
    Export { name: "_unloaddll", ptr: Ptr(crt_unloaddll as *const ()) },
    Export { name: "_getdllprocaddr", ptr: Ptr(crt_getdllprocaddr as *const ()) },
    Export { name: "_searchenv", ptr: Ptr(crt_searchenv as *const ()) },
    Export { name: "_findfirst", ptr: Ptr(crt_findfirst as *const ()) },
    Export { name: "_findnext", ptr: Ptr(crt_findnext as *const ()) },
    Export { name: "_findclose", ptr: Ptr(crt_findclose as *const ()) },
    Export { name: "_cwait", ptr: Ptr(crt_cwait as *const ()) },
    Export { name: "_spawnv", ptr: Ptr(crt_spawn_nosup as *const ()) },
    Export { name: "_spawnve", ptr: Ptr(crt_spawn_nosup as *const ()) },
    Export { name: "_spawnvp", ptr: Ptr(crt_spawn_nosup as *const ()) },
    Export { name: "_spawnvpe", ptr: Ptr(crt_spawn_nosup as *const ()) },
    Export { name: "_execv", ptr: Ptr(crt_exec_nosup as *const ()) },
    Export { name: "_execve", ptr: Ptr(crt_exec_nosup as *const ()) },
    Export { name: "_execvp", ptr: Ptr(crt_exec_nosup as *const ()) },
    Export { name: "_execvpe", ptr: Ptr(crt_exec_nosup as *const ()) },

    // Multibyte `_mbs*` / `_ismb*` helpers
    Export { name: "_mbclen", ptr: Ptr(crt_mbclen as *const ()) },
    Export { name: "_mbccpy", ptr: Ptr(crt_mbccpy as *const ()) },
    Export { name: "_mbbtype", ptr: Ptr(crt_mbbtype as *const ()) },
    Export { name: "_mbsbtype", ptr: Ptr(crt_mbsbtype as *const ()) },
    Export { name: "_mbscat", ptr: Ptr(crate::ucrt::string::strcat as *const ()) },
    Export { name: "_mbschr", ptr: Ptr(crate::ucrt::string::strchr as *const ()) },
    Export { name: "_mbscpy", ptr: Ptr(crate::ucrt::string::strcpy as *const ()) },
    Export { name: "_mbscspn", ptr: Ptr(crate::ucrt::string::strcspn as *const ()) },
    Export { name: "_mbsdec", ptr: Ptr(crt_strdec as *const ()) },
    Export { name: "_mbsdup", ptr: Ptr(crate::ucrt::string::_strdup as *const ()) },
    Export { name: "_mbsicmp", ptr: Ptr(crate::ucrt::string::_stricmp as *const ()) },
    Export { name: "_mbsinc", ptr: Ptr(crt_strinc as *const ()) },
    Export { name: "_mbslen", ptr: Ptr(crate::ucrt::string::strlen as *const ()) },
    Export { name: "_mbslwr", ptr: Ptr(crate::ucrt::string::_strlwr as *const ()) },
    Export { name: "_mbsnbcat", ptr: Ptr(crt_mbsnbcat as *const ()) },
    Export { name: "_mbsnbcmp", ptr: Ptr(crt_mbsnbcmp as *const ()) },
    Export { name: "_mbsnbcnt", ptr: Ptr(crt_mbsnbcnt as *const ()) },
    Export { name: "_mbsnbcpy", ptr: Ptr(crt_mbsnbcpy as *const ()) },
    Export { name: "_mbsnbicmp", ptr: Ptr(crt_mbsnbicmp as *const ()) },
    Export { name: "_mbsnbset", ptr: Ptr(crt_mbsnbset as *const ()) },
    Export { name: "_mbsncat", ptr: Ptr(crt_mbsnbcat as *const ()) },
    Export { name: "_mbsnccnt", ptr: Ptr(crt_mbsnccnt as *const ()) },
    Export { name: "_mbsncmp", ptr: Ptr(crt_mbsnbcmp as *const ()) },
    Export { name: "_mbsncpy", ptr: Ptr(crt_mbsnbcpy as *const ()) },
    Export { name: "_mbsnextc", ptr: Ptr(crt_strnextc as *const ()) },
    Export { name: "_mbsnicmp", ptr: Ptr(crt_mbsnbicmp as *const ()) },
    Export { name: "_mbsninc", ptr: Ptr(crt_strninc as *const ()) },
    Export { name: "_mbsnset", ptr: Ptr(crt_mbsnbset as *const ()) },
    Export { name: "_mbspbrk", ptr: Ptr(crate::ucrt::string::strpbrk as *const ()) },
    Export { name: "_mbsrchr", ptr: Ptr(crate::ucrt::string::strrchr as *const ()) },
    Export { name: "_mbsrev", ptr: Ptr(crate::ucrt::string::_strrev as *const ()) },
    Export { name: "_mbsset", ptr: Ptr(crate::ucrt::string::_strset as *const ()) },
    Export { name: "_mbsspn", ptr: Ptr(crate::ucrt::string::strspn as *const ()) },
    Export { name: "_mbsspnp", ptr: Ptr(crt_strspnp as *const ()) },
    Export { name: "_mbsstr", ptr: Ptr(crate::ucrt::string::strstr as *const ()) },
    Export { name: "_mbstok", ptr: Ptr(crate::ucrt::string::strtok as *const ()) },
    Export { name: "_mbsupr", ptr: Ptr(crate::ucrt::string::_strupr as *const ()) },
    Export { name: "_ismbbkana", ptr: Ptr(crt_ismbc_false as *const ()) },
    Export { name: "_ismbblead", ptr: Ptr(crt_ismbc_false as *const ()) },
    Export { name: "_ismbbtrail", ptr: Ptr(crt_ismbc_false as *const ()) },
    Export { name: "_ismbcalpha", ptr: Ptr(crate::ucrt::string::isalpha as *const ()) },
    Export { name: "_ismbcdigit", ptr: Ptr(crate::ucrt::string::isdigit as *const ()) },
    Export { name: "_ismbchira", ptr: Ptr(crt_ismbc_false as *const ()) },
    Export { name: "_ismbckata", ptr: Ptr(crt_ismbc_false as *const ()) },
    Export { name: "_ismbcl0", ptr: Ptr(crt_ismbc_false as *const ()) },
    Export { name: "_ismbcl1", ptr: Ptr(crt_ismbc_false as *const ()) },
    Export { name: "_ismbcl2", ptr: Ptr(crt_ismbc_false as *const ()) },
    Export { name: "_ismbclegal", ptr: Ptr(crate::ucrt::string::__isascii as *const ()) },
    Export { name: "_ismbclower", ptr: Ptr(crate::ucrt::string::islower as *const ()) },
    Export { name: "_ismbcprint", ptr: Ptr(crate::ucrt::string::isprint as *const ()) },
    Export { name: "_ismbcspace", ptr: Ptr(crate::ucrt::string::isspace as *const ()) },
    Export { name: "_ismbcsymbol", ptr: Ptr(crt_ismbc_false as *const ()) },
    Export { name: "_ismbcupper", ptr: Ptr(crate::ucrt::string::isupper as *const ()) },
    Export { name: "_ismbslead", ptr: Ptr(crt_ismbs_false as *const ()) },
    Export { name: "_ismbstrail", ptr: Ptr(crt_ismbs_false as *const ()) },
    Export { name: "_mbbtombc", ptr: Ptr(crt_mbc_identity as *const ()) },
    Export { name: "_mbcjistojms", ptr: Ptr(crt_mbc_identity as *const ()) },
    Export { name: "_mbcjmstojis", ptr: Ptr(crt_mbc_identity as *const ()) },
    Export { name: "_mbctohira", ptr: Ptr(crt_mbc_identity as *const ()) },
    Export { name: "_mbctokata", ptr: Ptr(crt_mbc_identity as *const ()) },
    Export { name: "_mbctolower", ptr: Ptr(crate::ucrt::string::tolower as *const ()) },
    Export { name: "_mbctombb", ptr: Ptr(crt_mbc_identity as *const ()) },
    Export { name: "_mbctoupper", ptr: Ptr(crate::ucrt::string::toupper as *const ()) },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_exports_unique_and_non_null() {
        let mut seen = std::collections::HashSet::new();
        for e in EXTRA_EXPORTS {
            assert!(seen.insert(e.name), "duplicate export: {}", e.name);
            assert!(!e.ptr.0.is_null(), "null export: {}", e.name);
        }
        assert!(EXTRA_EXPORTS.len() >= 450);
    }

    #[test]
    fn float_formatting_bessel_and_cabs() {
        unsafe {
            let z = Complex64 { x: 3.0, y: 4.0 };
            assert!((crt_cabs(&z) - 5.0).abs() < 1e-12);
            assert!((crt_j0(0.0) - 1.0).abs() < 1e-12);
            assert!((crt_j1(0.0)).abs() < 1e-12);
            assert!((crt_jn(0, 0.0) - 1.0).abs() < 1e-12);

            let mut dp = 0;
            let mut sg = 0;
            let p = crt_ecvt(-123.45, 5, &mut dp, &mut sg);
            let s = std::ffi::CStr::from_ptr(p.cast()).to_str().unwrap();
            assert_eq!(s, "12345");
            assert_eq!(dp, 3);
            assert_eq!(sg, 1);

            let mut gbuf = [0u8; 32];
            crt_gcvt(42.5, 4, gbuf.as_mut_ptr());
            assert_eq!(std::ffi::CStr::from_ptr(gbuf.as_ptr().cast()).to_str().unwrap(), "42.5");
        }
    }

    #[test]
    fn swab_mktemp_strdate_and_sprintf() {
        unsafe {
            let src = b"ABCD";
            let mut dst = [0u8; 4];
            crt_swab(src.as_ptr(), dst.as_mut_ptr(), 4);
            assert_eq!(&dst, b"BADC");

            let mut tmpl = *b"tmpXXXXXX\0";
            let res = crt_mktemp(tmpl.as_mut_ptr());
            assert_eq!(res, tmpl.as_mut_ptr());
            assert_ne!(&tmpl[3..9], b"XXXXXX");

            let mut dbuf = [0u8; 16];
            crt_strdate(dbuf.as_mut_ptr());
            assert_eq!(dbuf[2], b'/');
            assert_eq!(dbuf[5], b'/');

            let mut tbuf = [0u8; 16];
            crt_strtime(tbuf.as_mut_ptr());
            assert_eq!(tbuf[2], b':');
            assert_eq!(tbuf[5], b':');

            let mut out = [0u8; 64];
            let fmt = b"val=%d\0";
            let args: [u64; 3] = [out.as_mut_ptr() as u64, fmt.as_ptr() as u64, 77];
            let n = sprintf_impl(args.as_ptr());
            assert_eq!(n, 6);
            assert_eq!(&out[..6], b"val=77");

            // All 43 _sys_errlist entries must match ucrt::errno::MESSAGES
            let nerr = SYS_NERR_DLL.load(Ordering::Acquire) as usize;
            assert_eq!(nerr, SYS_ERRLIST_43.0.len());
            for (i, &p) in SYS_ERRLIST_43.0.iter().enumerate() {
                assert!(!p.is_null());
                let s = std::ffi::CStr::from_ptr(p.cast()).to_str().unwrap();
                assert_eq!(s, crate::ucrt::errno::MESSAGES[i]);
            }
        }
    }
}
