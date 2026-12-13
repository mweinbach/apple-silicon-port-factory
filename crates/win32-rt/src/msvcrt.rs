//! Legacy Win64 CRT entry points. Common functions with identical ABIs resolve
//! through the UCRT fallback in `crate::lookup`.
//!
//! DLL callback lists adapted from Wine 12.0-rc2, dlls/msvcrt/exit.c.
//! Copyright 2000 Jon Griffiths. LGPL-2.1-or-later.

use crate::ucrt::stdio::FILE;
use crate::ucrt::time::{calendar_exports, Tm};
use std::ffi::c_void;

pub static EXPORTS: &[crate::Export] = include!(concat!(env!("OUT_DIR"), "/msvcrt_exports.rs"));

/// `FILE* __iob_func(void)`: the stdin/stdout/stderr array (48-byte stride).
pub unsafe extern "win64" fn __iob_func() -> *mut FILE {
    crate::ucrt::stdio::iob_base()
}

// Guest callbacks are nullable addresses of translated code.
pub unsafe extern "win64" fn _onexit(func: usize) -> usize {
    if func == 0 || crate::ucrt::runtime::atexit(func) != 0 { 0 } else { func }
}

/// The DLL owns this array and drains it on detach. Process-wide registration
/// would leave callbacks pointing at unloaded code.
pub unsafe extern "win64" fn __dllonexit(
    func: usize,
    begin: *mut *mut usize,
    end: *mut *mut usize,
) -> usize {
    if begin.is_null() || end.is_null() || begin == end {
        return 0;
    }
    let first = begin.read_unaligned();
    let last = end.read_unaligned();
    if first.is_null() || last.is_null() {
        return 0;
    }
    let Some(bytes) = (last as usize).checked_sub(first as usize) else {
        return 0;
    };
    let stride = std::mem::size_of::<usize>();
    if bytes % stride != 0 || bytes / stride >= i32::MAX as usize {
        return 0;
    }
    if !crate::heap::size(first.cast()).is_some_and(|size| bytes <= size) {
        return 0;
    }
    let table = crate::ucrt::heap::realloc(first.cast(), bytes + stride).cast::<usize>();
    if table.is_null() {
        return 0;
    }
    let slot = table.add(bytes / stride);
    slot.write_unaligned(func);
    begin.write_unaligned(table);
    end.write_unaligned(slot.add(1));
    func
}

// Wine 12.0-rc2 dlls/msvcrt/wcs.c and include/msvcrt/corecrt_wstring.h:
// pre-UCRT wcstok uses thread state. R8 is not a caller-supplied context.
// @exports wcstok
pub use crate::ucrt::string::_wcstok as wcstok;

// Wine 12.0-rc2 dlls/msvcrt/msvcrt.spec. Win64 time_t is 64 bits,
// while unsuffixed stat variants still use a 32-bit file size.
// @exports _stat _wstat _fstat _stati64 _wstati64 _fstati64
pub use crate::ucrt::env::{
    _fstat64 as _fstati64, _fstat64i32 as _fstat, _stat64 as _stati64, _stat64i32 as _stat,
    _wstat64 as _wstati64, _wstat64i32 as _wstat,
};
// @exports _findfirst _findnext _findfirsti64 _findnexti64 _wfindfirst _wfindnext _wfindfirsti64 _wfindnexti64
pub use crate::ucrt::env::{
    _findfirst64 as _findfirsti64, _findfirst64i32 as _findfirst,
    _findnext64 as _findnexti64, _findnext64i32 as _findnext,
    _wfindfirst64 as _wfindfirsti64, _wfindfirst64i32 as _wfindfirst,
    _wfindnext64 as _wfindnexti64, _wfindnext64i32 as _wfindnext,
};
// @exports _utime _wutime _futime
pub use crate::ucrt::stdio::{_futime64 as _futime, _utime64 as _utime, _wutime64 as _wutime};
// @exports _ftime time difftime gmtime localtime mktime _mkgmtime
pub use crate::ucrt::time::{
    _difftime64 as difftime, _ftime64 as _ftime, _gmtime64 as gmtime,
    _localtime64 as localtime, _mkgmtime64 as _mkgmtime, _mktime64 as mktime, _time64 as time,
};

