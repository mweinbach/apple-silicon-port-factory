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

use crate::{Export, Ptr};

pub static ORDINALS: &[(u16, &str)] = &[];

// The legacy wide functions take UTF-16 for %s and bytes for %S. See
// Wine 12.0-rc2 dlls/msvcrt/tests/printf.c and dlls/msvcrt/scanf.h.
// @exports fwscanf wscanf
pub(crate) use crate::msvcrt::scan::pre80::{fwscanf, wscanf};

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

static BASEMAJOR_DLL: AtomicI32 = AtomicI32::new(((crate::teb::OS_BUILD >> 8) & 0xff) as i32);
static BASEMINOR_DLL: AtomicI32 = AtomicI32::new((crate::teb::OS_BUILD & 0xff) as i32);
static CPUMODE_DLL: AtomicI32 = AtomicI32::new(1);
static OSMODE_DLL: AtomicI32 = AtomicI32::new(1);
static NEW_HANDLER: AtomicUsize = AtomicUsize::new(0);

// ---------------------------------------------------------------------------
// The non-versioned runtimes predate the fatal invalid-parameter default.
// ---------------------------------------------------------------------------

// @exports printf fprintf sprintf _snprintf wprintf fwprintf swprintf _snwprintf
pub use crate::msvcrt::print::pre80::{
    printf, fprintf, sprintf, _snprintf, wprintf, fwprintf, swprintf, _snwprintf,
};
// @exports scanf fscanf sscanf swscanf
pub use crate::msvcrt::scan::pre80::{scanf, fscanf, sscanf, swscanf};

// ---------------------------------------------------------------------------
// Legacy math (`_cabs` and Bessel `_j*`/`_y*`)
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

// ---------------------------------------------------------------------------
// Legacy startup, time, C++ operator new/delete, search, file, and mbs helpers
// ---------------------------------------------------------------------------

unsafe extern "win64" fn crt_op_new(size: usize) -> *mut c_void {
    crate::ucrt::heap::malloc(size.max(1))
}

unsafe extern "win64" fn crt_op_delete(p: *mut c_void) {
    crate::ucrt::heap::free(p);
}

unsafe extern "win64" fn crt_set_new_handler(h: usize) -> usize {
    NEW_HANDLER.swap(h, Ordering::AcqRel)
}

pub(crate) use crate::msvcrt::ctime as crt_ctime;
pub(crate) use crate::msvcrt::calendar::{_strdate as crt_strdate, _strtime as crt_strtime};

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

pub(crate) unsafe extern "win64" fn crt_filbuf(stream: *mut c_void) -> i32 {
    crate::ucrt::stdio::legacy_filbuf(stream.cast())
}

pub(crate) unsafe extern "win64" fn crt_flsbuf(ch: i32, stream: *mut c_void) -> i32 {
    crate::ucrt::stdio::legacy_flsbuf(ch, stream.cast())
}

pub(crate) unsafe extern "win64" fn crt_matherr(_ex: *mut c_void) -> i32 {
    0
}

// Microsoft Learn, CRT _heapset: a platform without free-block filling
// returns _HEAPOK with errno ENOSYS. Preserve any consistency error found
// by _heapchk. Darwin's default zone need not validate every allocation,
// and it does not grant the CRT exclusive access to unused storage.
fn heapset_result(status: i32) -> i32 {
    crate::ucrt::errno::set(crate::ucrt::errno::ENOSYS);
    status
}