// Wine 12.0-rc2 dlls/msvcrt/time.c uses a zero-padded day in the
// pre-UCRT family. The calendar validation and TLS storage live in UCRT.
pub unsafe extern "win64" fn asctime(tm: *const Tm) -> *mut u8 {
    crate::ucrt::time::asctime_narrow(tm, true)
}

pub unsafe extern "win64" fn _wasctime(tm: *const Tm) -> *mut u16 {
    crate::ucrt::time::asctime_wide(tm, true)
}

pub unsafe extern "win64" fn asctime_s(out: *mut u8, size: usize, tm: *const Tm) -> i32 {
    crate::ucrt::time::asctime_into(out, size, tm, true, true)
}

pub unsafe extern "win64" fn _wasctime_s(out: *mut u16, size: usize, tm: *const Tm) -> i32 {
    crate::ucrt::time::asctime_into(out, size, tm, true, true)
}

calendar_exports!(_ctime32, _ctime32_s, i32, u8, _localtime32, asctime, true);
calendar_exports!(_ctime64, _ctime64_s, i64, u8, _localtime64, asctime, true);
calendar_exports!(_wctime32, _wctime32_s, i32, u16, _localtime32, _wasctime, true);
calendar_exports!(_wctime64, _wctime64_s, i64, u16, _localtime64, _wasctime, true);
// @exports _ctime32 _ctime32_s _ctime64 _ctime64_s _wctime32 _wctime32_s _wctime64 _wctime64_s
// @exports ctime _wctime
pub use self::{_ctime64 as ctime, _wctime64 as _wctime};

// Preserve the legacy formatting flags, Win64 home-space handling and the
// unbounded two-argument form of swprintf used by these DLLs.
// @exports printf fprintf sprintf _snprintf wprintf fwprintf swprintf _snwprintf sscanf scanf fscanf swscanf
pub use crate::misc::crtdll::{
    _snprintf, _snwprintf, fprintf, fscanf, fwprintf, printf, scanf, sprintf,
    sscanf, swprintf, swscanf, wprintf,
};
// @exports sprintf_s swprintf_s scanf_s fscanf_s sscanf_s swscanf_s
pub use crate::misc::msvcr120::{fscanf_s, scanf_s, sprintf_s, sscanf_s, swprintf_s, swscanf_s};
// @exports vsnprintf _swprintf _vswprintf
pub use _vsnprintf as vsnprintf;
pub use crate::misc::crtdll::swprintf as _swprintf;
pub use vswprintf as _vswprintf;

// Keep the internal crt_* and m120_* function names private in their own
// DLLs. Their public entry points use the same Win64 va_list representation.
pub unsafe extern "win64" fn vprintf(fmt: *const u8, va: *const u8) -> i32 {
    crate::misc::crtdll::crt_vprintf(fmt, va)
}

pub unsafe extern "win64" fn vsprintf(buf: *mut u8, fmt: *const u8, va: *const u8) -> i32 {
    crate::misc::crtdll::crt_vsprintf(buf, fmt, va)
}

pub unsafe extern "win64" fn vwprintf(fmt: *const u16, va: *const u8) -> i32 {
    crate::misc::crtdll::crt_vwprintf(fmt, va)
}

pub unsafe extern "win64" fn vfwprintf(fp: *mut c_void, fmt: *const u16, va: *const u8) -> i32 {
    crate::misc::crtdll::crt_vfwprintf(fp, fmt, va)
}

pub unsafe extern "win64" fn vswprintf(buf: *mut u16, fmt: *const u16, va: *const u8) -> i32 {
    crate::misc::crtdll::crt_vswprintf(buf, fmt, va)
}

pub unsafe extern "win64" fn _vsnwprintf(
    buf: *mut u16, n: usize, fmt: *const u16, va: *const u8,
) -> i32 {
    crate::misc::crtdll::crt_vsnwprintf(buf, n, fmt, va)
}

pub unsafe extern "win64" fn vsprintf_s(
    buf: *mut u8, n: usize, fmt: *const u8, va: *const u8,
) -> i32 {
    crate::misc::msvcr120::m120_vsprintf_s(buf, n, fmt, va)
}

pub unsafe extern "win64" fn vswprintf_s(
    buf: *mut u16, n: usize, fmt: *const u16, va: *const u8,
) -> i32 {
    crate::misc::msvcr120::m120_vswprintf_s(buf, n, fmt, va)
}

static LOCKS: [crate::ucrt::stdio::RecLock; 36] = [const { crate::ucrt::stdio::RecLock::new() }; 36];

pub unsafe extern "win64" fn _lock(n: i32) {
    if let Some(l) = LOCKS.get(n as usize) {
        l.acquire();
    }
}
pub unsafe extern "win64" fn _unlock(n: i32) {
    if let Some(l) = LOCKS.get(n as usize) {
        l.release();
    }
}

pub unsafe extern "win64" fn _amsg_exit(code: i32) {
    log::error!("msvcrt!_amsg_exit({code}): runtime error R60{code:02}");
    crate::process::exit_process(255)
}

/// msvcrt `_vsnprintf`: no NUL on truncation, returns -1.
pub unsafe extern "win64" fn _vsnprintf(buf: *mut u8, n: usize, fmt: *const u8, va: *const u8) -> i32 {
    use crate::ucrt::printf::*;
    __stdio_common_vsprintf(
        LEGACY_VSPRINTF_NULL_TERMINATION | LEGACY_MSVCRT_COMPATIBILITY | LEGACY_THREE_DIGIT_EXPONENTS,
        buf,
        n,
        fmt,
        std::ptr::null_mut(),
        va,
    )
}

pub unsafe extern "win64" fn vfprintf(fp: *mut c_void, fmt: *const u8, va: *const u8) -> i32 {
    use crate::ucrt::printf::*;
    vfprintf_impl(LEGACY_MSVCRT_COMPATIBILITY | LEGACY_THREE_DIGIT_EXPONENTS, fp, fmt, va)
}