pub(crate) unsafe extern "win64" fn crt_heapset(fill: u32) -> i32 {
    let status = crate::ucrt::heap::_heapchk();
    log::warn!("_heapset: process allocator cannot fill free entries with {:#04x}", fill as u8);
    heapset_result(status)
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

// ---------------------------------------------------------------------------
// Export table (all non-varargs exports; 12 varargs exports come from `build.rs`)
// ---------------------------------------------------------------------------

// @exports _ismbbalnum _ismbbalpha _ismbbgraph _ismbbkalnum _ismbbkpunct _ismbbprint _ismbbpunct
pub(crate) use crate::ucrt::mbcs::{
    _ismbbalnum, _ismbbalpha, _ismbbgraph, _ismbbkalnum, _ismbbkpunct, _ismbbprint, _ismbbpunct,
};

// @exports _cgets
pub(crate) use crate::msvcrt::startup::_cgets;
// @exports _cprintf
pub(crate) use crate::msvcrt::print::pre80::_cprintf;
// @exports _cscanf
pub(crate) use crate::msvcrt::scan::pre80::_cscanf;

// @exports _execl _execle _execlp _execlpe _spawnl _spawnle _spawnlp _spawnlpe
pub(crate) use crate::msvcrt::process::{
    _execl, _execle, _execlp, _execlpe, _spawnl, _spawnle, _spawnlp, _spawnlpe,
};

// @exports _getsystime
pub(crate) use crate::msvcrt::systime::legacy_getsystime as _getsystime;

// @exports _fpieee_flt
pub(crate) use crate::ucrt::math::_fpieee_flt;

// @exports _setsystime
pub(crate) use crate::ucrt::time::_setsystime;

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
    Export { name: "_access", ptr: Ptr(crate::msvcrt::validation::_access as *const ()) },
    Export { name: "_amsg_exit", ptr: Ptr(crate::msvcrt::_amsg_exit as *const ()) },
    Export { name: "_assert", ptr: Ptr(crate::msvcrt::startup::_assert as *const ()) },
    Export { name: "_beginthread", ptr: Ptr(crate::msvcrt::startup::_beginthread as *const ()) },
    Export { name: "_c_exit", ptr: Ptr(crate::ucrt::runtime::_c_exit as *const ()) },
    Export { name: "_cexit", ptr: Ptr(crate::ucrt::runtime::_cexit as *const ()) },
    Export { name: "_chdir", ptr: Ptr(crate::msvcrt::utility::_chdir as *const ()) },
    Export { name: "_chgsign", ptr: Ptr(crate::ucrt::math::_chgsign as *const ()) },
    Export { name: "_chsize", ptr: Ptr(crate::ucrt::stdio::_chsize as *const ()) },
    Export { name: "_clearfp", ptr: Ptr(crate::ucrt::runtime::_clearfp as *const ()) },
    Export { name: "_close", ptr: Ptr(crate::ucrt::stdio::_close as *const ()) },
    Export { name: "_commit", ptr: Ptr(crate::msvcrt::validation::_commit as *const ()) },
    Export { name: "_control87", ptr: Ptr(crate::ucrt::runtime::_control87 as *const ()) },
    Export { name: "_controlfp", ptr: Ptr(crate::ucrt::runtime::_controlfp as *const ()) },
    Export { name: "_copysign", ptr: Ptr(crate::ucrt::math::_copysign as *const ()) },
    Export { name: "_cputs", ptr: Ptr(crate::msvcrt::startup::_cputs as *const ()) },
    Export { name: "_dup", ptr: Ptr(crate::ucrt::stdio::_dup as *const ()) },
    Export { name: "_dup2", ptr: Ptr(crate::ucrt::stdio::_dup2 as *const ()) },
    Export { name: "_endthread", ptr: Ptr(crate::ucrt::runtime::_endthread as *const ()) },
    Export { name: "_eof", ptr: Ptr(crate::ucrt::stdio::_eof as *const ()) },
    Export { name: "_errno", ptr: Ptr(crate::ucrt::errno::_errno as *const ()) },
    Export { name: "_exit", ptr: Ptr(crate::ucrt::runtime::_exit as *const ()) },
    Export { name: "_expand", ptr: Ptr(crate::msvcrt::utility::_expand as *const ()) },
    Export { name: "_fcloseall", ptr: Ptr(crate::ucrt::stdio::_fcloseall as *const ()) },
    Export { name: "_fdopen", ptr: Ptr(crate::ucrt::stdio::_fdopen as *const ()) },
    Export { name: "_filelength", ptr: Ptr(crate::ucrt::stdio::_filelength as *const ()) },
    Export { name: "_fileno", ptr: Ptr(crate::ucrt::stdio::_fileno as *const ()) },
    Export { name: "_finite", ptr: Ptr(crate::ucrt::math::_finite as *const ()) },
    Export { name: "_flushall", ptr: Ptr(crate::ucrt::stdio::_flushall as *const ()) },
    Export { name: "_fpclass", ptr: Ptr(crate::ucrt::math::_fpclass as *const ()) },
    Export { name: "_fpreset", ptr: Ptr(crate::ucrt::runtime::_fpreset as *const ()) },
    Export { name: "_fsopen", ptr: Ptr(crate::msvcrt::validation::_fsopen as *const ()) },
    Export { name: "_fullpath", ptr: Ptr(crate::ucrt::env::_fullpath as *const ()) },
    Export { name: "_get_osfhandle", ptr: Ptr(crate::ucrt::stdio::_get_osfhandle as *const ()) },
    Export { name: "_getch", ptr: Ptr(crate::ucrt::runtime::_getch as *const ()) },
    Export { name: "_getcwd", ptr: Ptr(crate::ucrt::env::legacy_stats::_getcwd as *const ()) },
    Export { name: "_getpid", ptr: Ptr(crate::ucrt::runtime::_getpid as *const ()) },
    Export { name: "_heapchk", ptr: Ptr(crate::ucrt::heap::_heapchk as *const ()) },
    Export { name: "_heapmin", ptr: Ptr(crate::ucrt::heap::_heapmin as *const ()) },
    Export { name: "_heapwalk", ptr: Ptr(crate::msvcrt::utility::_heapwalk as *const ()) },
    Export { name: "_hypot", ptr: Ptr(crate::ucrt::math::_hypot as *const ()) },
    Export { name: "_initterm", ptr: Ptr(crate::ucrt::runtime::_initterm as *const ()) },
    Export { name: "_isatty", ptr: Ptr(crate::msvcrt::compat::_isatty as *const ()) },
    Export { name: "_isctype", ptr: Ptr(crate::ucrt::string::_isctype as *const ()) },
    Export { name: "_isnan", ptr: Ptr(crate::ucrt::math::_isnan as *const ()) },
    Export { name: "_itoa", ptr: Ptr(crate::msvcrt::integer::_itoa as *const ()) },
    Export { name: "_itow", ptr: Ptr(crate::msvcrt::integer::_itow as *const ()) },
    Export { name: "_kbhit", ptr: Ptr(crate::ucrt::runtime::_kbhit as *const ()) },
    Export { name: "_logb", ptr: Ptr(crate::ucrt::math::_logb as *const ()) },
    Export { name: "_lrotl", ptr: Ptr(crate::ucrt::convert::_lrotl as *const ()) },
    Export { name: "_lrotr", ptr: Ptr(crate::ucrt::convert::_lrotr as *const ()) },
    Export { name: "_lseek", ptr: Ptr(crate::ucrt::stdio::_lseek as *const ()) },
    Export { name: "_ltoa", ptr: Ptr(crate::msvcrt::integer::_ltoa as *const ()) },
    Export { name: "_ltow", ptr: Ptr(crate::msvcrt::integer::_ltow as *const ()) },
    Export { name: "_makepath", ptr: Ptr(crate::msvcrt::validation::_makepath as *const ()) },
    Export { name: "_mbscmp", ptr: Ptr(crate::ucrt::string::_mbscmp as *const ()) },
    Export { name: "_mbstrlen", ptr: Ptr(crate::ucrt::string::_mbstrlen as *const ()) },
    Export { name: "_memccpy", ptr: Ptr(crate::ucrt::string::_memccpy as *const ()) },
    Export { name: "_memicmp", ptr: Ptr(crate::msvcrt::secure::_memicmp as *const ()) },
    Export { name: "_mkdir", ptr: Ptr(crate::ucrt::env::_mkdir as *const ()) },
    Export { name: "_msize", ptr: Ptr(crate::msvcrt::utility::_msize as *const ()) },
    Export { name: "_onexit", ptr: Ptr(crate::msvcrt::_onexit as *const ()) },
    Export { name: "_open", ptr: Ptr(crate::ucrt::stdio::_open as *const ()) },
    Export { name: "_open_osfhandle", ptr: Ptr(crate::ucrt::stdio::_open_osfhandle as *const ()) },
    Export { name: "_pclose", ptr: Ptr(crate::msvcrt::validation::_pclose as *const ()) },
    Export { name: "_pipe", ptr: Ptr(crate::ucrt::stdio::_pipe as *const ()) },
    Export { name: "_popen", ptr: Ptr(crate::ucrt::stdio::_popen as *const ()) },
    Export { name: "_purecall", ptr: Ptr(crate::msvcrt::startup::_purecall as *const ()) },
    Export { name: "_putenv", ptr: Ptr(crate::ucrt::env::_putenv as *const ()) },
    Export { name: "_read", ptr: Ptr(crate::ucrt::stdio::_read as *const ()) },
    Export { name: "_rmdir", ptr: Ptr(crate::ucrt::env::_rmdir as *const ()) },
    Export { name: "_rotl", ptr: Ptr(crate::ucrt::convert::_rotl as *const ()) },
    Export { name: "_rotr", ptr: Ptr(crate::ucrt::convert::_rotr as *const ()) },
    Export { name: "_scalb", ptr: Ptr(crate::ucrt::math::_scalb as *const ()) },
    Export { name: "_setmode", ptr: Ptr(crate::msvcrt::validation::_setmode as *const ()) },
    Export { name: "_sopen", ptr: Ptr(crate::ucrt::stdio::_sopen as *const ()) },
    Export { name: "_splitpath", ptr: Ptr(crate::ucrt::env::_splitpath as *const ()) },
    Export { name: "_statusfp", ptr: Ptr(crate::ucrt::runtime::_statusfp as *const ()) },
    Export { name: "_strcmpi", ptr: Ptr(crate::msvcrt::secure::_strcmpi as *const ()) },
    Export { name: "_strdup", ptr: Ptr(crate::ucrt::string::_strdup as *const ()) },
    Export { name: "_stricmp", ptr: Ptr(crate::msvcrt::secure::_stricmp as *const ()) },
    Export { name: "_stricoll", ptr: Ptr(crate::msvcrt::collate::_stricoll as *const ()) },
    Export { name: "_strlwr", ptr: Ptr(crate::msvcrt::secure::_strlwr as *const ()) },
    Export { name: "_strnicmp", ptr: Ptr(crate::msvcrt::secure::_strnicmp as *const ()) },
    Export { name: "_strnset", ptr: Ptr(crate::ucrt::string::_strnset as *const ()) },
    Export { name: "_strrev", ptr: Ptr(crate::ucrt::string::_strrev as *const ()) },
    Export { name: "_strset", ptr: Ptr(crate::ucrt::string::_strset as *const ()) },
    Export { name: "_strupr", ptr: Ptr(crate::msvcrt::secure::_strupr as *const ()) },
    Export { name: "_tell", ptr: Ptr(crate::ucrt::stdio::_tell as *const ()) },
    Export { name: "_tolower", ptr: Ptr(crate::ucrt::string::_tolower as *const ()) },
    Export { name: "_toupper", ptr: Ptr(crate::ucrt::string::_toupper as *const ()) },
    Export { name: "_tzset", ptr: Ptr(crate::ucrt::time::_tzset as *const ()) },
    Export { name: "_ultoa", ptr: Ptr(crate::msvcrt::integer::_ultoa as *const ()) },
    Export { name: "_unlink", ptr: Ptr(crate::ucrt::env::_unlink as *const ()) },
    Export { name: "_vsnprintf", ptr: Ptr(crate::msvcrt::print::pre80::_vsnprintf as *const ()) },
    Export { name: "_wcsdup", ptr: Ptr(crate::ucrt::string::_wcsdup as *const ()) },
    Export { name: "_wcsicmp", ptr: Ptr(crate::msvcrt::secure::_wcsicmp as *const ()) },
    Export { name: "_wcsicoll", ptr: Ptr(crate::msvcrt::collate::_wcsicoll as *const ()) },
    Export { name: "_wcslwr", ptr: Ptr(crate::msvcrt::secure::_wcslwr as *const ()) },
    Export { name: "_wcsnicmp", ptr: Ptr(crate::msvcrt::secure::_wcsnicmp as *const ()) },
    Export { name: "_wcsnset", ptr: Ptr(crate::ucrt::string::_wcsnset as *const ()) },
    Export { name: "_wcsrev", ptr: Ptr(crate::ucrt::string::_wcsrev as *const ()) },
    Export { name: "_wcsset", ptr: Ptr(crate::ucrt::string::_wcsset as *const ()) },
    Export { name: "_wcsupr", ptr: Ptr(crate::msvcrt::secure::_wcsupr as *const ()) },
    Export { name: "_write", ptr: Ptr(crate::ucrt::stdio::_write as *const ()) },
    Export { name: "_wtoi", ptr: Ptr(crate::msvcrt::integer::_wtoi as *const ()) },
    Export { name: "_wtol", ptr: Ptr(crate::msvcrt::integer::_wtol as *const ()) },
    Export { name: "abort", ptr: Ptr(crate::msvcrt::startup::abort as *const ()) },
    Export { name: "abs", ptr: Ptr(crate::ucrt::convert::abs as *const ()) },
    Export { name: "acos", ptr: Ptr(crate::ucrt::math::acos as *const ()) },
    Export { name: "asctime", ptr: Ptr(crate::msvcrt::asctime as *const ()) },
    Export { name: "asin", ptr: Ptr(crate::ucrt::math::asin as *const ()) },
    Export { name: "atan", ptr: Ptr(crate::ucrt::math::atan as *const ()) },
    Export { name: "atan2", ptr: Ptr(crate::ucrt::math::atan2 as *const ()) },
    Export { name: "atexit", ptr: Ptr(crate::ucrt::runtime::atexit as *const ()) },
    Export { name: "atof", ptr: Ptr(crate::msvcrt::numeric::pre80::atof as *const ()) },
    Export { name: "atoi", ptr: Ptr(crate::msvcrt::integer::atoi as *const ()) },
    Export { name: "atol", ptr: Ptr(crate::msvcrt::integer::atol as *const ()) },
    Export { name: "bsearch", ptr: Ptr(crate::msvcrt::utility::bsearch as *const ()) },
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
    Export { name: "fclose", ptr: Ptr(crate::msvcrt::validation::fclose as *const ()) },
    Export { name: "feof", ptr: Ptr(crate::ucrt::stdio::feof as *const ()) },
    Export { name: "ferror", ptr: Ptr(crate::ucrt::stdio::ferror as *const ()) },
    Export { name: "fflush", ptr: Ptr(crate::msvcrt::validation::fflush as *const ()) },
    Export { name: "fgetc", ptr: Ptr(crate::ucrt::stdio::fgetc as *const ()) },
    Export { name: "fgetpos", ptr: Ptr(crate::ucrt::stdio::fgetpos as *const ()) },
    Export { name: "fgets", ptr: Ptr(crate::ucrt::stdio::fgets as *const ()) },
    Export { name: "fgetwc", ptr: Ptr(crate::ucrt::stdio::fgetwc as *const ()) },
    Export { name: "floor", ptr: Ptr(crate::ucrt::math::floor as *const ()) },
    Export { name: "fmod", ptr: Ptr(crate::ucrt::math::fmod as *const ()) },
    Export { name: "fopen", ptr: Ptr(crate::msvcrt::validation::fopen as *const ()) },
    Export { name: "fputc", ptr: Ptr(crate::msvcrt::validation::fputc as *const ()) },
    Export { name: "fputs", ptr: Ptr(crate::msvcrt::validation::fputs as *const ()) },
    Export { name: "fputwc", ptr: Ptr(crate::msvcrt::validation::fputwc as *const ()) },
    Export { name: "fread", ptr: Ptr(crate::ucrt::stdio::fread as *const ()) },
    Export { name: "free", ptr: Ptr(crate::ucrt::heap::free as *const ()) },
    Export { name: "freopen", ptr: Ptr(crate::msvcrt::validation::freopen as *const ()) },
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
    Export { name: "iswalnum", ptr: Ptr(crate::msvcrt::legacy_wctype::crtdll::iswalnum as *const ()) },
    Export { name: "iswalpha", ptr: Ptr(crate::msvcrt::legacy_wctype::crtdll::iswalpha as *const ()) },
    Export { name: "iswascii", ptr: Ptr(crate::ucrt::string::iswascii as *const ()) },
    Export { name: "iswcntrl", ptr: Ptr(crate::msvcrt::legacy_wctype::crtdll::iswcntrl as *const ()) },
    Export { name: "iswctype", ptr: Ptr(crate::msvcrt::legacy_wctype::crtdll::iswctype as *const ()) },
    Export { name: "iswdigit", ptr: Ptr(crate::msvcrt::legacy_wctype::crtdll::iswdigit as *const ()) },
    Export { name: "iswgraph", ptr: Ptr(crate::msvcrt::legacy_wctype::crtdll::iswgraph as *const ()) },
    Export { name: "iswlower", ptr: Ptr(crate::msvcrt::legacy_wctype::crtdll::iswlower as *const ()) },
    Export { name: "iswprint", ptr: Ptr(crate::msvcrt::legacy_wctype::crtdll::iswprint as *const ()) },
    Export { name: "iswpunct", ptr: Ptr(crate::msvcrt::legacy_wctype::crtdll::iswpunct as *const ()) },
    Export { name: "iswspace", ptr: Ptr(crate::msvcrt::legacy_wctype::crtdll::iswspace as *const ()) },
    Export { name: "iswupper", ptr: Ptr(crate::msvcrt::legacy_wctype::crtdll::iswupper as *const ()) },
    Export { name: "iswxdigit", ptr: Ptr(crate::msvcrt::legacy_wctype::crtdll::iswxdigit as *const ()) },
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
    Export { name: "putc", ptr: Ptr(crate::msvcrt::validation::putc as *const ()) },
    Export { name: "putchar", ptr: Ptr(crate::ucrt::stdio::putchar as *const ()) },
    Export { name: "puts", ptr: Ptr(crate::msvcrt::validation::puts as *const ()) },
    Export { name: "qsort", ptr: Ptr(crate::msvcrt::utility::qsort as *const ()) },
    Export { name: "raise", ptr: Ptr(crate::msvcrt::compat::raise as *const ()) },
    Export { name: "rand", ptr: Ptr(crate::ucrt::convert::rand as *const ()) },
    Export { name: "realloc", ptr: Ptr(crate::ucrt::heap::realloc as *const ()) },
    Export { name: "remove", ptr: Ptr(crate::ucrt::env::remove as *const ()) },
    Export { name: "rename", ptr: Ptr(crate::ucrt::env::rename as *const ()) },
    Export { name: "rewind", ptr: Ptr(crate::ucrt::stdio::rewind as *const ()) },
    Export { name: "setbuf", ptr: Ptr(crate::msvcrt::validation::setbuf as *const ()) },
    Export { name: "setlocale", ptr: Ptr(crate::ucrt::locale::setlocale as *const ()) },
    Export { name: "setvbuf", ptr: Ptr(crate::msvcrt::validation::setvbuf as *const ()) },
    Export { name: "signal", ptr: Ptr(crate::msvcrt::compat::signal as *const ()) },
    Export { name: "sin", ptr: Ptr(crate::ucrt::math::sin as *const ()) },
    Export { name: "sinh", ptr: Ptr(crate::ucrt::math::sinh as *const ()) },
    Export { name: "sqrt", ptr: Ptr(crate::ucrt::math::sqrt as *const ()) },
    Export { name: "srand", ptr: Ptr(crate::ucrt::convert::srand as *const ()) },
    Export { name: "strcat", ptr: Ptr(crate::ucrt::string::strcat as *const ()) },
    Export { name: "strchr", ptr: Ptr(crate::ucrt::string::strchr as *const ()) },
    Export { name: "strcmp", ptr: Ptr(crate::ucrt::string::strcmp as *const ()) },
    Export { name: "strcoll", ptr: Ptr(crate::msvcrt::collate::strcoll as *const ()) },
    Export { name: "strcpy", ptr: Ptr(crate::ucrt::string::strcpy as *const ()) },
    Export { name: "strcspn", ptr: Ptr(crate::ucrt::string::strcspn as *const ()) },
    Export { name: "strerror", ptr: Ptr(crate::ucrt::errno::strerror as *const ()) },
    Export { name: "strftime", ptr: Ptr(crate::msvcrt::lctime::strftime as *const ()) },
    Export { name: "strlen", ptr: Ptr(crate::ucrt::string::strlen as *const ()) },
    Export { name: "strncat", ptr: Ptr(crate::ucrt::string::strncat as *const ()) },
    Export { name: "strncmp", ptr: Ptr(crate::ucrt::string::strncmp as *const ()) },
    Export { name: "strncpy", ptr: Ptr(crate::ucrt::string::strncpy as *const ()) },
    Export { name: "strpbrk", ptr: Ptr(crate::ucrt::string::strpbrk as *const ()) },
    Export { name: "strrchr", ptr: Ptr(crate::ucrt::string::strrchr as *const ()) },
    Export { name: "strspn", ptr: Ptr(crate::ucrt::string::strspn as *const ()) },
    Export { name: "strstr", ptr: Ptr(crate::ucrt::string::strstr as *const ()) },
    Export { name: "strtod", ptr: Ptr(crate::msvcrt::numeric::pre80::strtod as *const ()) },
    Export { name: "strtok", ptr: Ptr(crate::msvcrt::secure::strtok as *const ()) },
    Export { name: "strtol", ptr: Ptr(crate::msvcrt::integer::strtol as *const ()) },
    Export { name: "strtoul", ptr: Ptr(crate::msvcrt::integer::strtoul as *const ()) },
    Export { name: "strxfrm", ptr: Ptr(crate::msvcrt::collate::strxfrm as *const ()) },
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
    Export { name: "vfprintf", ptr: Ptr(crate::msvcrt::print::pre80::vfprintf as *const ()) },
    Export { name: "wcscat", ptr: Ptr(crate::ucrt::string::wcscat as *const ()) },
    Export { name: "wcschr", ptr: Ptr(crate::ucrt::string::wcschr as *const ()) },
    Export { name: "wcscmp", ptr: Ptr(crate::ucrt::string::wcscmp as *const ()) },
    Export { name: "wcscoll", ptr: Ptr(crate::msvcrt::collate::wcscoll as *const ()) },
    Export { name: "wcscpy", ptr: Ptr(crate::ucrt::string::wcscpy as *const ()) },
    Export { name: "wcscspn", ptr: Ptr(crate::ucrt::string::wcscspn as *const ()) },
    Export { name: "wcsftime", ptr: Ptr(crate::msvcrt::lctime::wcsftime as *const ()) },
    Export { name: "wcslen", ptr: Ptr(crate::ucrt::string::wcslen as *const ()) },
    Export { name: "wcsncat", ptr: Ptr(crate::ucrt::string::wcsncat as *const ()) },
    Export { name: "wcsncmp", ptr: Ptr(crate::ucrt::string::wcsncmp as *const ()) },
    Export { name: "wcsncpy", ptr: Ptr(crate::ucrt::string::wcsncpy as *const ()) },
    Export { name: "wcspbrk", ptr: Ptr(crate::ucrt::string::wcspbrk as *const ()) },
    Export { name: "wcsrchr", ptr: Ptr(crate::ucrt::string::wcsrchr as *const ()) },
    Export { name: "wcsspn", ptr: Ptr(crate::ucrt::string::wcsspn as *const ()) },
    Export { name: "wcsstr", ptr: Ptr(crate::ucrt::string::wcsstr as *const ()) },
    Export { name: "wcstod", ptr: Ptr(crate::msvcrt::numeric::pre80::wcstod as *const ()) },
    Export { name: "wcstok", ptr: Ptr(crate::ucrt::string::_wcstok as *const ()) },
    Export { name: "wcstol", ptr: Ptr(crate::msvcrt::integer::wcstol as *const ()) },
    Export { name: "wcstombs", ptr: Ptr(crate::ucrt::convert::wcstombs as *const ()) },
    Export { name: "wcstoul", ptr: Ptr(crate::msvcrt::integer::wcstoul as *const ()) },
    Export { name: "wcsxfrm", ptr: Ptr(crate::msvcrt::collate::wcsxfrm as *const ()) },
    Export { name: "wctomb", ptr: Ptr(crate::ucrt::convert::wctomb as *const ()) },

    // Legacy `*_dll` data exports
    Export { name: "_HUGE_dll", ptr: Ptr(crate::msvcrt::startup::_HUGE as *const ()) },
    Export { name: "__argc_dll", ptr: Ptr(crate::msvcrt::startup::__argc as *const ()) },
    Export { name: "__argv_dll", ptr: Ptr(crate::msvcrt::startup::__argv as *const ()) },
    Export { name: "__mb_cur_max_dll", ptr: Ptr(crate::msvcrt::locale::__mb_cur_max) },
    Export { name: "_acmdln_dll", ptr: Ptr(crate::msvcrt::startup::_acmdln as *const ()) },
    Export { name: "_aexit_rtn_dll", ptr: Ptr(crate::msvcrt::startup::_aexit_rtn) },
    Export { name: "_basemajor_dll", ptr: Ptr(&BASEMAJOR_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_baseminor_dll", ptr: Ptr(&BASEMINOR_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_baseversion_dll", ptr: Ptr(crate::msvcrt::startup::_osver) },
    Export { name: "_commode_dll", ptr: Ptr(crate::msvcrt::startup::_commode as *const ()) },
    Export { name: "_cpumode_dll", ptr: Ptr(&CPUMODE_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_ctype", ptr: Ptr(crate::msvcrt::locale::_ctype) },
    Export { name: "_daylight_dll", ptr: Ptr(crate::msvcrt::startup::_daylight as *const ()) },
    Export { name: "_environ_dll", ptr: Ptr(crate::msvcrt::startup::_environ as *const ()) },
    Export { name: "_fmode_dll", ptr: Ptr(crate::msvcrt::startup::_fmode as *const ()) },
    Export { name: "_iob", ptr: crate::ucrt::stdio::DATA_IOB },
    Export { name: "_mbctype", ptr: Ptr(crate::ucrt::locale::LEGACY_MBCTYPE.as_ptr() as *const ()) },
    Export { name: "_osmajor_dll", ptr: Ptr(crate::msvcrt::startup::_winmajor) },
    Export { name: "_osminor_dll", ptr: Ptr(crate::msvcrt::startup::_winminor) },
    Export { name: "_osmode_dll", ptr: Ptr(&OSMODE_DLL as *const AtomicI32 as *const ()) },
    Export { name: "_osver_dll", ptr: Ptr(crate::msvcrt::startup::_osver as *const ()) },
    Export { name: "_osversion_dll", ptr: Ptr(crate::msvcrt::startup::_winver) },
    Export { name: "_pctype_dll", ptr: Ptr(crate::msvcrt::locale::_pctype) },
    Export { name: "_pgmptr_dll", ptr: Ptr(crate::msvcrt::startup::_pgmptr as *const ()) },
    Export { name: "_sys_errlist", ptr: crate::ucrt::errno::DATA_SYS_ERRLIST },
    Export { name: "_sys_nerr_dll", ptr: crate::ucrt::errno::DATA_SYS_NERR },
    Export { name: "_timezone_dll", ptr: Ptr(crate::msvcrt::startup::_timezone as *const ()) },
    Export { name: "_tzname", ptr: Ptr(crate::msvcrt::startup::_tzname as *const ()) },
    Export { name: "_winmajor_dll", ptr: Ptr(crate::msvcrt::startup::_winmajor as *const ()) },
    Export { name: "_winminor_dll", ptr: Ptr(crate::msvcrt::startup::_winminor as *const ()) },
    Export { name: "_winver_dll", ptr: Ptr(crate::msvcrt::startup::_winver as *const ()) },

    // Legacy `crtdll`-specific functions, bridged float helpers, and time/stdio/mbs exports
    Export { name: "??2@YAPAXI@Z", ptr: Ptr(crt_op_new as *const ()) },
    Export { name: "??3@YAXPAX@Z", ptr: Ptr(crt_op_delete as *const ()) },
    Export { name: "?_set_new_handler@@YAP6AHI@ZP6AHI@Z@Z", ptr: Ptr(crt_set_new_handler as *const ()) },
    Export { name: "__GetMainArgs", ptr: Ptr(crate::msvcrt::startup::__GetMainArgs as *const ()) },
    Export { name: "_setjmp", ptr: Ptr(crate::misc::vcruntime140::__intrinsic_setjmp as *const ()) },
    Export { name: "vprintf", ptr: Ptr(crate::msvcrt::print::pre80::vprintf as *const ()) },
    Export { name: "vsprintf", ptr: Ptr(crate::msvcrt::print::pre80::vsprintf as *const ()) },
    Export { name: "vwprintf", ptr: Ptr(crate::msvcrt::print::pre80::vwprintf as *const ()) },
    Export { name: "vfwprintf", ptr: Ptr(crate::msvcrt::print::pre80::vfwprintf as *const ()) },
    Export { name: "vswprintf", ptr: Ptr(crate::msvcrt::print::pre80::vswprintf as *const ()) },
    Export { name: "_vsnwprintf", ptr: Ptr(crate::msvcrt::print::pre80::_vsnwprintf as *const ()) },
    Export { name: "_cabs", ptr: Ptr(crate::bridge_entry!(crt_cabs)) },
    Export { name: "_ecvt", ptr: Ptr(crate::ucrt::cvt::_ecvt) },
    Export { name: "_fcvt", ptr: Ptr(crate::ucrt::cvt::_fcvt) },
    Export { name: "_gcvt", ptr: Ptr(crate::msvcrt::numeric::_gcvt) },
    Export { name: "_j0", ptr: Ptr(crate::bridge_entry!(crt_j0)) },
    Export { name: "_j1", ptr: Ptr(crate::bridge_entry!(crt_j1)) },
    Export { name: "_jn", ptr: Ptr(crate::bridge_entry!(crt_jn)) },
    Export { name: "_y0", ptr: Ptr(crate::bridge_entry!(crt_y0)) },
    Export { name: "_y1", ptr: Ptr(crate::bridge_entry!(crt_y1)) },
    Export { name: "_yn", ptr: Ptr(crate::bridge_entry!(crt_yn)) },
    Export { name: "_nextafter", ptr: Ptr(crate::ucrt::math::nextafter as *const ()) },
    Export { name: "time", ptr: Ptr(crate::ucrt::time::_time64 as *const ()) },
    Export { name: "ctime", ptr: Ptr(crt_ctime as *const ()) },
    Export { name: "difftime", ptr: Ptr(crate::msvcrt::calendar::_difftime64 as *const ()) },
    Export { name: "gmtime", ptr: Ptr(crate::msvcrt::calendar::_gmtime64 as *const ()) },
    Export { name: "localtime", ptr: Ptr(crate::msvcrt::calendar::_localtime64 as *const ()) },
    Export { name: "mktime", ptr: Ptr(crate::msvcrt::calendar::_mktime64 as *const ()) },
    Export { name: "_ftime", ptr: Ptr(crate::msvcrt::calendar::_ftime64 as *const ()) },
    Export { name: "_stat", ptr: Ptr(crate::ucrt::env::legacy_stats::_stat64i32 as *const ()) },
    Export { name: "_fstat", ptr: Ptr(crate::ucrt::env::legacy_stats::_fstat64i32 as *const ()) },
    Export { name: "_utime", ptr: Ptr(crate::ucrt::stdio::_utime32 as *const ()) },
    Export { name: "_futime", ptr: Ptr(crate::ucrt::stdio::_futime32 as *const ()) },
    Export { name: "_strdate", ptr: Ptr(crt_strdate as *const ()) },
    Export { name: "_strtime", ptr: Ptr(crt_strtime as *const ()) },
    Export { name: "_strdec", ptr: Ptr(crt_strdec as *const ()) },
    Export { name: "_strinc", ptr: Ptr(crt_strinc as *const ()) },
    Export { name: "_strninc", ptr: Ptr(crt_strninc as *const ()) },
    Export { name: "_strncnt", ptr: Ptr(crt_strncnt as *const ()) },
    Export { name: "_strnextc", ptr: Ptr(crt_strnextc as *const ()) },
    Export { name: "_strspnp", ptr: Ptr(crt_strspnp as *const ()) },
    Export { name: "_strerror", ptr: Ptr(crate::ucrt::errno::_strerror as *const ()) },
    Export { name: "_swab", ptr: Ptr(crt_swab as *const ()) },
    Export { name: "_lfind", ptr: Ptr(crate::msvcrt::utility::_lfind as *const ()) },
    Export { name: "_lsearch", ptr: Ptr(crate::msvcrt::utility::_lsearch as *const ()) },
    Export { name: "_beep", ptr: Ptr(crate::ucrt::runtime::_beep as *const ()) },
    Export { name: "_sleep", ptr: Ptr(crate::ucrt::process::_sleep as *const ()) },
    Export { name: "_getdrives", ptr: Ptr(crate::ucrt::env::_getdrives as *const ()) },
    Export { name: "_getdrive", ptr: Ptr(crate::ucrt::env::_getdrive as *const ()) },
    Export { name: "_chdrive", ptr: Ptr(crate::ucrt::env::_chdrive as *const ()) },
    Export { name: "_getdcwd", ptr: Ptr(crate::ucrt::env::legacy_stats::_getdcwd as *const ()) },
    Export { name: "_getdiskfree", ptr: Ptr(crate::ucrt::env::legacy_stats::_getdiskfree as *const ()) },
    Export { name: "_chmod", ptr: Ptr(crate::ucrt::env::legacy_stats::_chmod as *const ()) },
    Export { name: "_creat", ptr: Ptr(crate::ucrt::stdio::_creat as *const ()) },
    Export { name: "_umask", ptr: Ptr(crate::ucrt::stdio::_umask as *const ()) },
    Export { name: "_locking", ptr: Ptr(crate::ucrt::stdio::_locking as *const ()) },
    Export { name: "_mktemp", ptr: Ptr(crate::ucrt::temp::_mktemp as *const ()) },
    Export { name: "tmpnam", ptr: Ptr(crate::ucrt::temp::legacy_tmpnam as *const ()) },
    Export { name: "_tempnam", ptr: Ptr(crate::ucrt::temp::_tempnam as *const ()) },
    Export { name: "_rmtmp", ptr: Ptr(crate::ucrt::temp::_rmtmp as *const ()) },
    Export { name: "_getw", ptr: Ptr(crt_getw as *const ()) },
    Export { name: "_putw", ptr: Ptr(crt_putw as *const ()) },
    Export { name: "_fgetchar", ptr: Ptr(crt_fgetchar as *const ()) },
    Export { name: "_fputchar", ptr: Ptr(crt_fputchar as *const ()) },
    Export { name: "_fgetwchar", ptr: Ptr(crt_fgetwchar as *const ()) },
    Export { name: "_fputwchar", ptr: Ptr(crt_fputwchar as *const ()) },
    Export { name: "gets", ptr: Ptr(crate::msvcrt::validation::gets as *const ()) },
    Export { name: "_filbuf", ptr: Ptr(crt_filbuf as *const ()) },
    Export { name: "_flsbuf", ptr: Ptr(crt_flsbuf as *const ()) },
    Export { name: "_putch", ptr: Ptr(crate::ucrt::conio::_putch as *const ()) },
    Export { name: "_getche", ptr: Ptr(crate::ucrt::conio::_getche as *const ()) },
    Export { name: "_ungetch", ptr: Ptr(crate::ucrt::conio::_ungetch as *const ()) },
    Export { name: "is_wctype", ptr: Ptr(crate::msvcrt::legacy_wctype::crtdll::is_wctype as *const ()) },
    Export { name: "isleadbyte", ptr: Ptr(crate::ucrt::locale::isleadbyte as *const ()) },
    Export { name: "_matherr", ptr: Ptr(crt_matherr as *const ()) },
    Export { name: "_heapset", ptr: Ptr(crt_heapset as *const ()) },
    Export { name: "_seterrormode", ptr: Ptr(crate::ucrt::process::_seterrormode as *const ()) },
    Export { name: "_loaddll", ptr: Ptr(crate::ucrt::process::_loaddll as *const ()) },
    Export { name: "_unloaddll", ptr: Ptr(crate::ucrt::process::_unloaddll as *const ()) },
    Export { name: "_getdllprocaddr", ptr: Ptr(crate::ucrt::process::_getdllprocaddr as *const ()) },
    Export { name: "_searchenv", ptr: Ptr(crate::msvcrt::validation::_searchenv as *const ()) },
    Export { name: "_findfirst", ptr: Ptr(crate::ucrt::env::legacy_stats::_findfirst32 as *const ()) },
    Export { name: "_findnext", ptr: Ptr(crate::ucrt::env::legacy_stats::_findnext32 as *const ()) },
    Export { name: "_findclose", ptr: Ptr(crate::ucrt::env::legacy_stats::_findclose as *const ()) },
    Export { name: "_cwait", ptr: Ptr(crate::ucrt::process::_cwait as *const ()) },
    Export { name: "_spawnv", ptr: Ptr(crate::msvcrt::process::_spawnv as *const ()) },
    Export { name: "_spawnve", ptr: Ptr(crate::msvcrt::process::_spawnve as *const ()) },
    Export { name: "_spawnvp", ptr: Ptr(crate::msvcrt::process::_spawnvp as *const ()) },
    Export { name: "_spawnvpe", ptr: Ptr(crate::msvcrt::process::_spawnvpe as *const ()) },
    Export { name: "_execv", ptr: Ptr(crate::msvcrt::process::_execv as *const ()) },
    Export { name: "_execve", ptr: Ptr(crate::msvcrt::process::_execve as *const ()) },
    Export { name: "_execvp", ptr: Ptr(crate::msvcrt::process::_execvp as *const ()) },
    Export { name: "_execvpe", ptr: Ptr(crate::msvcrt::process::_execvpe as *const ()) },

    // Wine 12.0-rc2 dlls/msvcrt/mbcs.c. Preserve DBCS boundaries in the legacy CRT too.
    Export { name: "_mbclen", ptr: Ptr(crate::ucrt::string::_mbclen as *const ()) },
    Export { name: "_mbccpy", ptr: Ptr(crate::ucrt::string::_mbccpy as *const ()) },
    Export { name: "_mbbtype", ptr: Ptr(crate::ucrt::locale::_mbbtype as *const ()) },
    Export { name: "_mbsbtype", ptr: Ptr(crate::msvcrt::collate::_mbsbtype as *const ()) },
    Export { name: "_mbscat", ptr: Ptr(crate::ucrt::string::strcat as *const ()) },
    Export { name: "_mbschr", ptr: Ptr(crate::ucrt::string::_mbschr as *const ()) },
    Export { name: "_mbscpy", ptr: Ptr(crate::ucrt::string::strcpy as *const ()) },
    Export { name: "_mbscspn", ptr: Ptr(crate::ucrt::string::_mbscspn as *const ()) },
    Export { name: "_mbsdec", ptr: Ptr(crate::ucrt::string::_mbsdec as *const ()) },
    Export { name: "_mbsdup", ptr: Ptr(crate::ucrt::string::_mbsdup as *const ()) },
    Export { name: "_mbsicmp", ptr: Ptr(crate::ucrt::string::_mbsicmp as *const ()) },
    Export { name: "_mbsinc", ptr: Ptr(crate::ucrt::string::_mbsinc as *const ()) },
    Export { name: "_mbslen", ptr: Ptr(crate::ucrt::string::_mbslen as *const ()) },
    Export { name: "_mbslwr", ptr: Ptr(crate::ucrt::string::_mbslwr as *const ()) },
    Export { name: "_mbsnbcat", ptr: Ptr(crate::ucrt::string::_mbsnbcat as *const ()) },
    Export { name: "_mbsnbcmp", ptr: Ptr(crate::ucrt::string::_mbsnbcmp as *const ()) },
    Export { name: "_mbsnbcnt", ptr: Ptr(crate::ucrt::string::_mbsnbcnt as *const ()) },
    Export { name: "_mbsnbcpy", ptr: Ptr(crate::ucrt::string::_mbsnbcpy as *const ()) },
    Export { name: "_mbsnbicmp", ptr: Ptr(crate::ucrt::string::_mbsnbicmp as *const ()) },
    Export { name: "_mbsnbset", ptr: Ptr(crate::ucrt::string::_mbsnbset as *const ()) },
    Export { name: "_mbsncat", ptr: Ptr(crate::ucrt::string::_mbsncat as *const ()) },
    Export { name: "_mbsnccnt", ptr: Ptr(crate::ucrt::string::_mbsnccnt as *const ()) },
    Export { name: "_mbsncmp", ptr: Ptr(crate::ucrt::string::_mbsncmp as *const ()) },
    Export { name: "_mbsncpy", ptr: Ptr(crate::ucrt::string::_mbsncpy as *const ()) },
    Export { name: "_mbsnextc", ptr: Ptr(crate::ucrt::string::_mbsnextc as *const ()) },
    Export { name: "_mbsnicmp", ptr: Ptr(crate::ucrt::string::_mbsnicmp as *const ()) },
    Export { name: "_mbsninc", ptr: Ptr(crate::ucrt::string::_mbsninc as *const ()) },
    Export { name: "_mbsnset", ptr: Ptr(crate::ucrt::string::_mbsnset as *const ()) },
    Export { name: "_mbspbrk", ptr: Ptr(crate::ucrt::string::_mbspbrk as *const ()) },
    Export { name: "_mbsrchr", ptr: Ptr(crate::ucrt::string::_mbsrchr as *const ()) },
    Export { name: "_mbsrev", ptr: Ptr(crate::ucrt::string::_mbsrev as *const ()) },
    Export { name: "_mbsset", ptr: Ptr(crate::ucrt::string::_mbsset as *const ()) },
    Export { name: "_mbsspn", ptr: Ptr(crate::ucrt::string::_mbsspn as *const ()) },
    Export { name: "_mbsspnp", ptr: Ptr(crate::ucrt::string::_mbsspnp as *const ()) },
    Export { name: "_mbsstr", ptr: Ptr(crate::ucrt::mbcs::pre80::_mbsstr as *const ()) },
    Export { name: "_mbstok", ptr: Ptr(crate::ucrt::string::_mbstok as *const ()) },
    Export { name: "_mbsupr", ptr: Ptr(crate::ucrt::string::_mbsupr as *const ()) },
    Export { name: "_ismbbkana", ptr: Ptr(crate::ucrt::locale::_ismbbkana as *const ()) },
    Export { name: "_ismbblead", ptr: Ptr(crate::ucrt::locale::_ismbblead as *const ()) },
    Export { name: "_ismbbtrail", ptr: Ptr(crate::ucrt::locale::_ismbbtrail as *const ()) },
    Export { name: "_ismbcalpha", ptr: Ptr(crate::ucrt::locale::_ismbcalpha as *const ()) },
    Export { name: "_ismbcdigit", ptr: Ptr(crate::ucrt::locale::_ismbcdigit as *const ()) },
    Export { name: "_ismbchira", ptr: Ptr(crate::ucrt::locale::_ismbchira as *const ()) },
    Export { name: "_ismbckata", ptr: Ptr(crate::ucrt::locale::_ismbckata as *const ()) },
    Export { name: "_ismbcl0", ptr: Ptr(crate::ucrt::locale::_ismbcl0 as *const ()) },
    Export { name: "_ismbcl1", ptr: Ptr(crate::ucrt::locale::_ismbcl1 as *const ()) },
    Export { name: "_ismbcl2", ptr: Ptr(crate::ucrt::locale::_ismbcl2 as *const ()) },
    Export { name: "_ismbclegal", ptr: Ptr(crate::ucrt::locale::_ismbclegal as *const ()) },
    Export { name: "_ismbclower", ptr: Ptr(crate::ucrt::locale::_ismbclower as *const ()) },
    Export { name: "_ismbcprint", ptr: Ptr(crate::ucrt::locale::_ismbcprint as *const ()) },
    Export { name: "_ismbcspace", ptr: Ptr(crate::ucrt::locale::_ismbcspace as *const ()) },
    Export { name: "_ismbcsymbol", ptr: Ptr(crate::ucrt::locale::_ismbcsymbol as *const ()) },
    Export { name: "_ismbcupper", ptr: Ptr(crate::ucrt::locale::_ismbcupper as *const ()) },
    Export { name: "_ismbslead", ptr: Ptr(crate::msvcrt::collate::_ismbslead as *const ()) },
    Export { name: "_ismbstrail", ptr: Ptr(crate::msvcrt::collate::_ismbstrail as *const ()) },
    Export { name: "_mbbtombc", ptr: Ptr(crate::ucrt::locale::_mbbtombc as *const ()) },
    Export { name: "_mbcjistojms", ptr: Ptr(crate::ucrt::locale::_mbcjistojms as *const ()) },
    Export { name: "_mbcjmstojis", ptr: Ptr(crate::ucrt::locale::_mbcjmstojis as *const ()) },
    Export { name: "_mbctohira", ptr: Ptr(crate::ucrt::locale::_mbctohira as *const ()) },
    Export { name: "_mbctokata", ptr: Ptr(crate::ucrt::locale::_mbctokata as *const ()) },
    Export { name: "_mbctolower", ptr: Ptr(crate::ucrt::string::_mbctolower as *const ()) },
    Export { name: "_mbctombb", ptr: Ptr(crate::ucrt::locale::_mbctombb as *const ()) },
    Export { name: "_mbctoupper", ptr: Ptr(crate::ucrt::string::_mbctoupper as *const ()) },
];

#[cfg(test)]
mod tests {
    use crate::msvcrt::print::pre80::{sprintf_args as sprintf_impl, swprintf_args as swprintf_impl};
    use crate::msvcrt::scan::tests::swscanf_impl;
    use super::*;

    #[test]
    fn heapset_reports_unavailable_fill_and_preserves_check_errors() {
        use crate::ucrt::errno;
        let saved = errno::get();
        for dll in ["crtdll.dll", "msvcrt.dll", "msvcr120.dll"] {
            type Set = unsafe extern "win64" fn(u32) -> i32;
            let set: Set = unsafe { std::mem::transmute(crate::lookup(dll, "_heapset").unwrap()) };
            errno::set(0);
            assert_eq!(unsafe { set(0x10ab) }, -2);
            assert_eq!(errno::get(), errno::ENOSYS);
        }
        for error in [-1, -3, -4] {
            errno::set(0);
            assert_eq!(heapset_result(error), error);
            assert_eq!(errno::get(), errno::ENOSYS);
        }
        errno::set(saved);
    }

    #[test]
    fn legacy_wide_formats_preserve_byte_and_wchar_widths() {
        let fmt: Vec<u16> = "%s %S\0".encode_utf16().collect();
        let wide: Vec<u16> = "ab\0".encode_utf16().collect();
        let narrow = *b"cd\0\0";
        let mut output = [0xaaaa_u16; 8];
        let print = [
            output.as_mut_ptr() as u64, fmt.as_ptr() as u64,
            wide.as_ptr() as u64, narrow.as_ptr() as u64,
        ];
        assert_eq!(unsafe { swprintf_impl(print.as_ptr()) }, 5);
        assert_eq!(output, [97, 98, 32, 99, 100, 0, 0xaaaa, 0xaaaa]);

        let mut out_wide = [0xaaaa_u16; 4];
        let mut out_bytes = [0xcc_u8; 8];
        let scan = [
            output.as_ptr() as u64, fmt.as_ptr() as u64,
            out_wide.as_mut_ptr() as u64, out_bytes.as_mut_ptr() as u64,
        ];
        assert_eq!(unsafe { swscanf_impl(scan.as_ptr()) }, 2);
        assert_eq!(out_wide, [97, 98, 0, 0xaaaa]);
        assert_eq!(out_bytes, [99, 100, 0, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc]);
    }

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
            let p = crate::ucrt::cvt::ecvt(-123.45, 5, &mut dp, &mut sg);
            let s = std::ffi::CStr::from_ptr(p.cast()).to_str().unwrap();
            assert_eq!(s, "12345");
            assert_eq!(dp, 3);
            assert_eq!(sg, 1);

            let mut gbuf = [0u8; 32];
            crate::msvcrt::numeric::gcvt(42.5, 4, gbuf.as_mut_ptr());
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
            let res = crate::ucrt::temp::_mktemp(tmpl.as_mut_ptr());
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

            // The entry at nerr is the fallback used for unrecognized errno values.
            let nerr = crate::lookup("crtdll.dll", "_sys_nerr_dll").unwrap().cast::<i32>();
            let list = crate::lookup("crtdll.dll", "_sys_errlist").unwrap().cast::<*const u8>();
            assert_eq!(nerr, crate::ucrt::errno::__sys_nerr());
            assert_eq!(list, crate::ucrt::errno::__sys_errlist());
            let count = nerr.read_unaligned() as usize + 1;
            assert_eq!(count, crate::ucrt::errno::MESSAGES.len());
            for i in 0..count {
                let p = list.add(i).read_unaligned();
                assert!(!p.is_null());
                let s = std::ffi::CStr::from_ptr(p.cast()).to_str().unwrap();
                assert_eq!(s, crate::ucrt::errno::MESSAGES[i]);
            }
        }
    }
}