#[inline(never)]
pub unsafe extern "win64" fn memcpy(d: *mut c_void, s: *const c_void, n: usize) -> *mut c_void {
    if n != 0 {
        std::ptr::copy(s as *const u8, d as *mut u8, n);
    }
    d
}
#[inline(never)]
pub unsafe extern "win64" fn memmove(d: *mut c_void, s: *const c_void, n: usize) -> *mut c_void {
    if n != 0 {
        std::ptr::copy(s as *const u8, d as *mut u8, n);
    }
    d
}
#[inline(never)]
pub unsafe extern "win64" fn memset(d: *mut c_void, c: i32, n: usize) -> *mut c_void {
    if n != 0 {
        std::ptr::write_bytes(d as *mut u8, c as u8, n);
    }
    d
}
#[inline(never)]
pub unsafe extern "win64" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    if n == 0 {
        return 0;
    }
    libc::memcmp(a as *const libc::c_void, b as *const libc::c_void, n)
}
#[inline(never)]
pub unsafe extern "win64" fn memchr(p: *const c_void, c: i32, n: usize) -> *mut c_void {
    if n == 0 {
        return std::ptr::null_mut();
    }
    let s = std::slice::from_raw_parts(p as *const u8, n);
    match s.iter().position(|&b| b == c as u8) {
        Some(i) => (p as *mut u8).add(i) as *mut c_void,
        None => std::ptr::null_mut(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    #[test]
    fn dllonexit_keeps_callbacks_local_and_rejects_reversed_ranges() {
        unsafe {
            let table = crate::ucrt::heap::malloc(8).cast::<usize>();
            assert!(!table.is_null());
            let mut storage = [0u8; 18];
            let begin = storage.as_mut_ptr().add(1).cast::<*mut usize>();
            let end = storage.as_mut_ptr().add(9).cast::<*mut usize>();
            begin.write_unaligned(table);
            end.write_unaligned(table);
            assert_eq!(__dllonexit(0x1234, begin, end), 0x1234);
            assert_eq!(__dllonexit(0x4567, begin, end), 0x4567);
            let first = begin.read_unaligned();
            assert_eq!(end.read_unaligned(), first.add(2));
            assert_eq!(first.read_unaligned(), 0x1234);
            assert_eq!(first.add(1).read_unaligned(), 0x4567);
            assert_eq!(__dllonexit(42, end, begin), 0);
            assert_eq!(__dllonexit(42, ptr::null_mut(), end), 0);
            assert_eq!(begin.read_unaligned(), first);
            assert_eq!(end.read_unaligned(), first.add(2));
            crate::ucrt::heap::free(first.cast());
        }
    }

    #[test]
    fn legacy_stat_exports_match_win64_layouts() {
        for (old, current) in [
            ("_stat", "_stat64i32"), ("_stati64", "_stat64"), ("_wstat", "_wstat64i32"),
            ("_fstati64", "_fstat64"), ("time", "_time64"),
        ] {
            let expected = crate::lookup("ucrtbase.dll", current).unwrap();
            assert_eq!(crate::lookup("msvcrt.dll", old), Some(expected), "{old}");
        }
    }

    #[test]
    fn legacy_wcstok_uses_two_arguments_and_thread_local_continuation() {
        use crate::ucrt::string;
        let legacy: unsafe extern "win64" fn(*mut u16, *const u16) -> *mut u16 = wcstok;
        let modern: unsafe extern "win64" fn(*mut u16, *const u16, *mut *mut u16) -> *mut u16 =
            string::wcstok;
        for dll in [
            "msvcrt.dll", "crtdll.dll", "msvcr120.dll", "msvcrt20.dll", "msvcrt40.dll",
            "msvcr70.dll", "msvcr71.dll", "msvcr80.dll", "msvcr90.dll", "msvcr100.dll",
            "msvcr110.dll", "msvcr120_app.dll", "msvcr120_clr0400.dll", "msvcrtd.dll",
        ] {
            assert_eq!(crate::lookup(dll, "wcstok"), Some(legacy as *const ()), "{dll}");
        }
        assert_eq!(crate::lookup("ucrtbase.dll", "wcstok"), Some(modern as *const ()));
        assert_eq!(crate::lookup("api-ms-win-crt-string-l1-1-0.dll", "wcstok"), Some(modern as *const ()));
        for dll in ["msvcrt.dll", "msvcr120.dll", "ucrtbase.dll"] {
            assert_eq!(crate::lookup(dll, "wcstok_s"), Some(string::wcstok_s as *const ()), "{dll}");
        }

        let delim = [b',' as u16, 0];
        let mut text: Vec<_> = "a,,b\0".encode_utf16().collect();
        let mut explicit: Vec<_> = "c,d\0".encode_utf16().collect();
        let mut other: Vec<_> = "e,f\0".encode_utf16().collect();
        unsafe {
            let mut ctx = ptr::null_mut();
            let p = explicit.as_mut_ptr();
            assert_eq!(modern(p, delim.as_ptr(), &mut ctx), p);
            assert_eq!(ctx, p.add(2));
            let s = text.as_mut_ptr();
            // AAPCS64 x2 carries the guest's unspecified R8. Put a valid,
            // independent context there without casting a two-argument Rust
            // function to a mismatched three-argument signature.
            #[cfg(target_arch = "aarch64")]
            let first = {
                let token: *mut u16;
                std::arch::asm!(
                    "blr x16",
                    in("x16") legacy as *const (),
                    inout("x0") s => token,
                    in("x1") delim.as_ptr(),
                    in("x2") &mut ctx,
                    clobber_abi("C"),
                );
                token
            };
            #[cfg(not(target_arch = "aarch64"))]
            let first = legacy(s, delim.as_ptr());
            assert_eq!(first, s);
            assert_eq!(s.add(1).read_unaligned(), 0);
            assert_eq!(ctx, p.add(2));

            std::thread::scope(|scope| {
                scope.spawn(|| {
                    let t = other.as_mut_ptr();
                    assert_eq!(legacy(t, delim.as_ptr()), t);
                    assert_eq!(legacy(ptr::null_mut(), delim.as_ptr()), t.add(2));
                }).join().unwrap();
            });
            assert_eq!(legacy(ptr::null_mut(), delim.as_ptr()), s.add(3));
            assert!(legacy(ptr::null_mut(), delim.as_ptr()).is_null());
            assert_eq!(modern(ptr::null_mut(), delim.as_ptr(), &mut ctx), p.add(2));
            assert!(modern(ptr::null_mut(), delim.as_ptr(), &mut ctx).is_null());
        }
    }

    #[test]
    fn zero_length_legacy_memory_operations_accept_null() {
        unsafe {
            assert!(memchr(ptr::null(), 1, 0).is_null());
            assert!(memcpy(ptr::null_mut(), ptr::null(), 0).is_null());
            assert!(memmove(ptr::null_mut(), ptr::null(), 0).is_null());
            assert!(memset(ptr::null_mut(), 42, 0).is_null());
        }
    }
}
