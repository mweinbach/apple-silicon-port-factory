// Ported from Wine 11.23 dlls/msvcr120/ (LGPL-2.1-or-later)
//! `msvcr120.dll` — Visual C++ 2013 (MSVC 12.0) C Runtime & Concurrency Runtime.
//!
//! Core C, heap, stdio, string, math, locale, and time exports forward directly to
//! `crate::ucrt`, `crate::msvcrt`, `crate::misc::vcruntime140`, `crate::misc::crtdll`,
//! and `crate::misc::msvcm80`. `Concurrency::*` runtime exports forward to
//! `crate::misc::concrt140`. MSVCR120-specific APIs (`__crtCreateSymbolicLinkW` /
//! `_crtCreateSymbolicLinkW`, `_set_FMA3_enable`, `__crt*` WinRT/CRT wrappers,
//! `std::exception` / `type_info` / `bad_cast` / `bad_typeid` / `__non_rtti_object`,
//! C99 complex/float math, and Concurrency cancellation/task helpers) live here.

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use std::ptr;
use std::sync::atomic::{AtomicI32, Ordering};

use crate::kernel32::file::CreateSymbolicLinkW;
use crate::kernel32::threads::GetCurrentThreadId;
use crate::{Export, Ptr};

pub static ORDINALS: &[(u16, &str)] = &[];

macro_rules! crtdll_bridge_ptr {
    ($f:ident) => {{
        #[cfg(target_arch = "aarch64")]
        let p = super::crtdll::$f::bridge as *const ();
        #[cfg(not(target_arch = "aarch64"))]
        let p = super::crtdll::$f as *const ();
        p
    }};
}

// Wine 12.0-rc2 dlls/msvcr120/msvcr120.spec local locale aliases.
// @exports __free_locale
pub(crate) use crate::ucrt::locale::_free_locale as __free_locale;
// @exports __create_locale __get_current_locale
pub(crate) use crate::ucrt::locale::legacy_layout::msvcr120::{
    _create_locale as __create_locale, _get_current_locale as __get_current_locale,
};

// @exports _get_output_format _set_output_format _heapadd _swprintf _vswprintf
pub(crate) use crate::msvcrt::compat::msvcr120_set_output_format as _set_output_format;
pub(crate) use crate::msvcrt::{_get_output_format, _heapadd};
pub(crate) use crate::msvcrt::print::{swprintf as _swprintf, vswprintf as _vswprintf};

// @exports _resetstkoflw
pub(crate) use crate::ucrt::runtime::_resetstkoflw;
// @exports _abnormal_termination
pub(crate) use crate::misc::vcruntime140::abnormal_termination as _abnormal_termination;

// VC8 through VC12 return NULL when no CRT debug reporting callback is
// available (Wine 12.0-rc2 dlls/msvcrt/misc.c, Copyright 2000 Jon Griffiths).
// The release CRT never dereferences either caller-owned argument.
pub unsafe extern "win64" fn _CRT_RTC_INIT(
    first: *mut std::ffi::c_void,
    second: *mut std::ffi::c_void,
    a: i32,
    b: i32,
    c: i32,
) -> *mut std::ffi::c_void {
    log::trace!("CRT RTC initialization ({first:p}, {second:p}, {a}, {b}, {c}) without debug reporting");
    ptr::null_mut()
}

// @exports _CRT_RTC_INITW
pub(crate) use self::_CRT_RTC_INIT as _CRT_RTC_INITW;

// @exports __NLG_Dispatch2 __NLG_Return2
pub(crate) use crate::misc::vcruntime140::{__NLG_Dispatch2, __NLG_Return2};

// @exports _get_purecall_handler _get_unexpected _setjmpex
pub(crate) use crate::misc::vcruntime140::{
    _get_purecall_handler, _get_unexpected, __intrinsic_setjmpex as _setjmpex,
};

// @exports __swprintf_l __vswprintf_l _fprintf_l _fprintf_p _fprintf_p_l _fprintf_s_l _fwprintf_l _fwprintf_p
// @exports _fwprintf_p_l _fwprintf_s_l _printf_l _printf_p _printf_p_l _printf_s_l _scprintf _scprintf_l
// @exports _scprintf_p _scprintf_p_l _scwprintf _scwprintf_l _scwprintf_p _scwprintf_p_l _snprintf_c
// @exports _snprintf_c_l _snprintf_l _snprintf_s _snprintf_s_l _snwprintf_l _snwprintf_s _snwprintf_s_l
// @exports _sprintf_l _sprintf_p _sprintf_p_l _sprintf_s_l _swprintf_c _swprintf_c_l _swprintf_p
// @exports _swprintf_p_l _swprintf_s_l _vfprintf_l _vfprintf_p _vfprintf_p_l _vfprintf_s_l _vfwprintf_l
// @exports _vfwprintf_p _vfwprintf_p_l _vfwprintf_s_l _vprintf_l _vprintf_p _vprintf_p_l _vprintf_s_l
// @exports _vscprintf _vscprintf_l _vscprintf_p _vscprintf_p_l _vscwprintf _vscwprintf_l _vscwprintf_p
// @exports _vscwprintf_p_l _vsnprintf_c _vsnprintf_c_l _vsnprintf_l _vsnprintf_s _vsnprintf_s_l _vsnwprintf_l
// @exports _vsnwprintf_s _vsnwprintf_s_l _vsprintf_l _vsprintf_p _vsprintf_p_l _vsprintf_s_l _vswprintf_c
// @exports _vswprintf_c_l _vswprintf_l _vswprintf_p _vswprintf_p_l _vswprintf_s_l _vwprintf_l _vwprintf_p
// @exports _vwprintf_p_l _vwprintf_s_l _wprintf_l _wprintf_p _wprintf_p_l _wprintf_s_l
pub(crate) use crate::msvcrt::print::{
    __swprintf_l, __vswprintf_l, _fprintf_l, _fprintf_p, _fprintf_p_l, _fprintf_s_l, _fwprintf_l,
    _fwprintf_p, _fwprintf_p_l, _fwprintf_s_l, _printf_l, _printf_p, _printf_p_l, _printf_s_l,
    _scprintf, _scprintf_l, _scprintf_p, _scprintf_p_l, _scwprintf, _scwprintf_l, _scwprintf_p,
    _scwprintf_p_l, _snprintf_c, _snprintf_c_l, _snprintf_l, _snprintf_s, _snprintf_s_l, _snwprintf_l,
    _snwprintf_s, _snwprintf_s_l, _sprintf_l, _sprintf_p, _sprintf_p_l, _sprintf_s_l, _swprintf_c,
    _swprintf_c_l, _swprintf_p, _swprintf_p_l, _swprintf_s_l, _vfprintf_l, _vfprintf_p, _vfprintf_p_l,
    _vfprintf_s_l, _vfwprintf_l, _vfwprintf_p, _vfwprintf_p_l, _vfwprintf_s_l, _vprintf_l, _vprintf_p,
    _vprintf_p_l, _vprintf_s_l, _vscprintf, _vscprintf_l, _vscprintf_p, _vscprintf_p_l, _vscwprintf,
    _vscwprintf_l, _vscwprintf_p, _vscwprintf_p_l, _vsnprintf_c, _vsnprintf_c_l, _vsnprintf_l,
    _vsnprintf_s, _vsnprintf_s_l, _vsnwprintf_l, _vsnwprintf_s, _vsnwprintf_s_l, _vsprintf_l,
    _vsprintf_p, _vsprintf_p_l, _vsprintf_s_l, _vswprintf_c, _vswprintf_c_l, _vswprintf_l, _vswprintf_p,
    _vswprintf_p_l, _vswprintf_s_l, _vwprintf_l, _vwprintf_p, _vwprintf_p_l, _vwprintf_s_l, _wprintf_l,
    _wprintf_p, _wprintf_p_l, _wprintf_s_l,
};

// @exports _fscanf_l _fscanf_s_l _fwscanf_l _fwscanf_s_l _scanf_l _scanf_s_l _snscanf _snscanf_l _snscanf_s
// @exports _snscanf_s_l _snwscanf _snwscanf_l _snwscanf_s _snwscanf_s_l _sscanf_l _sscanf_s_l _swscanf_l
// @exports _swscanf_s_l _wscanf_l _wscanf_s_l fwscanf fwscanf_s vfscanf vfscanf_s vfwscanf vfwscanf_s vscanf
// @exports vscanf_s vsscanf_s vswscanf_s vwscanf vwscanf_s wscanf wscanf_s
pub(crate) use crate::msvcrt::scan::{
    _fscanf_l, _fscanf_s_l, _fwscanf_l, _fwscanf_s_l, _scanf_l, _scanf_s_l, _snscanf, _snscanf_l,
    _snscanf_s, _snscanf_s_l, _snwscanf, _snwscanf_l, _snwscanf_s, _snwscanf_s_l, _sscanf_l,
    _sscanf_s_l, _swscanf_l, _swscanf_s_l, _wscanf_l, _wscanf_s_l, fwscanf, fwscanf_s, vfscanf,
    vfscanf_s, vfwscanf, vfwscanf_s, vscanf, vscanf_s, vsscanf_s, vswscanf_s, vwscanf, vwscanf_s,
    wscanf, wscanf_s,
};

// Wine 12.0-rc2 dlls/msvcrt/misc.c, Copyright 2000 Jon Griffiths.
// LGPL-2.1-or-later. The Win64 va_list is a pointer to the next slot.
pub unsafe extern "win64" fn _vacopy(dest: *mut *const u8, src: *const u8) {
    if !dest.is_null() {
        dest.write_unaligned(src);
    }
}

// These Win64 entries use the Concurrency Runtime ABI checked against
// Wine 12.0-rc2 dlls/msvcrt/concurrency.c and the corresponding decorated
// names in msvcr120.spec. Publish the actual function addresses, preserving
// hidden result slots, narrow returns and the scheduler-policy varargs
// thunk. The former integer-only calls through a u64 prototype lost these
// constraints and could silently return zero on an invalid target.
pub(super) const fn shared_concrt(name: &str) -> Ptr {
    let entries = super::concrt140::EXTRA_EXPORTS;
    let wanted = name.as_bytes();
    let mut i = 0;
    while i < entries.len() {
        let candidate = entries[i].name.as_bytes();
        if candidate.len() == wanted.len() {
            let mut pos = 0;
            while pos < wanted.len() && wanted[pos] == candidate[pos] {
                pos += 1;
            }
            if pos == wanted.len() {
                return entries[i].ptr;
            }
        }
        i += 1;
    }
    panic!("missing reviewed Concurrency Runtime entry");
}

// ---------------------------------------------------------------------------
// Data exports & global state
// ---------------------------------------------------------------------------

static FMA3_ENABLED: AtomicI32 = AtomicI32::new(0);

// ---------------------------------------------------------------------------
// MSVCR120-specific CRT / WinRT / FMA3 / Symlink exports
// ---------------------------------------------------------------------------

// Wine 12.0-rc2 dlls/msvcrt/except.c and msvcr120.spec declare a
// single-record handler here. Keep VCRUNTIME's extra BOOLEAN out of this ABI.
unsafe extern "win64" fn m120_destruct_exception_object(record: *mut crate::unwind::ExceptionRecord) {
    super::vcruntime140::destruct_exception_object(record);
}

unsafe extern "win64" fn m120_crt_create_symlink_w(
    link: *const u16,
    target: *const u16,
    flags: u32,
) -> u8 {
    CreateSymbolicLinkW(link, target, flags)
}

unsafe extern "win64" fn m120_set_fma3_enable(flag: i32) -> i32 {
    let v = i32::from(flag != 0 && crate::ucrt::math::fma3_available());
    FMA3_ENABLED.store(v, Ordering::Release);
    v
}

unsafe extern "win64" fn m120_get_fma3_enable() -> i32 {
    FMA3_ENABLED.load(Ordering::Acquire)
}

unsafe extern "win64" fn m120_crt_is_packaged_app() -> i32 {
    0
}

unsafe extern "win64" fn m120_debugger_hook(_reserved: i32) {}

// ---------------------------------------------------------------------------
// `std::exception`, `bad_cast`, `bad_typeid`, `__non_rtti_object`, `type_info`
// ---------------------------------------------------------------------------

use crate::msvcrt::cxx;
pub(crate) use cxx::register_static_vtables;

// ---------------------------------------------------------------------------
// Concurrency `_Cancellation_beacon` & `_StructuredTaskCollection` helpers
// ---------------------------------------------------------------------------

unsafe extern "win64" fn m120_concrt_tid() -> i32 {
    GetCurrentThreadId() as i32
}

use crate::msvcrt::tasks::{
    m120_cancel_beacon_confirm, m120_cancel_beacon_ctor, m120_cancel_beacon_dtor, m120_chore_check,
    m120_stc_abort, m120_stc_cancel, m120_stc_ctor, m120_stc_dtor, m120_stc_is_canceling,
    m120_stc_run_and_wait, m120_stc_schedule, m120_stc_schedule_loc,
};

// @exports sprintf_s swprintf_s
pub use crate::msvcrt::print::{sprintf_s, swprintf_s};
// @exports scanf_s fscanf_s sscanf_s swscanf_s
pub use crate::msvcrt::scan::{scanf_s, fscanf_s, sscanf_s, swscanf_s};

// ---------------------------------------------------------------------------
// C99 complex, float math (`win64_bridge!`) and `fenv`
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Dcomplex {
    val: [f64; 2],
}

unsafe extern "win64" fn m120_cbuild(out: *mut Dcomplex, r: f64, i: f64) -> *mut Dcomplex {
    if !out.is_null() {
        ptr::write_unaligned(out, Dcomplex { val: [r, i] });
    }
    out
}
crate::win64_bridge!(fn m120_cbuild(*mut Dcomplex, f64, f64) -> *mut Dcomplex);

unsafe extern "win64" fn m120_fcbuild(r: f32, i: f32) -> u64 {
    (r.to_bits() as u64) | ((i.to_bits() as u64) << 32)
}
crate::win64_bridge!(fn m120_fcbuild(f32, f32) -> u64);

unsafe extern "win64" fn m120_creal(z: *const Dcomplex) -> f64 {
    if z.is_null() { 0.0 } else { ptr::read_unaligned(z).val[0] }
}
crate::win64_bridge!(fn m120_creal(*const Dcomplex) -> f64);

unsafe extern "win64" fn m120_crealf(z: u64) -> f32 {
    f32::from_bits(z as u32)
}
crate::win64_bridge!(fn m120_crealf(u64) -> f32);

unsafe extern "win64" fn m120_cimag(z: *const Dcomplex) -> f64 {
    if z.is_null() { 0.0 } else { ptr::read_unaligned(z).val[1] }
}
crate::win64_bridge!(fn m120_cimag(*const Dcomplex) -> f64);

unsafe extern "win64" fn m120_cimagf(z: u64) -> f32 {
    f32::from_bits((z >> 32) as u32)
}
crate::win64_bridge!(fn m120_cimagf(u64) -> f32);

unsafe extern "win64" fn m120_carg(z: *const Dcomplex) -> f64 {
    if z.is_null() {
        return 0.0;
    }
    let c = ptr::read_unaligned(z);
    c.val[1].atan2(c.val[0])
}
crate::win64_bridge!(fn m120_carg(*const Dcomplex) -> f64);

unsafe extern "win64" fn m120_cargf(z: u64) -> f32 {
    let r = f32::from_bits(z as u32);
    let i = f32::from_bits((z >> 32) as u32);
    i.atan2(r)
}
crate::win64_bridge!(fn m120_cargf(u64) -> f32);

unsafe extern "win64" fn m120_cexp(out: *mut Dcomplex, z: *const Dcomplex) -> *mut Dcomplex {
    crate::ucrt::math::cexp(out.cast(), z.cast()).cast()
}
crate::win64_bridge!(fn m120_cexp(*mut Dcomplex, *const Dcomplex) -> *mut Dcomplex);

unsafe extern "win64" fn m120_chgsignf(x: f32) -> f32 {
    f32::from_bits(x.to_bits() ^ 0x8000_0000)
}
crate::win64_bridge!(fn m120_chgsignf(f32) -> f32);

unsafe extern "win64" fn m120_acoshf(x: f32) -> f32 { x.acosh() }
crate::win64_bridge!(fn m120_acoshf(f32) -> f32);

unsafe extern "win64" fn m120_asinhf(x: f32) -> f32 { x.asinh() }
crate::win64_bridge!(fn m120_asinhf(f32) -> f32);

unsafe extern "win64" fn m120_atanhf(x: f32) -> f32 { x.atanh() }
crate::win64_bridge!(fn m120_atanhf(f32) -> f32);

unsafe extern "win64" fn m120_erff(x: f32) -> f32 { crate::ucrt::math::erff(x) }
crate::win64_bridge!(fn m120_erff(f32) -> f32);

unsafe extern "win64" fn m120_erfcf(x: f32) -> f32 { crate::ucrt::math::erfcf(x) }
crate::win64_bridge!(fn m120_erfcf(f32) -> f32);

unsafe extern "win64" fn m120_lgammaf(x: f32) -> f32 { crate::ucrt::math::lgammaf(x) }
crate::win64_bridge!(fn m120_lgammaf(f32) -> f32);

unsafe extern "win64" fn m120_tgammaf(x: f32) -> f32 { crate::ucrt::math::tgammaf(x) }
crate::win64_bridge!(fn m120_tgammaf(f32) -> f32);

unsafe extern "win64" fn m120_fdimf(x: f32, y: f32) -> f32 {
    if x.is_nan() || y.is_nan() { f32::NAN } else if x > y { x - y } else { 0.0 }
}
crate::win64_bridge!(fn m120_fdimf(f32, f32) -> f32);

unsafe extern "win64" fn m120_logbf(x: f32) -> f32 { crate::ucrt::math::logbf(x) }
crate::win64_bridge!(fn m120_logbf(f32) -> f32);

unsafe extern "win64" fn m120_nexttowardf(x: f32, y: f64) -> f32 {
    crate::ucrt::math::nexttowardf(x, y)
}
crate::win64_bridge!(fn m120_nexttowardf(f32, f64) -> f32);

unsafe extern "win64" fn m120_remquo(x: f64, y: f64, quo: *mut i32) -> f64 {
    crate::ucrt::math::remquo_impl(x, y, quo)
}
crate::win64_bridge!(fn m120_remquo(f64, f64, *mut i32) -> f64);

unsafe extern "win64" fn m120_remquof(x: f32, y: f32, quo: *mut i32) -> f32 {
    crate::ucrt::math::remquof_impl(x, y, quo)
}
crate::win64_bridge!(fn m120_remquof(f32, f32, *mut i32) -> f32);

// ---------------------------------------------------------------------------
// Export table (all non-varargs exports; `sprintf_s`/`swprintf_s` from build.rs)
// ---------------------------------------------------------------------------

// @exports ___setlc_active_func ___unguarded_readlc_active_add_func
pub(crate) use crate::msvcrt::locale::{___setlc_active_func, ___unguarded_readlc_active_add_func};
// @exports _iswcsym_l _iswcsymf_l
pub(crate) use crate::msvcrt::legacy_wctype::msvcr120::{_iswcsym_l, _iswcsymf_l};

// @exports __p__mbcasemap _ismbbalnum _ismbbalnum_l _ismbbalpha _ismbbalpha_l _ismbbblank _ismbbblank_l
// @exports _ismbbgraph _ismbbgraph_l _ismbbkalnum _ismbbkalnum_l _ismbbkprint _ismbbkprint_l _ismbbkpunct
// @exports _ismbbkpunct_l _ismbbprint _ismbbprint_l _ismbbpunct _ismbbpunct_l _ismbcblank _ismbcblank_l
// @exports _mbsninc_l
pub(crate) use crate::ucrt::mbcs::{
    __p__mbcasemap, _ismbbalnum, _ismbbalnum_l, _ismbbalpha, _ismbbalpha_l, _ismbbblank, _ismbbblank_l,
    _ismbbgraph, _ismbbgraph_l, _ismbbkalnum, _ismbbkalnum_l, _ismbbkprint, _ismbbkprint_l,
    _ismbbkpunct, _ismbbkpunct_l, _ismbbprint, _ismbbprint_l, _ismbbpunct, _ismbbpunct_l, _ismbcblank,
    _ismbcblank_l, _mbsninc_l,
};
// @exports __CxxDetectRethrow __CxxExceptionFilter __CxxQueryExceptionSize __CxxRegisterExceptionObject
// @exports __CxxUnregisterExceptionObject
pub(crate) use crate::misc::vcruntime140::{
    __CxxDetectRethrow, __CxxExceptionFilter, __CxxQueryExceptionSize, __CxxRegisterExceptionObject,
    __CxxUnregisterExceptionObject,
};
// @exports cabs cabsf cabsl cacos cacosf cacosh cacoshf cacoshl cacosl cargl casin casinf casinh casinhf
// @exports casinhl casinl catan catanf catanh catanhf catanhl catanl ccos ccosf ccosh ccoshf ccoshl ccosl
// @exports cexpf cexpl cimagl clog clog10 clog10f clog10l clogf clogl conj conjf conjl cpow cpowf cpowl cproj
// @exports cprojf cprojl creall csin csinf csinh csinhf csinhl csinl csqrt csqrtf csqrtl ctan ctanf ctanh
// @exports ctanhf ctanhl ctanl norm normf norml
pub(crate) use crate::ucrt::complex::{
    cabs, cabsf, cabsl, cacos, cacosf, cacosh, cacoshf, cacoshl, cacosl, cargl, casin, casinf, casinh,
    casinhf, casinhl, casinl, catan, catanf, catanh, catanhf, catanhl, catanl, ccos, ccosf, ccosh,
    ccoshf, ccoshl, ccosl, cexpf, cexpl, cimagl, clog, clog10, clog10f, clog10l, clogf, clogl, conj,
    conjf, conjl, cpow, cpowf, cpowl, cproj, cprojf, cprojl, creall, csin, csinf, csinh, csinhf, csinhl,
    csinl, csqrt, csqrtf, csqrtl, ctan, ctanf, ctanh, ctanhf, ctanhl, ctanl, norm, normf, norml,
};

// @exports _mktemp_s _wmktemp _wmktemp_s _wtmpnam _wtmpnam_s _wtempnam
pub(crate) use crate::ucrt::temp::{
    m120_mktemp_s as _mktemp_s, _wmktemp, m120_wmktemp_s as _wmktemp_s,
    legacy_wtmpnam as _wtmpnam, m120_wtmpnam_s as _wtmpnam_s,
    _wtempnam,
};
// @exports _ungetch_nolock _ungetwch_nolock _ungetwch _putch_nolock _putwch_nolock _putwch
// @exports _getch_nolock _getwch_nolock _getwch _getche_nolock _getwche_nolock _getwche
pub(crate) use crate::ucrt::conio::{
    _ungetch_nolock, _ungetwch_nolock, _ungetwch, _putch_nolock, _putwch_nolock, _putwch,
    _getch_nolock, _getwch_nolock, _getwch, _getche_nolock, _getwche_nolock, _getwche,
};
// @exports _cgets _cgetws _cgets_s _cgetws_s
pub(crate) use crate::msvcrt::startup::vc120::{_cgets, _cgetws, _cgets_s, _cgetws_s};
// @exports _wsystem
pub(crate) use crate::ucrt::process::_wsystem;
// @exports _spawnl _spawnle _spawnlp _spawnlpe _wspawnl _wspawnle _wspawnlp _wspawnlpe _execl _execle _execlp
// @exports _execlpe _wexecl _wexecle _wexeclp _wexeclpe _wspawnv _wspawnve _wspawnvp _wspawnvpe _wexecv
// @exports _wexecve _wexecvp _wexecvpe
pub(crate) use crate::msvcrt::process::vc120::{
    _spawnl, _spawnle, _spawnlp, _spawnlpe, _wspawnl, _wspawnle, _wspawnlp, _wspawnlpe, _execl, _execle,
    _execlp, _execlpe, _wexecl, _wexecle, _wexeclp, _wexeclpe, _wspawnv, _wspawnve, _wspawnvp,
    _wspawnvpe, _wexecv, _wexecve, _wexecvp, _wexecvpe,
};
// @exports _wperror
pub(crate) use crate::ucrt::stdio::_wperror;
// @exports _invoke_watson _set_controlfp
pub(crate) use crate::ucrt::runtime::{_invoke_watson, _set_controlfp};
// @exports _lsearch_s
pub(crate) use crate::msvcrt::utility::vc120::_lsearch_s;
// @exports _get_printf_count_output _set_printf_count_output
pub(crate) use crate::ucrt::printf::{_get_printf_count_output, _set_printf_count_output};
// @exports __wcsncnt
pub(crate) use crate::ucrt::string::__wcsncnt;
// @exports _cprintf _cprintf_l _cprintf_p _cprintf_p_l _cprintf_s _cprintf_s_l _cwprintf _cwprintf_l
// @exports _cwprintf_p _cwprintf_p_l _cwprintf_s _cwprintf_s_l _vcprintf _vcprintf_l _vcprintf_p
// @exports _vcprintf_p_l _vcprintf_s _vcprintf_s_l _vcwprintf _vcwprintf_l _vcwprintf_p _vcwprintf_p_l
// @exports _vcwprintf_s _vcwprintf_s_l
pub(crate) use crate::msvcrt::print::{
    _cprintf, _cprintf_l, _cprintf_p, _cprintf_p_l, _cprintf_s, _cprintf_s_l, _cwprintf, _cwprintf_l,
    _cwprintf_p, _cwprintf_p_l, _cwprintf_s, _cwprintf_s_l, _vcprintf, _vcprintf_l, _vcprintf_p,
    _vcprintf_p_l, _vcprintf_s, _vcprintf_s_l, _vcwprintf, _vcwprintf_l, _vcwprintf_p, _vcwprintf_p_l,
    _vcwprintf_s, _vcwprintf_s_l,
};
// @exports _cscanf _cscanf_l _cscanf_s _cscanf_s_l _cwscanf _cwscanf_l _cwscanf_s _cwscanf_s_l
pub(crate) use crate::msvcrt::scan::{
    _cscanf, _cscanf_l, _cscanf_s, _cscanf_s_l, _cwscanf, _cwscanf_l, _cwscanf_s, _cwscanf_s_l,
};

// Windows unsigned long stays 32-bit on x64. Preserve the original
// Win32 error alongside its CRT translation in this thread's data.
pub unsafe extern "win64" fn _dosmaperr(code: u32) {
    crate::ucrt::process::dosmaperr(code);
}

// @exports __STRINGTOLD _atoldbl _atoldbl_l __STRINGTOLD_L
pub(crate) use crate::msvcrt::numeric::vc120::{__STRINGTOLD, _atoldbl, _atoldbl_l, __STRINGTOLD_L};
// @exports __CppXcptFilter
pub(crate) use crate::ucrt::runtime::_seh_filter_dll as __CppXcptFilter;
// @exports _getsystime __crtGetDateFormatEx __crtGetTimeFormatEx __crtEnumSystemLocalesEx
pub(crate) use crate::msvcrt::systime::{
    vc_getsystime as _getsystime, __crtGetDateFormatEx, __crtGetTimeFormatEx, __crtEnumSystemLocalesEx,
};
// @exports __crtGetFileInformationByHandleEx __crtSetFileInformationByHandle
pub(crate) use crate::kernel32::file::{
    GetFileInformationByHandleEx as __crtGetFileInformationByHandleEx,
    SetFileInformationByHandle as __crtSetFileInformationByHandle,
};

// @exports _freea
pub(crate) use crate::msvcrt::alloc::_freea;
// @exports _GetImageBase _GetThrowImageBase _SetImageBase _SetThrowImageBase __GetPlatformExceptionInfo
// @exports __FrameUnwindFilter
pub(crate) use crate::misc::vcruntime140::{
    _GetImageBase, _GetThrowImageBase, _SetImageBase, _SetThrowImageBase, __GetPlatformExceptionInfo,
    __FrameUnwindFilter,
};

// @exports _ecvt_s _fcvt_s
pub(crate) use crate::ucrt::cvt::{_ecvt_s, _fcvt_s};
// @exports _gcvt_s
pub(crate) use crate::msvcrt::numeric::_gcvt_s;

// @exports __lconv_init
pub(crate) use crate::ucrt::locale::__initialize_lconv_for_unsigned_char as __lconv_init;
// @exports _except1 _fpieee_flt
pub(crate) use crate::ucrt::math::{_except1, _fpieee_flt};
// @exports __BuildCatchObject __BuildCatchObjectHelper __TypeMatch
pub(crate) use crate::ucrt::cxx::{__BuildCatchObject, __BuildCatchObjectHelper, __TypeMatch};

// @exports _local_unwind
pub(crate) use crate::misc::vcruntime140::_local_unwind;

// @exports _cputws
pub(crate) use crate::msvcrt::startup::vc120::_cputws;

// @exports __report_gsfailure
pub(crate) use crate::msvcrt::startup::__report_gsfailure;

// @exports _getws _getws_s _putws _umask_s _strerror_s
pub(crate) use crate::msvcrt::validation::vc120::{_getws, _getws_s, _putws, _umask_s, _strerror_s};

// @exports _mbsnbset_s _mbsnbset_s_l _mbsncat_s _mbsncat_s_l _mbsncoll _mbsncoll_l _mbsnicoll _mbsnicoll_l
// @exports _mbsnset_s _mbsnset_s_l _mbsset_s _mbsset_s_l _mbsstr_l _mbstrnlen _mbstrnlen_l
pub(crate) use crate::ucrt::mbcs::legacy::{
    _mbsnbset_s, _mbsnbset_s_l, _mbsncat_s, _mbsncat_s_l, _mbsncoll, _mbsncoll_l, _mbsnicoll,
    _mbsnicoll_l, _mbsnset_s, _mbsnset_s_l, _mbsset_s, _mbsset_s_l, _mbsstr_l, _mbstrnlen, _mbstrnlen_l,
};

// @exports _setsystime
pub(crate) use crate::ucrt::time::_setsystime;

// @exports _strset_s
pub(crate) use crate::msvcrt::secure::vc120::_strset_s;

// @exports _findfirst32i64 _findnext32i64 _wfindfirst32i64 _wfindnext32i64
pub(crate) use crate::ucrt::env::vc_stats::{
    _findfirst32i64, _findnext32i64, _wfindfirst32i64, _wfindnext32i64,
};

pub static EXTRA_EXPORTS: &[Export] = &[
    Export { name: "?CreateResourceManager@Concurrency@@YAPEAUIResourceManager@1@XZ", ptr: Ptr(super::concrt140::manager::vc12 as *const ()) },
    Export { name: "?_Destroy@_CancellationTokenState@details@Concurrency@@EEAAXXZ", ptr: Ptr(super::concrt140::cancellation::destroy as *const ()) },
    Export { name: "?_CleanupToken@_StructuredTaskCollection@details@Concurrency@@AEAAXXZ", ptr: shared_concrt("?_CleanupToken@_StructuredTaskCollection@details@Concurrency@@AEAAXXZ") },
    Export { name: "?_ConcRT_CoreAssert@details@Concurrency@@YAXPEBD0H@Z", ptr: Ptr(super::concrt140::diagnostic::core_assert::<120> as *const ()) },
    Export { name: "?_ConcRT_Assert@details@Concurrency@@YAXPEBD0H@Z", ptr: Ptr(super::concrt140::diagnostic::assertion::<120> as *const ()) },
    Export { name: "?_ConcRT_DumpMessage@details@Concurrency@@YAXPEB_WZZ", ptr: Ptr(super::concrt140::diagnostic::dump_message as *const ()) },
    Export { name: "?_ConcRT_Trace@details@Concurrency@@YAXHPEB_WZZ", ptr: shared_concrt("?_ConcRT_Trace@details@Concurrency@@YAXHPEB_WZZ") },
    Export { name: "??0_Interruption_exception@details@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(crate::msvcrt::cxx::interruption_ctor as *const ()) },
    Export { name: "??0_Interruption_exception@details@Concurrency@@QEAA@XZ", ptr: Ptr(crate::msvcrt::cxx::interruption_default as *const ()) },
    Export { name: "?_SetUnobservedExceptionHandler@details@Concurrency@@YAXP6AXXZ@Z", ptr: Ptr(crate::msvcrt::handlers::set_unobserved::<1> as *const ()) },
    Export { name: "?_ReportUnobservedException@details@Concurrency@@YAXXZ", ptr: Ptr(crate::msvcrt::handlers::report_unobserved::<1> as *const ()) },
    Export { name: "?DisableTracing@Concurrency@@YAJXZ", ptr: shared_concrt("?DisableTracing@Concurrency@@YAJXZ") },
    Export { name: "?EnableTracing@Concurrency@@YAJXZ", ptr: shared_concrt("?EnableTracing@Concurrency@@YAJXZ") },
    Export { name: "?_Current_node@location@Concurrency@@SA?AV12@XZ", ptr: shared_concrt("?_Current_node@location@Concurrency@@SA?AV12@XZ") },
    Export { name: "?_GetConcRTTraceInfo@Concurrency@@YAPEBU_CONCRT_TRACE_INFO@details@1@XZ", ptr: shared_concrt("?_GetConcRTTraceInfo@Concurrency@@YAPEBU_CONCRT_TRACE_INFO@details@1@XZ") },
    Export { name: "?_Oversubscribe@_Context@details@Concurrency@@SAX_N@Z", ptr: shared_concrt("?_Oversubscribe@_Context@details@Concurrency@@SAX_N@Z") },
    Export { name: "?current@location@Concurrency@@SA?AV12@XZ", ptr: shared_concrt("?current@location@Concurrency@@SA?AV12@XZ") },
    Export { name: "?set_task_execution_resources@Concurrency@@YAXGPEAU_GROUP_AFFINITY@@@Z", ptr: shared_concrt("?set_task_execution_resources@Concurrency@@YAXGPEAU_GROUP_AFFINITY@@@Z") },
    Export { name: "?set_task_execution_resources@Concurrency@@YAX_K@Z", ptr: shared_concrt("?set_task_execution_resources@Concurrency@@YAX_K@Z") },
    Export { name: "?from_numa_node@location@Concurrency@@SA?AV12@G@Z", ptr: Ptr(super::concrt140::legacy_from_numa_node as *const ()) },
    Export { name: "??0_TaskCollection@details@Concurrency@@QEAA@PEAV_CancellationTokenState@12@@Z", ptr: shared_concrt("??0_TaskCollection@details@Concurrency@@QEAA@PEAV_CancellationTokenState@12@@Z") },
    Export { name: "??0_TaskCollection@details@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0_TaskCollection@details@Concurrency@@QEAA@XZ") },
    Export { name: "??1_TaskCollection@details@Concurrency@@QEAA@XZ", ptr: shared_concrt("??1_TaskCollection@details@Concurrency@@QEAA@XZ") },
    Export { name: "?_Cancel@_TaskCollection@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("?_Cancel@_TaskCollection@details@Concurrency@@QEAAXXZ") },
    Export { name: "?_Destroy@_AsyncTaskCollection@details@Concurrency@@EEAAXXZ", ptr: shared_concrt("?_Destroy@_AsyncTaskCollection@details@Concurrency@@EEAAXXZ") },
    Export { name: "?_IsCanceling@_TaskCollection@details@Concurrency@@QEAA_NXZ", ptr: shared_concrt("?_IsCanceling@_TaskCollection@details@Concurrency@@QEAA_NXZ") },
    Export { name: "?_NewCollection@_AsyncTaskCollection@details@Concurrency@@SAPEAV123@PEAV_CancellationTokenState@23@@Z", ptr: shared_concrt("?_NewCollection@_AsyncTaskCollection@details@Concurrency@@SAPEAV123@PEAV_CancellationTokenState@23@@Z") },
    Export { name: "?_RunAndWait@_TaskCollection@details@Concurrency@@QEAA?AW4_TaskCollectionStatus@23@PEAV_UnrealizedChore@23@@Z", ptr: shared_concrt("?_RunAndWait@_TaskCollection@details@Concurrency@@QEAA?AW4_TaskCollectionStatus@23@PEAV_UnrealizedChore@23@@Z") },
    Export { name: "?_Schedule@_TaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@@Z", ptr: shared_concrt("?_Schedule@_TaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@@Z") },
    Export { name: "?_Schedule@_TaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@PEAVlocation@3@@Z", ptr: shared_concrt("?_Schedule@_TaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@PEAVlocation@3@@Z") },
    Export { name: "?_ValidateRead@@YAHPEBXI@Z", ptr: Ptr(crate::msvcrt::handlers::validate_read as *const ()) },
    Export { name: "?_ValidateWrite@@YAHPEAXI@Z", ptr: Ptr(crate::msvcrt::handlers::validate_write as *const ()) },
    Export { name: "?_ValidateExecute@@YAHP6A_JXZ@Z", ptr: Ptr(crate::msvcrt::handlers::validate_execute as *const ()) },
    Export { name: "?_inconsistency@@YAXXZ", ptr: Ptr(crate::ucrt::runtime::terminate as *const ()) },
    Export { name: "?_set_new_handler@@YAP6AH_K@ZH@Z", ptr: Ptr(crate::msvcrt::handlers::reset_new as *const ()) },
    Export { name: "?_set_se_translator@@YAP6AXIPEAU_EXCEPTION_POINTERS@@@ZH@Z", ptr: Ptr(crate::msvcrt::handlers::reset_translator as *const ()) },
    Export { name: "?set_terminate@@YAP6AXXZH@Z", ptr: Ptr(crate::msvcrt::handlers::reset_terminate as *const ()) },
    Export { name: "?set_unexpected@@YAP6AXXZH@Z", ptr: Ptr(crate::msvcrt::handlers::reset_unexpected as *const ()) },
    Export { name: "__unDNameHelper", ptr: Ptr(crate::ucrt::undname::legacy_helper as *const ()) },
    Export { name: "_heapused", ptr: Ptr(crate::msvcrt::alloc::heapused as *const ()) },
    Export { name: "_freea_s", ptr: Ptr(crate::msvcrt::alloc::_freea as *const ()) },
    Export { name: "_malloc_crt", ptr: Ptr(crate::msvcrt::alloc::malloc_crt::<4> as *const ()) },
    Export { name: "_calloc_crt", ptr: Ptr(crate::msvcrt::alloc::calloc_crt::<4> as *const ()) },
    Export { name: "_realloc_crt", ptr: Ptr(crate::msvcrt::alloc::realloc_crt::<4> as *const ()) },
    Export { name: "_recalloc_crt", ptr: Ptr(crate::msvcrt::alloc::recalloc_crt::<4> as *const ()) },
    Export { name: "_set_malloc_crt_max_wait", ptr: Ptr(crate::msvcrt::alloc::set_max_wait::<4> as *const ()) },
    Export { name: "_getptd", ptr: Ptr(crate::msvcrt::ptd::get::<120> as *const ()) },
    Export { name: "__get_flsindex", ptr: Ptr(crate::msvcrt::ptd::index::<120> as *const ()) },
    Export { name: "__get_tlsindex", ptr: Ptr(crate::msvcrt::ptd::index::<120> as *const ()) },
    Export { name: "_initptd", ptr: Ptr(crate::msvcrt::ptd::init::<120> as *const ()) },
    Export { name: "_freefls", ptr: Ptr(crate::msvcrt::ptd::free::<120> as *const ()) },
    Export { name: "$I10_OUTPUT", ptr: Ptr(crate::msvcrt::decimal::i10_output as *const ()) },
    Export { name: "?swprintf@@YAHPAGIPBGZZ", ptr: Ptr(crate::msvcrt::print::m120_swprintf_u32 as *const ()) },
    Export { name: "?swprintf@@YAHPA_WIPB_WZZ", ptr: Ptr(crate::msvcrt::print::m120_swprintf_u32 as *const ()) },
    Export { name: "?vswprintf@@YAHPA_WIPB_WPAD@Z", ptr: Ptr(crate::msvcrt::print::m120_vswprintf_u32 as *const ()) },
    // MSVCR120-specific, C++, Concurrency, and C99 math exports
    Export { name: "__crtCreateSymbolicLinkW", ptr: Ptr(m120_crt_create_symlink_w as *const ()) },
    Export { name: "_crtCreateSymbolicLinkW", ptr: Ptr(m120_crt_create_symlink_w as *const ()) },
    Export { name: "_set_FMA3_enable", ptr: Ptr(m120_set_fma3_enable as *const ()) },
    Export { name: "_get_FMA3_enable", ptr: Ptr(m120_get_fma3_enable as *const ()) },
    Export { name: "_SetWinRTOutOfMemoryExceptionCallback", ptr: Ptr(crate::ucrt::runtime::_SetWinRTOutOfMemoryExceptionCallback as *const ()) },
    Export { name: "__crtCaptureCurrentContext", ptr: Ptr(crate::unwind::RtlCaptureContext as *const ()) },
    Export { name: "__crtCapturePreviousContext", ptr: Ptr(crate::msvcrt::capture::__crtCapturePreviousContext as *const ()) },
    Export { name: "__crtCompareStringA", ptr: Ptr(crate::kernel32::string::CompareStringA as *const ()) },
    Export { name: "__crtCompareStringW", ptr: Ptr(crate::kernel32::string::CompareStringW as *const ()) },
    Export { name: "__crtCompareStringEx", ptr: Ptr(crate::msvcrt::systime::__crtCompareStringEx as *const ()) },
    Export { name: "__crtGetLocaleInfoEx", ptr: Ptr(crate::kernel32::string::GetLocaleInfoEx as *const ()) },
    Export { name: "__crtGetShowWindowMode", ptr: Ptr(crate::msvcrt::systime::__crtGetShowWindowMode as *const ()) },
    Export { name: "__crtInitializeCriticalSectionEx", ptr: Ptr(crate::sync::InitializeCriticalSectionEx as *const ()) },
    Export { name: "__crtLCMapStringA", ptr: Ptr(crate::msvcrt::__crtLCMapStringA as *const ()) },
    Export { name: "__crtLCMapStringW", ptr: Ptr(crate::msvcrt::__crtLCMapStringW as *const ()) },
    Export { name: "__crtLCMapStringEx", ptr: Ptr(crate::msvcrt::systime::__crtLCMapStringEx as *const ()) },
    Export { name: "__crtSetUnhandledExceptionFilter", ptr: Ptr(crate::kernel32::process::SetUnhandledExceptionFilter as *const ()) },
    Export { name: "__crtTerminateProcess", ptr: Ptr(crate::msvcrt::systime::__crtTerminateProcess as *const ()) },
    Export { name: "__crtSleep", ptr: Ptr(crate::kernel32::time::Sleep as *const ()) },
    Export { name: "__crtUnhandledException", ptr: Ptr(crate::msvcrt::systime::__crtUnhandledException as *const ()) },
    Export { name: "__crt_debugger_hook", ptr: Ptr(m120_debugger_hook as *const ()) },
    Export { name: "__crtFlsAlloc", ptr: Ptr(crate::kernel32::threads::FlsAlloc as *const ()) },
    Export { name: "__crtFlsFree", ptr: Ptr(crate::kernel32::threads::FlsFree as *const ()) },
    Export { name: "__crtFlsGetValue", ptr: Ptr(crate::kernel32::threads::FlsGetValue as *const ()) },
    Export { name: "__crtFlsSetValue", ptr: Ptr(crate::kernel32::threads::FlsSetValue as *const ()) },
    Export { name: "__crtGetTickCount64", ptr: Ptr(crate::kernel32::time::GetTickCount64 as *const ()) },
    Export { name: "__crtCreateEventExW", ptr: Ptr(crate::kernel32::threads::CreateEventExW as *const ()) },
    Export { name: "__crtIsPackagedApp", ptr: Ptr(m120_crt_is_packaged_app as *const ()) },
    Export { name: "__crtIsValidLocaleName", ptr: Ptr(crate::kernel32::string::IsValidLocaleName as *const ()) },
    Export { name: "__crtGetUserDefaultLocaleName", ptr: Ptr(crate::kernel32::string::GetUserDefaultLocaleName as *const ()) },
    Export { name: "__crtSetThreadStackGuarantee", ptr: Ptr(crate::kernel32::threads::SetThreadStackGuarantee as *const ()) },
    Export { name: "__getmainargs", ptr: Ptr(crate::msvcrt::startup::vc120::__getmainargs as *const ()) },
    Export { name: "__wgetmainargs", ptr: Ptr(crate::msvcrt::startup::vc120::__wgetmainargs as *const ()) },
    Export { name: "__set_app_type", ptr: Ptr(crate::msvcrt::startup::__set_app_type as *const ()) },
    Export { name: "__p__daylight", ptr: Ptr(crate::ucrt::time::__daylight as *const ()) },
    Export { name: "__p__dstbias", ptr: Ptr(crate::ucrt::time::__dstbias as *const ()) },
    Export { name: "__p__timezone", ptr: Ptr(crate::ucrt::time::__timezone as *const ()) },
    Export { name: "__p__tzname", ptr: Ptr(crate::ucrt::time::__tzname as *const ()) },
    Export { name: "__p__iob", ptr: Ptr(crate::msvcrt::__iob_func as *const ()) },
    Export { name: "__p__pctype", ptr: Ptr(crate::msvcrt::locale::__p__pctype as *const ()) },
    Export { name: "__p__pwctype", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::__p__pwctype as *const ()) },
    Export { name: "__p__mbctype", ptr: Ptr(crate::ucrt::locale::__p__mbctype as *const ()) },
    Export { name: "__p___mb_cur_max", ptr: Ptr(crate::msvcrt::locale::__p___mb_cur_max as *const ()) },
    Export { name: "__p___initenv", ptr: Ptr(crate::msvcrt::startup::__p___initenv as *const ()) },
    Export { name: "__p___winitenv", ptr: Ptr(crate::msvcrt::startup::__p___winitenv as *const ()) },
    Export { name: "_HUGE", ptr: Ptr(crate::msvcrt::startup::_HUGE as *const ()) },
    Export { name: "__argc", ptr: Ptr(crate::msvcrt::startup::__argc as *const ()) },
    Export { name: "__argv", ptr: Ptr(crate::msvcrt::startup::__argv as *const ()) },
    Export { name: "__wargv", ptr: Ptr(crate::msvcrt::startup::__wargv as *const ()) },
    Export { name: "__initenv", ptr: Ptr(crate::msvcrt::startup::__initenv as *const ()) },
    Export { name: "__winitenv", ptr: Ptr(crate::msvcrt::startup::__winitenv as *const ()) },
    Export { name: "_environ", ptr: Ptr(crate::msvcrt::startup::_environ as *const ()) },
    Export { name: "_wenviron", ptr: Ptr(crate::msvcrt::startup::_wenviron as *const ()) },
    Export { name: "_acmdln", ptr: Ptr(crate::msvcrt::startup::_acmdln as *const ()) },
    Export { name: "_wcmdln", ptr: Ptr(crate::msvcrt::startup::_wcmdln as *const ()) },
    Export { name: "_pgmptr", ptr: Ptr(crate::msvcrt::startup::_pgmptr as *const ()) },
    Export { name: "_wpgmptr", ptr: Ptr(crate::msvcrt::startup::_wpgmptr as *const ()) },
    Export { name: "_fmode", ptr: Ptr(crate::msvcrt::startup::_fmode as *const ()) },
    Export { name: "_commode", ptr: Ptr(crate::msvcrt::startup::_commode as *const ()) },
    Export { name: "_daylight", ptr: Ptr(crate::msvcrt::startup::_daylight as *const ()) },
    Export { name: "_dstbias", ptr: Ptr(crate::msvcrt::startup::_dstbias as *const ()) },
    Export { name: "_timezone", ptr: Ptr(crate::msvcrt::startup::_timezone as *const ()) },
    Export { name: "_tzname", ptr: Ptr(crate::msvcrt::startup::_tzname as *const ()) },
    Export { name: "__mb_cur_max", ptr: Ptr(crate::msvcrt::locale::__mb_cur_max) },
    Export { name: "_iob", ptr: crate::ucrt::stdio::DATA_IOB },
    Export { name: "_pctype", ptr: Ptr(crate::msvcrt::locale::_pctype) },
    Export { name: "_pwctype", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::_pwctype) },
    Export { name: "_wctype", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::_wctype) },
    Export { name: "_mbctype", ptr: Ptr(crate::ucrt::locale::LEGACY_MBCTYPE.as_ptr() as *const ()) },
    Export { name: "_sys_errlist", ptr: crate::ucrt::errno::DATA_SYS_ERRLIST },
    Export { name: "_sys_nerr", ptr: crate::ucrt::errno::DATA_SYS_NERR },
    Export { name: "__badioinfo", ptr: Ptr(crate::msvcrt::ioinfo::VC_BADIOINFO) },
    Export { name: "__pioinfo", ptr: Ptr(crate::msvcrt::ioinfo::VC_PIOINFO) },
    Export { name: "__setlc_active", ptr: Ptr(crate::msvcrt::locale::__setlc_active) },
    Export { name: "__unguarded_readlc_active", ptr: Ptr(crate::msvcrt::locale::__unguarded_readlc_active) },
    Export { name: "__CxxFrameHandler", ptr: Ptr(crate::misc::vcruntime140::__CxxFrameHandler3 as *const ()) },
    Export { name: "__CxxFrameHandler2", ptr: Ptr(crate::misc::vcruntime140::__CxxFrameHandler3 as *const ()) },
    Export { name: "__RTCastToVoid", ptr: Ptr(crate::misc::vcruntime140::__RTCastToVoid as *const ()) },
    Export { name: "__DestructExceptionObject", ptr: Ptr(m120_destruct_exception_object as *const ()) },
    Export { name: "_CreateFrameInfo", ptr: Ptr(crate::misc::vcruntime140::_CreateFrameInfo as *const ()) },
    Export { name: "_FindAndUnlinkFrame", ptr: Ptr(crate::misc::vcruntime140::_FindAndUnlinkFrame as *const ()) },
    Export { name: "_IsExceptionObjectToBeDestroyed", ptr: Ptr(crate::misc::vcruntime140::_IsExceptionObjectToBeDestroyed as *const ()) },
    Export { name: "?_is_exception_typeof@@YAHAEBVtype_info@@PEAU_EXCEPTION_POINTERS@@@Z", ptr: Ptr(crate::ucrt::cxx::_is_exception_typeof as *const ()) },
    Export { name: "??_7exception@std@@6B@", ptr: Ptr(cxx::Class::Exception.vtable(false).cast()) },
    Export { name: "??_7bad_cast@std@@6B@", ptr: Ptr(cxx::Class::BadCast.vtable(false).cast()) },
    Export { name: "??_7bad_typeid@std@@6B@", ptr: Ptr(cxx::Class::BadTypeId.vtable(false).cast()) },
    Export { name: "??_7__non_rtti_object@std@@6B@", ptr: Ptr(cxx::Class::NonRtti.vtable(false).cast()) },
    Export { name: "??0exception@std@@QEAA@XZ", ptr: Ptr(cxx::exception_default_ctor::<false> as *const ()) },
    Export { name: "??0exception@std@@QEAA@AEBQEBD@Z", ptr: Ptr(cxx::exception_ctor::<false> as *const ()) },
    Export { name: "??0exception@std@@QEAA@AEBQEBDH@Z", ptr: Ptr(cxx::exception_ctor_noalloc::<false> as *const ()) },
    Export { name: "??0exception@std@@QEAA@AEBV01@@Z", ptr: Ptr(cxx::exception_copy_ctor::<false> as *const ()) },
    Export { name: "??1exception@std@@UEAA@XZ", ptr: Ptr(cxx::exception_dtor as *const ()) },
    Export { name: "??4exception@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(cxx::exception_opequals as *const ()) },
    Export { name: "?what@exception@std@@UEBAPEBDXZ", ptr: Ptr(cxx::exception_what as *const ()) },
    Export { name: "??0bad_cast@std@@AEAA@PEBQEBD@Z", ptr: Ptr(cxx::bad_cast_ctor::<false> as *const ()) },
    Export { name: "??0bad_cast@std@@QEAA@PEBD@Z", ptr: Ptr(cxx::bad_cast_ctor_charptr::<false> as *const ()) },
    Export { name: "??0bad_cast@std@@QEAA@AEBV01@@Z", ptr: Ptr(cxx::bad_cast_copy_ctor::<false> as *const ()) },
    Export { name: "??_Fbad_cast@std@@QEAAXXZ", ptr: Ptr(cxx::bad_cast_default_ctor::<false> as *const ()) },
    Export { name: "??1bad_cast@std@@UEAA@XZ", ptr: Ptr(cxx::exception_dtor as *const ()) },
    Export { name: "??4bad_cast@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(cxx::exception_opequals as *const ()) },
    Export { name: "??0bad_typeid@std@@QEAA@PEBD@Z", ptr: Ptr(cxx::bad_typeid_ctor::<false> as *const ()) },
    Export { name: "??0bad_typeid@std@@QEAA@AEBV01@@Z", ptr: Ptr(cxx::bad_typeid_copy_ctor::<false> as *const ()) },
    Export { name: "??_Fbad_typeid@std@@QEAAXXZ", ptr: Ptr(cxx::bad_typeid_default_ctor::<false> as *const ()) },
    Export { name: "??1bad_typeid@std@@UEAA@XZ", ptr: Ptr(cxx::exception_dtor as *const ()) },
    Export { name: "??4bad_typeid@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(cxx::exception_opequals as *const ()) },
    Export { name: "??0__non_rtti_object@std@@QEAA@PEBD@Z", ptr: Ptr(cxx::__non_rtti_object_ctor::<false> as *const ()) },
    Export { name: "??0__non_rtti_object@std@@QEAA@AEBV01@@Z", ptr: Ptr(cxx::__non_rtti_object_copy_ctor::<false> as *const ()) },
    Export { name: "??1__non_rtti_object@std@@UEAA@XZ", ptr: Ptr(cxx::exception_dtor as *const ()) },
    Export { name: "??4__non_rtti_object@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(cxx::exception_opequals as *const ()) },
    Export { name: "?_Name_base@type_info@@CAPEBDPEBV1@PEAU__type_info_node@@@Z", ptr: Ptr(cxx::type_info_name_internal_method as *const ()) },
    Export { name: "?_Name_base_internal@type_info@@CAPEBDPEBV1@PEAU__type_info_node@@@Z", ptr: Ptr(cxx::type_info_name_internal_method as *const ()) },
    Export { name: "?_Type_info_dtor@type_info@@CAXPEAV1@@Z", ptr: Ptr(cxx::type_info_dtor as *const ()) },
    Export { name: "?_Type_info_dtor_internal@type_info@@CAXPEAV1@@Z", ptr: Ptr(cxx::type_info_dtor as *const ()) },
    Export { name: "?_type_info_dtor_internal_method@type_info@@QEAAXXZ", ptr: Ptr(cxx::type_info_dtor as *const ()) },
    Export { name: "__clean_type_info_names_internal", ptr: Ptr(crate::msvcrt::typeinfo::clean_names as *const ()) },
    Export { name: "?_Copy_str@exception@std@@AEAAXPEBD@Z", ptr: Ptr(cxx::exception_copy_str as *const ()) },
    Export { name: "?_Tidy@exception@std@@AEAAXXZ", ptr: Ptr(cxx::exception_dtor as *const ()) },
    Export { name: "?Log2@details@Concurrency@@YAK_K@Z", ptr: shared_concrt("?Log2@details@Concurrency@@YAK_K@Z") },
    Export { name: "?GetSharedTimerQueue@details@Concurrency@@YAPEAXXZ", ptr: shared_concrt("?GetSharedTimerQueue@details@Concurrency@@YAPEAXXZ") },
    Export { name: "??1type_info@@UEAA@XZ", ptr: Ptr(cxx::type_info_dtor as *const ()) },
    Export { name: "??8type_info@@QEBA_NAEBV0@@Z", ptr: Ptr(cxx::vc_type_info_eq as *const ()) },
    Export { name: "??9type_info@@QEBA_NAEBV0@@Z", ptr: Ptr(cxx::vc_type_info_ne as *const ()) },
    Export { name: "?before@type_info@@QEBA_NAEBV1@@Z", ptr: Ptr(cxx::vc_type_info_before as *const ()) },
    Export { name: "?name@type_info@@QEBAPEBDPEAU__type_info_node@@@Z", ptr: Ptr(cxx::type_info_name_internal_method as *const ()) },
    Export { name: "?_name_internal_method@type_info@@QEBAPEBDPEAU__type_info_node@@@Z", ptr: Ptr(cxx::type_info_name_internal_method as *const ()) },
    Export { name: "?raw_name@type_info@@QEBAPEBDXZ", ptr: Ptr(cxx::type_info_raw_name as *const ()) },
    Export { name: "??2@YAPEAX_K@Z", ptr: Ptr(crate::msvcrt::alloc::vc_operator_new as *const ()) },
    Export { name: "??2@YAPEAX_KHPEBDH@Z", ptr: Ptr(crate::msvcrt::alloc::vc_operator_new_dbg as *const ()) },
    Export { name: "??3@YAXPEAXHPEBDH@Z", ptr: Ptr(crate::msvcrt::alloc::vc_operator_delete_dbg as *const ()) },
    Export { name: "??3@YAXPEAX@Z", ptr: Ptr(crate::ucrt::heap::free as *const ()) },
    Export { name: "??_U@YAPEAX_K@Z", ptr: Ptr(crate::msvcrt::alloc::vc_operator_new as *const ()) },
    Export { name: "??_U@YAPEAX_KHPEBDH@Z", ptr: Ptr(crate::msvcrt::alloc::vc_operator_new_dbg as *const ()) },
    Export { name: "??_V@YAXPEAXHPEBDH@Z", ptr: Ptr(crate::msvcrt::alloc::vc_operator_delete_dbg as *const ()) },
    Export { name: "??_V@YAXPEAX@Z", ptr: Ptr(crate::ucrt::heap::free as *const ()) },
    Export { name: "?_set_new_handler@@YAP6AH_K@ZP6AH0@Z@Z", ptr: Ptr(crate::ucrt::runtime::_set_new_handler as *const ()) },
    Export { name: "?_query_new_handler@@YAP6AH_K@ZXZ", ptr: Ptr(crate::ucrt::runtime::_query_new_handler as *const ()) },
    Export { name: "?_set_new_mode@@YAHH@Z", ptr: Ptr(crate::msvcrt::startup::vc120::_set_new_mode as *const ()) },
    Export { name: "?_query_new_mode@@YAHXZ", ptr: Ptr(crate::ucrt::runtime::_query_new_mode as *const ()) },
    Export { name: "?set_new_handler@@YAP6AXXZP6AXXZ@Z", ptr: Ptr(crate::msvcrt::alloc::reset_new_handler as *const ()) },
    Export { name: "?set_terminate@@YAP6AXXZP6AXXZ@Z", ptr: Ptr(crate::ucrt::runtime::set_terminate as *const ()) },
    Export { name: "?set_unexpected@@YAP6AXXZP6AXXZ@Z", ptr: Ptr(crate::misc::vcruntime140::set_unexpected as *const ()) },
    Export { name: "?terminate@@YAXXZ", ptr: Ptr(crate::ucrt::runtime::terminate as *const ()) },
    Export { name: "?unexpected@@YAXXZ", ptr: Ptr(crate::misc::vcruntime140::unexpected as *const ()) },
    Export { name: "?_set_se_translator@@YAP6AXIPEAU_EXCEPTION_POINTERS@@@ZP6AXI0@Z@Z", ptr: Ptr(crate::misc::vcruntime140::_set_se_translator as *const ()) },
    Export { name: "?_invalid_parameter@@YAXPEBG00I_K@Z", ptr: Ptr(crate::msvcrt::compat::msvcr120_invalid_parameter_args as *const ()) },
    Export { name: "?_open@@YAHPEBDHH@Z", ptr: Ptr(crate::ucrt::stdio::_open as *const ()) },
    Export { name: "?_sopen@@YAHPEBDHHH@Z", ptr: Ptr(crate::ucrt::stdio::_sopen as *const ()) },
    Export { name: "?_wopen@@YAHPEB_WHH@Z", ptr: Ptr(crate::ucrt::stdio::_wopen as *const ()) },
    Export { name: "?_wsopen@@YAHPEB_WHHH@Z", ptr: Ptr(crate::ucrt::stdio::_wsopen as *const ()) },
    Export { name: "?__ExceptionPtrCreate@@YAXPEAX@Z", ptr: Ptr(super::msvcp140::exception_ptr_create as *const ()) },
    Export { name: "?__ExceptionPtrDestroy@@YAXPEAX@Z", ptr: Ptr(super::msvcp140::exception_ptr_destroy as *const ()) },
    Export { name: "?__ExceptionPtrCopy@@YAXPEAXPEBX@Z", ptr: Ptr(super::msvcp140::exception_ptr_copy as *const ()) },
    Export { name: "?__ExceptionPtrAssign@@YAXPEAXPEBX@Z", ptr: Ptr(super::msvcp140::exception_ptr_assign as *const ()) },
    Export { name: "?__ExceptionPtrCurrentException@@YAXPEAX@Z", ptr: Ptr(super::msvcp140::exception_ptr_current_exception as *const ()) },
    Export { name: "?__ExceptionPtrRethrow@@YAXPEBX@Z", ptr: Ptr(super::msvcp140::exception_storage::rethrow::<120> as *const ()) },
    Export { name: "?__ExceptionPtrCopyException@@YAXPEAXPEBX1@Z", ptr: Ptr(super::msvcp140::exception_ptr_copy_exception as *const ()) },
    Export { name: "?__ExceptionPtrToBool@@YA_NPEBX@Z", ptr: Ptr(super::msvcp140::exception_ptr_to_bool as *const ()) },
    Export { name: "?__ExceptionPtrCompare@@YA_NPEBX0@Z", ptr: Ptr(super::msvcp140::exception_ptr_compare as *const ()) },
    Export { name: "?__ExceptionPtrSwap@@YAXPEAX0@Z", ptr: Ptr(super::msvcp140::exception_ptr_swap as *const ()) },
    Export { name: "?GetCurrentThreadId@platform@details@Concurrency@@YAJXZ", ptr: Ptr(m120_concrt_tid as *const ()) },
    Export { name: "??0_Cancellation_beacon@details@Concurrency@@QEAA@XZ", ptr: Ptr(m120_cancel_beacon_ctor as *const ()) },
    Export { name: "??1_Cancellation_beacon@details@Concurrency@@QEAA@XZ", ptr: Ptr(m120_cancel_beacon_dtor as *const ()) },
    Export { name: "?_Confirm_cancel@_Cancellation_beacon@details@Concurrency@@QEAA_NXZ", ptr: Ptr(m120_cancel_beacon_confirm as *const ()) },
    Export { name: "??0_StructuredTaskCollection@details@Concurrency@@QEAA@PEAV_CancellationTokenState@12@@Z", ptr: Ptr(m120_stc_ctor as *const ()) },
    Export { name: "??1_StructuredTaskCollection@details@Concurrency@@QEAA@XZ", ptr: Ptr(m120_stc_dtor as *const ()) },
    Export { name: "?_Abort@_StructuredTaskCollection@details@Concurrency@@AEAAXXZ", ptr: Ptr(m120_stc_abort as *const ()) },
    Export { name: "?_Cancel@_StructuredTaskCollection@details@Concurrency@@QEAAXXZ", ptr: Ptr(m120_stc_cancel as *const ()) },
    Export { name: "?_IsCanceling@_StructuredTaskCollection@details@Concurrency@@QEAA_NXZ", ptr: Ptr(m120_stc_is_canceling as *const ()) },
    Export { name: "?_Schedule@_StructuredTaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@@Z", ptr: Ptr(m120_stc_schedule as *const ()) },
    Export { name: "?_Schedule@_StructuredTaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@PEAVlocation@3@@Z", ptr: Ptr(m120_stc_schedule_loc as *const ()) },
    Export { name: "?_RunAndWait@_StructuredTaskCollection@details@Concurrency@@QEAA?AW4_TaskCollectionStatus@23@PEAV_UnrealizedChore@23@@Z", ptr: Ptr(m120_stc_run_and_wait as *const ()) },
    Export { name: "?_CheckTaskCollection@_UnrealizedChore@details@Concurrency@@IEAAXXZ", ptr: Ptr(m120_chore_check as *const ()) },
    Export { name: "setjmp", ptr: Ptr(crate::misc::vcruntime140::__intrinsic_setjmp as *const ()) },
    Export { name: "_setjmp", ptr: Ptr(crate::misc::vcruntime140::__intrinsic_setjmp as *const ()) },
    Export { name: "vprintf", ptr: Ptr(crate::msvcrt::print::vprintf as *const ()) },
    Export { name: "vsprintf", ptr: Ptr(crate::msvcrt::print::vsprintf as *const ()) },
    Export { name: "vwprintf", ptr: Ptr(crate::msvcrt::print::vwprintf as *const ()) },
    Export { name: "vfwprintf", ptr: Ptr(crate::msvcrt::print::vfwprintf as *const ()) },
    Export { name: "vswprintf", ptr: Ptr(crate::msvcrt::print::vswprintf as *const ()) },
    Export { name: "_vsnwprintf", ptr: Ptr(crate::msvcrt::print::_vsnwprintf as *const ()) },
    Export { name: "vsscanf", ptr: Ptr(crate::msvcrt::scan::vsscanf as *const ()) },
    Export { name: "vswscanf", ptr: Ptr(crate::msvcrt::scan::vswscanf as *const ()) },
    Export { name: "vprintf_s", ptr: Ptr(crate::msvcrt::print::vprintf_s as *const ()) },
    Export { name: "vfprintf_s", ptr: Ptr(crate::msvcrt::print::vfprintf_s as *const ()) },
    Export { name: "vwprintf_s", ptr: Ptr(crate::msvcrt::print::vwprintf_s as *const ()) },
    Export { name: "vfwprintf_s", ptr: Ptr(crate::msvcrt::print::vfwprintf_s as *const ()) },
    Export { name: "vsprintf_s", ptr: Ptr(crate::msvcrt::print::vsprintf_s as *const ()) },
    Export { name: "vswprintf_s", ptr: Ptr(crate::msvcrt::print::vswprintf_s as *const ()) },
    Export { name: "printf_s", ptr: Ptr(crate::msvcrt::print::printf_s as *const ()) },
    Export { name: "fprintf_s", ptr: Ptr(crate::msvcrt::print::fprintf_s as *const ()) },
    Export { name: "wprintf_s", ptr: Ptr(crate::msvcrt::print::wprintf_s as *const ()) },
    Export { name: "fwprintf_s", ptr: Ptr(crate::msvcrt::print::fwprintf_s as *const ()) },
    Export { name: "gets", ptr: Ptr(crate::msvcrt::validation::vc120::gets as *const ()) },
    Export { name: "gets_s", ptr: Ptr(crate::msvcrt::validation::vc120::gets_s as *const ()) },
    Export { name: "getwchar", ptr: Ptr(super::crtdll::crt_fgetwchar as *const ()) },
    Export { name: "putwchar", ptr: Ptr(super::crtdll::crt_fputwchar as *const ()) },
    Export { name: "tmpnam", ptr: Ptr(crate::ucrt::temp::legacy_tmpnam as *const ()) },
    Export { name: "tmpnam_s", ptr: Ptr(crate::ucrt::temp::m120_tmpnam_s as *const ()) },
    Export { name: "tmpfile_s", ptr: Ptr(crate::ucrt::temp::m120_tmpfile_s as *const ()) },
    Export { name: "freopen_s", ptr: Ptr(crate::msvcrt::validation::vc120::freopen_s as *const ()) },
    Export { name: "is_wctype", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::is_wctype as *const ()) },
    Export { name: "isleadbyte", ptr: Ptr(crate::ucrt::locale::isleadbyte as *const ()) },
    Export { name: "_cabs", ptr: Ptr(crtdll_bridge_ptr!(crt_cabs)) },
    Export { name: "_ecvt", ptr: Ptr(crate::ucrt::cvt::_ecvt) },
    Export { name: "_fcvt", ptr: Ptr(crate::ucrt::cvt::_fcvt) },
    Export { name: "_gcvt", ptr: Ptr(crate::msvcrt::numeric::_gcvt) },
    Export { name: "_j0", ptr: Ptr(crate::msvcrt::math::vc120::_j0 as *const ()) },
    Export { name: "_j1", ptr: Ptr(crate::msvcrt::math::vc120::_j1 as *const ()) },
    Export { name: "_jn", ptr: Ptr(crate::msvcrt::math::vc120::_jn as *const ()) },
    Export { name: "_y0", ptr: Ptr(crate::msvcrt::math::vc120::_y0 as *const ()) },
    Export { name: "_y1", ptr: Ptr(crate::msvcrt::math::vc120::_y1 as *const ()) },
    Export { name: "_yn", ptr: Ptr(crate::msvcrt::math::vc120::_yn as *const ()) },
    Export { name: "_nextafter", ptr: Ptr(crate::ucrt::math::nextafter as *const ()) },
    Export { name: "_wasctime", ptr: Ptr(crate::msvcrt::_wasctime as *const ()) },
    Export { name: "_wasctime_s", ptr: Ptr(crate::msvcrt::calendar::vc120::_wasctime_s as *const ()) },
    Export { name: "_ctime32", ptr: Ptr(crate::msvcrt::calendar::vc120::_ctime32 as *const ()) },
    Export { name: "_ctime32_s", ptr: Ptr(crate::msvcrt::calendar::vc120::_ctime32_s as *const ()) },
    Export { name: "_ctime64", ptr: Ptr(crate::msvcrt::calendar::vc120::_ctime64 as *const ()) },
    Export { name: "_ctime64_s", ptr: Ptr(crate::msvcrt::calendar::vc120::_ctime64_s as *const ()) },
    Export { name: "_wctime32", ptr: Ptr(crate::msvcrt::calendar::vc120::_wctime32 as *const ()) },
    Export { name: "_wctime32_s", ptr: Ptr(crate::msvcrt::calendar::vc120::_wctime32_s as *const ()) },
    Export { name: "_wctime64", ptr: Ptr(crate::msvcrt::calendar::vc120::_wctime64 as *const ()) },
    Export { name: "_wctime64_s", ptr: Ptr(crate::msvcrt::calendar::vc120::_wctime64_s as *const ()) },
    Export { name: "_ftime32", ptr: Ptr(crate::msvcrt::calendar::vc120::_ftime32 as *const ()) },
    Export { name: "_ftime32_s", ptr: Ptr(crate::msvcrt::calendar::vc120::_ftime32_s as *const ()) },
    Export { name: "_gmtime32_s", ptr: Ptr(crate::msvcrt::calendar::vc120::_gmtime32_s as *const ()) },
    Export { name: "_localtime32_s", ptr: Ptr(crate::msvcrt::calendar::vc120::_localtime32_s as *const ()) },
    Export { name: "_get_tzname", ptr: Ptr(crate::msvcrt::calendar::vc120::_get_tzname as *const ()) },
    Export { name: "_strdate_s", ptr: Ptr(crate::msvcrt::calendar::vc120::_strdate_s as *const ()) },
    Export { name: "_wstrdate", ptr: Ptr(crate::msvcrt::calendar::vc120::_wstrdate as *const ()) },
    Export { name: "_wstrdate_s", ptr: Ptr(crate::msvcrt::calendar::vc120::_wstrdate_s as *const ()) },
    Export { name: "_strtime_s", ptr: Ptr(crate::msvcrt::calendar::vc120::_strtime_s as *const ()) },
    Export { name: "_wstrtime", ptr: Ptr(crate::msvcrt::calendar::vc120::_wstrtime as *const ()) },
    Export { name: "_wstrtime_s", ptr: Ptr(crate::msvcrt::calendar::vc120::_wstrtime_s as *const ()) },
    Export { name: "_strdate", ptr: Ptr(crate::msvcrt::calendar::vc120::_strdate as *const ()) },
    Export { name: "_strtime", ptr: Ptr(crate::msvcrt::calendar::vc120::_strtime as *const ()) },
    Export { name: "_strdec", ptr: Ptr(super::crtdll::crt_strdec as *const ()) },
    Export { name: "_strinc", ptr: Ptr(super::crtdll::crt_strinc as *const ()) },
    Export { name: "_strninc", ptr: Ptr(super::crtdll::crt_strninc as *const ()) },
    Export { name: "_strncnt", ptr: Ptr(super::crtdll::crt_strncnt as *const ()) },
    Export { name: "_strnextc", ptr: Ptr(super::crtdll::crt_strnextc as *const ()) },
    Export { name: "_strspnp", ptr: Ptr(super::crtdll::crt_strspnp as *const ()) },
    Export { name: "__wcserror", ptr: Ptr(crate::ucrt::errno::__wcserror as *const ()) },
    Export { name: "__wcserror_s", ptr: Ptr(crate::msvcrt::validation::vc120::__wcserror_s as *const ()) },
    Export { name: "_strerror", ptr: Ptr(crate::ucrt::errno::_strerror as *const ()) },
    Export { name: "_swab", ptr: Ptr(super::crtdll::crt_swab as *const ()) },
    Export { name: "_lfind", ptr: Ptr(crate::msvcrt::utility::vc120::_lfind as *const ()) },
    Export { name: "_lsearch", ptr: Ptr(crate::msvcrt::utility::vc120::_lsearch as *const ()) },
    Export { name: "_beep", ptr: Ptr(crate::ucrt::runtime::_beep as *const ()) },
    Export { name: "_sleep", ptr: Ptr(crate::ucrt::process::_sleep as *const ()) },
    Export { name: "_getdrives", ptr: Ptr(crate::ucrt::env::_getdrives as *const ()) },
    Export { name: "_getdrive", ptr: Ptr(crate::ucrt::env::_getdrive as *const ()) },
    Export { name: "_chdrive", ptr: Ptr(crate::ucrt::env::_chdrive as *const ()) },
    Export { name: "_getdcwd", ptr: Ptr(crate::ucrt::env::vc_stats::_getdcwd as *const ()) },
    Export { name: "_getdiskfree", ptr: Ptr(crate::ucrt::env::vc_stats::_getdiskfree as *const ()) },
    Export { name: "_chmod", ptr: Ptr(crate::ucrt::env::vc_stats::_chmod as *const ()) },
    Export { name: "_creat", ptr: Ptr(crate::ucrt::stdio::_creat as *const ()) },
    Export { name: "_umask", ptr: Ptr(crate::ucrt::stdio::_umask as *const ()) },
    Export { name: "_locking", ptr: Ptr(crate::ucrt::stdio::_locking as *const ()) },
    Export { name: "_mktemp", ptr: Ptr(crate::ucrt::temp::_mktemp as *const ()) },
    Export { name: "_tempnam", ptr: Ptr(crate::ucrt::temp::_tempnam as *const ()) },
    Export { name: "_rmtmp", ptr: Ptr(crate::ucrt::temp::_rmtmp as *const ()) },
    Export { name: "_getw", ptr: Ptr(super::crtdll::crt_getw as *const ()) },
    Export { name: "_putw", ptr: Ptr(super::crtdll::crt_putw as *const ()) },
    Export { name: "_fgetchar", ptr: Ptr(super::crtdll::crt_fgetchar as *const ()) },
    Export { name: "_fputchar", ptr: Ptr(super::crtdll::crt_fputchar as *const ()) },
    Export { name: "_fgetwchar", ptr: Ptr(super::crtdll::crt_fgetwchar as *const ()) },
    Export { name: "_fputwchar", ptr: Ptr(super::crtdll::crt_fputwchar as *const ()) },
    Export { name: "_filbuf", ptr: Ptr(super::crtdll::crt_filbuf as *const ()) },
    Export { name: "_flsbuf", ptr: Ptr(super::crtdll::crt_flsbuf as *const ()) },
    Export { name: "_putch", ptr: Ptr(crate::ucrt::conio::_putch as *const ()) },
    Export { name: "_getche", ptr: Ptr(crate::ucrt::conio::_getche as *const ()) },
    Export { name: "_ungetch", ptr: Ptr(crate::ucrt::conio::_ungetch as *const ()) },
    Export { name: "_matherr", ptr: Ptr(super::crtdll::crt_matherr as *const ()) },
    Export { name: "_heapset", ptr: Ptr(super::crtdll::crt_heapset as *const ()) },
    Export { name: "_seterrormode", ptr: Ptr(crate::ucrt::process::_seterrormode as *const ()) },
    Export { name: "_loaddll", ptr: Ptr(crate::ucrt::process::_loaddll as *const ()) },
    Export { name: "_unloaddll", ptr: Ptr(crate::ucrt::process::_unloaddll as *const ()) },
    Export { name: "_getdllprocaddr", ptr: Ptr(crate::ucrt::process::_getdllprocaddr as *const ()) },
    Export { name: "_searchenv", ptr: Ptr(crate::msvcrt::validation::vc120::_searchenv as *const ()) },
    Export { name: "_findfirst32", ptr: Ptr(crate::ucrt::env::vc_stats::_findfirst32 as *const ()) },
    Export { name: "_findnext32", ptr: Ptr(crate::ucrt::env::vc_stats::_findnext32 as *const ()) },
    Export { name: "_wgetdcwd", ptr: Ptr(crate::ucrt::env::vc_stats::_wgetdcwd as *const ()) },
    Export { name: "_findfirst64i32", ptr: Ptr(crate::ucrt::env::vc_stats::_findfirst64i32 as *const ()) },
    Export { name: "_findfirst64", ptr: Ptr(crate::ucrt::env::vc_stats::_findfirst64 as *const ()) },
    Export { name: "_findnext64i32", ptr: Ptr(crate::ucrt::env::vc_stats::_findnext64i32 as *const ()) },
    Export { name: "_findnext64", ptr: Ptr(crate::ucrt::env::vc_stats::_findnext64 as *const ()) },
    Export { name: "_wfindfirst32", ptr: Ptr(crate::ucrt::env::vc_stats::_wfindfirst32 as *const ()) },
    Export { name: "_wfindfirst64i32", ptr: Ptr(crate::ucrt::env::vc_stats::_wfindfirst64i32 as *const ()) },
    Export { name: "_wfindfirst64", ptr: Ptr(crate::ucrt::env::vc_stats::_wfindfirst64 as *const ()) },
    Export { name: "_wfindnext32", ptr: Ptr(crate::ucrt::env::vc_stats::_wfindnext32 as *const ()) },
    Export { name: "_wfindnext64i32", ptr: Ptr(crate::ucrt::env::vc_stats::_wfindnext64i32 as *const ()) },
    Export { name: "_wfindnext64", ptr: Ptr(crate::ucrt::env::vc_stats::_wfindnext64 as *const ()) },
    Export { name: "_wdupenv_s", ptr: Ptr(crate::msvcrt::startup::vc120::_wdupenv_s as *const ()) },
    Export { name: "_wsplitpath", ptr: Ptr(crate::msvcrt::validation::vc120::_wsplitpath as *const ()) },
    Export { name: "_fclose_nolock", ptr: Ptr(crate::msvcrt::validation::vc120::_fclose_nolock as *const ()) },
    Export { name: "_ungetwc_nolock", ptr: Ptr(crate::ucrt::stdio::_ungetwc_nolock as *const ()) },
    Export { name: "_wchmod", ptr: Ptr(crate::ucrt::env::vc_stats::_wchmod as *const ()) },
    Export { name: "_wsearchenv", ptr: Ptr(crate::msvcrt::validation::vc120::_wsearchenv as *const ()) },
    Export { name: "_wsearchenv_s", ptr: Ptr(crate::msvcrt::validation::vc120::_wsearchenv_s as *const ()) },
    Export { name: "_searchenv_s", ptr: Ptr(crate::msvcrt::validation::vc120::_searchenv_s as *const ()) },
    Export { name: "_findclose", ptr: Ptr(crate::ucrt::env::vc_stats::_findclose as *const ()) },
    Export { name: "_utime32", ptr: Ptr(crate::ucrt::stdio::_utime32 as *const ()) },
    Export { name: "_utime64", ptr: Ptr(crate::ucrt::stdio::_utime64 as *const ()) },
    Export { name: "_futime32", ptr: Ptr(crate::ucrt::stdio::_futime32 as *const ()) },
    Export { name: "_futime64", ptr: Ptr(crate::ucrt::stdio::_futime64 as *const ()) },
    Export { name: "_wutime32", ptr: Ptr(crate::ucrt::stdio::_wutime32 as *const ()) },
    Export { name: "_wutime64", ptr: Ptr(crate::ucrt::stdio::_wutime64 as *const ()) },
    Export { name: "_cwait", ptr: Ptr(crate::ucrt::process::_cwait as *const ()) },
    Export { name: "_spawnv", ptr: Ptr(crate::msvcrt::process::vc120::_spawnv as *const ()) },
    Export { name: "_spawnve", ptr: Ptr(crate::msvcrt::process::vc120::_spawnve as *const ()) },
    Export { name: "_spawnvp", ptr: Ptr(crate::msvcrt::process::vc120::_spawnvp as *const ()) },
    Export { name: "_spawnvpe", ptr: Ptr(crate::msvcrt::process::vc120::_spawnvpe as *const ()) },
    Export { name: "_execv", ptr: Ptr(crate::msvcrt::process::vc120::_execv as *const ()) },
    Export { name: "_execve", ptr: Ptr(crate::msvcrt::process::vc120::_execve as *const ()) },
    Export { name: "_execvp", ptr: Ptr(crate::msvcrt::process::vc120::_execvp as *const ()) },
    Export { name: "_execvpe", ptr: Ptr(crate::msvcrt::process::vc120::_execvpe as *const ()) },
    Export { name: "_Cbuild", ptr: Ptr(crate::bridge_entry!(m120_cbuild)) },
    Export { name: "_LCbuild", ptr: Ptr(crate::bridge_entry!(m120_cbuild)) },
    Export { name: "_FCbuild", ptr: Ptr(crate::bridge_entry!(m120_fcbuild)) },
    Export { name: "creal", ptr: Ptr(crate::bridge_entry!(m120_creal)) },
    Export { name: "crealf", ptr: Ptr(crate::bridge_entry!(m120_crealf)) },
    Export { name: "cimag", ptr: Ptr(crate::bridge_entry!(m120_cimag)) },
    Export { name: "cimagf", ptr: Ptr(crate::bridge_entry!(m120_cimagf)) },
    Export { name: "carg", ptr: Ptr(crate::bridge_entry!(m120_carg)) },
    Export { name: "cargf", ptr: Ptr(crate::bridge_entry!(m120_cargf)) },
    Export { name: "cexp", ptr: Ptr(crate::bridge_entry!(m120_cexp)) },
    Export { name: "_chgsignf", ptr: Ptr(crate::bridge_entry!(m120_chgsignf)) },
    Export { name: "acoshf", ptr: Ptr(crate::bridge_entry!(m120_acoshf)) },
    Export { name: "asinhf", ptr: Ptr(crate::bridge_entry!(m120_asinhf)) },
    Export { name: "atanhf", ptr: Ptr(crate::bridge_entry!(m120_atanhf)) },
    Export { name: "erff", ptr: Ptr(crate::bridge_entry!(m120_erff)) },
    Export { name: "erfcf", ptr: Ptr(crate::bridge_entry!(m120_erfcf)) },
    Export { name: "lgammaf", ptr: Ptr(crate::bridge_entry!(m120_lgammaf)) },
    Export { name: "tgammaf", ptr: Ptr(crate::bridge_entry!(m120_tgammaf)) },
    Export { name: "fdimf", ptr: Ptr(crate::bridge_entry!(m120_fdimf)) },
    Export { name: "logbf", ptr: Ptr(crate::bridge_entry!(m120_logbf)) },
    Export { name: "nexttoward", ptr: Ptr(crate::ucrt::math::nextafter as *const ()) },
    Export { name: "nexttowardf", ptr: Ptr(crate::bridge_entry!(m120_nexttowardf)) },
    Export { name: "nexttowardl", ptr: Ptr(crate::ucrt::math::nextafter as *const ()) },
    Export { name: "remquo", ptr: Ptr(crate::bridge_entry!(m120_remquo)) },
    Export { name: "remquof", ptr: Ptr(crate::bridge_entry!(m120_remquof)) },
    Export { name: "remquol", ptr: Ptr(crate::bridge_entry!(m120_remquo)) },
    Export { name: "scalbln", ptr: Ptr(crate::msvcrt::math::vc120::_scalb as *const ()) },
    Export { name: "scalblnf", ptr: Ptr(crate::msvcrt::math::vc120::_scalbf as *const ()) },
    Export { name: "scalblnl", ptr: Ptr(crate::msvcrt::math::vc120::_scalb as *const ()) },
    Export { name: "acoshl", ptr: Ptr(crate::ucrt::math::acosh as *const ()) },
    Export { name: "asinhl", ptr: Ptr(crate::ucrt::math::asinh as *const ()) },
    Export { name: "atanhl", ptr: Ptr(crate::ucrt::math::atanh as *const ()) },
    Export { name: "cbrtl", ptr: Ptr(crate::ucrt::math::cbrt as *const ()) },
    Export { name: "copysignl", ptr: Ptr(crate::ucrt::math::copysign as *const ()) },
    Export { name: "erfl", ptr: Ptr(crate::ucrt::math::erf as *const ()) },
    Export { name: "erfcl", ptr: Ptr(crate::ucrt::math::erfc as *const ()) },
    Export { name: "exp2l", ptr: Ptr(crate::ucrt::math::exp2 as *const ()) },
    Export { name: "expm1l", ptr: Ptr(crate::ucrt::math::expm1 as *const ()) },
    Export { name: "fdiml", ptr: Ptr(crate::ucrt::math::fdim as *const ()) },
    Export { name: "fmal", ptr: Ptr(crate::ucrt::math::fma as *const ()) },
    Export { name: "fmaxl", ptr: Ptr(crate::ucrt::math::fmax as *const ()) },
    Export { name: "fminl", ptr: Ptr(crate::ucrt::math::fmin as *const ()) },
    Export { name: "ilogbl", ptr: Ptr(crate::ucrt::math::ilogb as *const ()) },
    Export { name: "lgammal", ptr: Ptr(crate::ucrt::math::lgamma as *const ()) },
    Export { name: "llrintl", ptr: Ptr(crate::ucrt::math::llrint as *const ()) },
    Export { name: "llroundl", ptr: Ptr(crate::ucrt::math::llround as *const ()) },
    Export { name: "log1pl", ptr: Ptr(crate::ucrt::math::log1p as *const ()) },
    Export { name: "log2l", ptr: Ptr(crate::ucrt::math::log2 as *const ()) },
    Export { name: "logbl", ptr: Ptr(crate::ucrt::math::logb as *const ()) },
    Export { name: "lrintl", ptr: Ptr(crate::ucrt::math::lrint as *const ()) },
    Export { name: "lroundl", ptr: Ptr(crate::ucrt::math::lround as *const ()) },
    Export { name: "nanl", ptr: Ptr(crate::ucrt::math::nan as *const ()) },
    Export { name: "nearbyintl", ptr: Ptr(crate::ucrt::math::nearbyint as *const ()) },
    Export { name: "nextafterl", ptr: Ptr(crate::ucrt::math::nextafter as *const ()) },
    Export { name: "remainderl", ptr: Ptr(crate::msvcrt::math::vc120_remainder as *const ()) },
    Export { name: "rintl", ptr: Ptr(crate::ucrt::math::rint as *const ()) },
    Export { name: "roundl", ptr: Ptr(crate::ucrt::math::round as *const ()) },
    Export { name: "scalbnl", ptr: Ptr(crate::msvcrt::math::vc120::_scalb as *const ()) },
    Export { name: "tgammal", ptr: Ptr(crate::ucrt::math::tgamma as *const ()) },
    Export { name: "truncl", ptr: Ptr(crate::ucrt::math::trunc as *const ()) },
    Export { name: "imaxdiv", ptr: Ptr(crate::ucrt::convert::imaxdiv as *const ()) },
    Export { name: "fegetexceptflag", ptr: Ptr(crate::ucrt::runtime::msvcr120_fegetexceptflag as *const ()) },
    Export { name: "fesetexceptflag", ptr: Ptr(crate::ucrt::runtime::msvcr120_fesetexceptflag as *const ()) },
    Export { name: "feraiseexcept", ptr: Ptr(crate::ucrt::runtime::msvcr120_feraiseexcept as *const ()) },
    Export { name: "feupdateenv", ptr: Ptr(crate::ucrt::runtime::msvcr120_feupdateenv as *const ()) },

    // The Win64 exception payload is 24 bytes. Worker creation exceptions
    // add the inherited HRESULT at +24. The shared constructors normalize
    // the whole four-byte ownership field for pre-140 consumers.
    // SpinWait copies a borrowed callback and counters. The private locks
    // and _Context use their Win64 Concurrency Runtime layouts.
    Export { name: "??0_Context@details@Concurrency@@QEAA@PEAVContext@2@@Z", ptr: shared_concrt("??0_Context@details@Concurrency@@QEAA@PEAVContext@2@@Z") },
    Export { name: "??0_ReentrantLock@details@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0_ReentrantLock@details@Concurrency@@QEAA@XZ") },
    Export { name: "??0_SpinLock@details@Concurrency@@QEAA@AECJ@Z", ptr: shared_concrt("??0_SpinLock@details@Concurrency@@QEAA@AECJ@Z") },
    Export { name: "??0bad_target@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0bad_target@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0bad_target@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0bad_target@Concurrency@@QEAA@XZ") },
    Export { name: "??0context_self_unblock@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0context_self_unblock@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0context_self_unblock@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0context_self_unblock@Concurrency@@QEAA@XZ") },
    Export { name: "??0context_unblock_unbalanced@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0context_unblock_unbalanced@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0context_unblock_unbalanced@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0context_unblock_unbalanced@Concurrency@@QEAA@XZ") },
    Export { name: "??0default_scheduler_exists@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0default_scheduler_exists@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0default_scheduler_exists@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0default_scheduler_exists@Concurrency@@QEAA@XZ") },
    Export { name: "??0improper_scheduler_reference@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0improper_scheduler_reference@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0improper_scheduler_reference@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0improper_scheduler_reference@Concurrency@@QEAA@XZ") },
    Export { name: "??0invalid_link_target@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0invalid_link_target@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0invalid_link_target@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0invalid_link_target@Concurrency@@QEAA@XZ") },
    Export { name: "??0invalid_operation@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(crate::msvcrt::cxx::invalid_operation_ctor as *const ()) },
    Export { name: "??0invalid_operation@Concurrency@@QEAA@XZ", ptr: Ptr(crate::msvcrt::cxx::invalid_operation_default as *const ()) },
    Export { name: "??0invalid_oversubscribe_operation@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0invalid_oversubscribe_operation@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0invalid_oversubscribe_operation@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0invalid_oversubscribe_operation@Concurrency@@QEAA@XZ") },
    Export { name: "??0message_not_found@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0message_not_found@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0message_not_found@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0message_not_found@Concurrency@@QEAA@XZ") },
    Export { name: "??0nested_scheduler_missing_detach@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0nested_scheduler_missing_detach@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0nested_scheduler_missing_detach@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0nested_scheduler_missing_detach@Concurrency@@QEAA@XZ") },
    Export { name: "??0operation_timed_out@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0operation_timed_out@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0operation_timed_out@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0operation_timed_out@Concurrency@@QEAA@XZ") },
    Export { name: "??0scheduler_not_attached@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0scheduler_not_attached@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0scheduler_not_attached@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0scheduler_not_attached@Concurrency@@QEAA@XZ") },
    Export { name: "??0scheduler_worker_creation_error@Concurrency@@QEAA@J@Z", ptr: shared_concrt("??0scheduler_worker_creation_error@Concurrency@@QEAA@J@Z") },
    Export { name: "??0scheduler_worker_creation_error@Concurrency@@QEAA@PEBDJ@Z", ptr: shared_concrt("??0scheduler_worker_creation_error@Concurrency@@QEAA@PEBDJ@Z") },
    Export { name: "??0task_canceled@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(crate::msvcrt::cxx::task_canceled_ctor as *const ()) },
    Export { name: "??0task_canceled@Concurrency@@QEAA@XZ", ptr: Ptr(crate::msvcrt::cxx::task_canceled_default as *const ()) },
    Export { name: "??0unsupported_os@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0unsupported_os@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0unsupported_os@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0unsupported_os@Concurrency@@QEAA@XZ") },
    Export { name: "??1_SpinLock@details@Concurrency@@QEAA@XZ", ptr: shared_concrt("??1_SpinLock@details@Concurrency@@QEAA@XZ") },
    Export { name: "??4?$_SpinWait@$00@details@Concurrency@@QEAAAEAV012@AEBV012@@Z", ptr: shared_concrt("??4?$_SpinWait@$00@details@Concurrency@@QEAAAEAV012@AEBV012@@Z") },
    Export { name: "??4?$_SpinWait@$0A@@details@Concurrency@@QEAAAEAV012@AEBV012@@Z", ptr: shared_concrt("??4?$_SpinWait@$0A@@details@Concurrency@@QEAAAEAV012@AEBV012@@Z") },
    Export { name: "??_F_Context@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("??_F_Context@details@Concurrency@@QEAAXXZ") },
    Export { name: "?CaptureCallstack@platform@details@Concurrency@@YA_KPEAPEAX_K1@Z", ptr: Ptr(crate::msvcrt::capture::capture_callstack as *const ()) },
    Export { name: "?GetExecutionContextId@Concurrency@@YAIXZ", ptr: shared_concrt("?GetExecutionContextId@Concurrency@@YAIXZ") },
    Export { name: "?GetOSVersion@Concurrency@@YA?AW4OSVersion@IResourceManager@1@XZ", ptr: shared_concrt("?GetOSVersion@Concurrency@@YA?AW4OSVersion@IResourceManager@1@XZ") },
    Export { name: "?GetProcessorCount@Concurrency@@YAIXZ", ptr: shared_concrt("?GetProcessorCount@Concurrency@@YAIXZ") },
    Export { name: "?GetProcessorNodeCount@Concurrency@@YAIXZ", ptr: shared_concrt("?GetProcessorNodeCount@Concurrency@@YAIXZ") },
    Export { name: "?GetSchedulerId@Concurrency@@YAIXZ", ptr: shared_concrt("?GetSchedulerId@Concurrency@@YAIXZ") },
    Export { name: "?_Acquire@_ReentrantLock@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("?_Acquire@_ReentrantLock@details@Concurrency@@QEAAXXZ") },
    Export { name: "?_AcquireRead@_ReaderWriterLock@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("?_AcquireRead@_ReaderWriterLock@details@Concurrency@@QEAAXXZ") },
    Export { name: "?_AcquireWrite@_ReaderWriterLock@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("?_AcquireWrite@_ReaderWriterLock@details@Concurrency@@QEAAXXZ") },
    Export { name: "?_GetCurrentInlineDepth@_StackGuard@details@Concurrency@@CAAEA_KXZ", ptr: shared_concrt("?_GetCurrentInlineDepth@_StackGuard@details@Concurrency@@CAAEA_KXZ") },
    Export { name: "?_Release@_ReentrantLock@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("?_Release@_ReentrantLock@details@Concurrency@@QEAAXXZ") },
    Export { name: "?_ReleaseRead@_ReaderWriterLock@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("?_ReleaseRead@_ReaderWriterLock@details@Concurrency@@QEAAXXZ") },
    Export { name: "?_ReleaseWrite@_ReaderWriterLock@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("?_ReleaseWrite@_ReaderWriterLock@details@Concurrency@@QEAAXXZ") },
    Export { name: "?_TryAcquire@_ReentrantLock@details@Concurrency@@QEAA_NXZ", ptr: shared_concrt("?_TryAcquire@_ReentrantLock@details@Concurrency@@QEAA_NXZ") },
    Export { name: "?_TryAcquireWrite@_ReaderWriterLock@details@Concurrency@@QEAA_NXZ", ptr: shared_concrt("?_TryAcquireWrite@_ReaderWriterLock@details@Concurrency@@QEAA_NXZ") },
    Export { name: "?_UnderlyingYield@details@Concurrency@@YAXXZ", ptr: shared_concrt("?_UnderlyingYield@details@Concurrency@@YAXXZ") },

    Export { name: "??0?$_SpinWait@$00@details@Concurrency@@QEAA@P6AXXZ@Z", ptr: shared_concrt("??0?$_SpinWait@$00@details@Concurrency@@QEAA@P6AXXZ@Z") },
    Export { name: "??0?$_SpinWait@$0A@@details@Concurrency@@QEAA@P6AXXZ@Z", ptr: shared_concrt("??0?$_SpinWait@$0A@@details@Concurrency@@QEAA@P6AXXZ@Z") },
    Export { name: "??0SchedulerPolicy@Concurrency@@QEAA@_KZZ", ptr: shared_concrt("??0SchedulerPolicy@Concurrency@@QEAA@_KZZ") },
    Export { name: "??0SchedulerPolicy@Concurrency@@QEAA@AEBV01@@Z", ptr: shared_concrt("??0SchedulerPolicy@Concurrency@@QEAA@AEBV01@@Z") },
    Export { name: "??0SchedulerPolicy@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0SchedulerPolicy@Concurrency@@QEAA@XZ") },
    Export { name: "??0_Condition_variable@details@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0_Condition_variable@details@Concurrency@@QEAA@XZ") },
    Export { name: "??0_NonReentrantBlockingLock@details@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0_NonReentrantBlockingLock@details@Concurrency@@QEAA@XZ") },
    Export { name: "??0_NonReentrantPPLLock@details@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0_NonReentrantPPLLock@details@Concurrency@@QEAA@XZ") },
    Export { name: "??0_ReaderWriterLock@details@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0_ReaderWriterLock@details@Concurrency@@QEAA@XZ") },
    Export { name: "??0_ReentrantBlockingLock@details@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0_ReentrantBlockingLock@details@Concurrency@@QEAA@XZ") },
    Export { name: "??0_ReentrantPPLLock@details@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0_ReentrantPPLLock@details@Concurrency@@QEAA@XZ") },
    Export { name: "??0_Scheduler@details@Concurrency@@QEAA@PEAVScheduler@2@@Z", ptr: shared_concrt("??0_Scheduler@details@Concurrency@@QEAA@PEAVScheduler@2@@Z") },
    Export { name: "??0_Scoped_lock@_NonReentrantPPLLock@details@Concurrency@@QEAA@AEAV123@@Z", ptr: shared_concrt("??0_Scoped_lock@_NonReentrantPPLLock@details@Concurrency@@QEAA@AEAV123@@Z") },
    Export { name: "??0_Scoped_lock@_ReentrantPPLLock@details@Concurrency@@QEAA@AEAV123@@Z", ptr: shared_concrt("??0_Scoped_lock@_ReentrantPPLLock@details@Concurrency@@QEAA@AEAV123@@Z") },
    Export { name: "??0_Timer@details@Concurrency@@IEAA@I_N@Z", ptr: shared_concrt("??0_Timer@details@Concurrency@@IEAA@I_N@Z") },
    Export { name: "??0critical_section@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0critical_section@Concurrency@@QEAA@XZ") },
    Export { name: "??0event@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0event@Concurrency@@QEAA@XZ") },
    Export { name: "??0improper_lock@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0improper_lock@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0improper_lock@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0improper_lock@Concurrency@@QEAA@XZ") },
    Export { name: "??0improper_scheduler_attach@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0improper_scheduler_attach@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0improper_scheduler_attach@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0improper_scheduler_attach@Concurrency@@QEAA@XZ") },
    Export { name: "??0improper_scheduler_detach@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0improper_scheduler_detach@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0improper_scheduler_detach@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0improper_scheduler_detach@Concurrency@@QEAA@XZ") },
    Export { name: "??0invalid_multiple_scheduling@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0invalid_multiple_scheduling@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0invalid_multiple_scheduling@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0invalid_multiple_scheduling@Concurrency@@QEAA@XZ") },
    Export { name: "??0invalid_scheduler_policy_key@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0invalid_scheduler_policy_key@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0invalid_scheduler_policy_key@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0invalid_scheduler_policy_key@Concurrency@@QEAA@XZ") },
    Export { name: "??0invalid_scheduler_policy_thread_specification@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0invalid_scheduler_policy_thread_specification@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0invalid_scheduler_policy_thread_specification@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0invalid_scheduler_policy_thread_specification@Concurrency@@QEAA@XZ") },
    Export { name: "??0invalid_scheduler_policy_value@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0invalid_scheduler_policy_value@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0invalid_scheduler_policy_value@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0invalid_scheduler_policy_value@Concurrency@@QEAA@XZ") },
    Export { name: "??0missing_wait@Concurrency@@QEAA@PEBD@Z", ptr: shared_concrt("??0missing_wait@Concurrency@@QEAA@PEBD@Z") },
    Export { name: "??0missing_wait@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0missing_wait@Concurrency@@QEAA@XZ") },
    Export { name: "??0reader_writer_lock@Concurrency@@QEAA@XZ", ptr: shared_concrt("??0reader_writer_lock@Concurrency@@QEAA@XZ") },
    Export { name: "??0scheduler_resource_allocation_error@Concurrency@@QEAA@J@Z", ptr: shared_concrt("??0scheduler_resource_allocation_error@Concurrency@@QEAA@J@Z") },
    Export { name: "??0scheduler_resource_allocation_error@Concurrency@@QEAA@PEBDJ@Z", ptr: shared_concrt("??0scheduler_resource_allocation_error@Concurrency@@QEAA@PEBDJ@Z") },
    Export { name: "??0scoped_lock@critical_section@Concurrency@@QEAA@AEAV12@@Z", ptr: shared_concrt("??0scoped_lock@critical_section@Concurrency@@QEAA@AEAV12@@Z") },
    Export { name: "??0scoped_lock@reader_writer_lock@Concurrency@@QEAA@AEAV12@@Z", ptr: shared_concrt("??0scoped_lock@reader_writer_lock@Concurrency@@QEAA@AEAV12@@Z") },
    Export { name: "??0scoped_lock_read@reader_writer_lock@Concurrency@@QEAA@AEAV12@@Z", ptr: shared_concrt("??0scoped_lock_read@reader_writer_lock@Concurrency@@QEAA@AEAV12@@Z") },
    Export { name: "??1SchedulerPolicy@Concurrency@@QEAA@XZ", ptr: shared_concrt("??1SchedulerPolicy@Concurrency@@QEAA@XZ") },
    Export { name: "??1_Condition_variable@details@Concurrency@@QEAA@XZ", ptr: shared_concrt("??1_Condition_variable@details@Concurrency@@QEAA@XZ") },
    Export { name: "??1_NonReentrantBlockingLock@details@Concurrency@@QEAA@XZ", ptr: shared_concrt("??1_NonReentrantBlockingLock@details@Concurrency@@QEAA@XZ") },
    Export { name: "??1_ReentrantBlockingLock@details@Concurrency@@QEAA@XZ", ptr: shared_concrt("??1_ReentrantBlockingLock@details@Concurrency@@QEAA@XZ") },
    Export { name: "??1_Scoped_lock@_NonReentrantPPLLock@details@Concurrency@@QEAA@XZ", ptr: shared_concrt("??1_Scoped_lock@_NonReentrantPPLLock@details@Concurrency@@QEAA@XZ") },
    Export { name: "??1_Scoped_lock@_ReentrantPPLLock@details@Concurrency@@QEAA@XZ", ptr: shared_concrt("??1_Scoped_lock@_ReentrantPPLLock@details@Concurrency@@QEAA@XZ") },
    Export { name: "??1_Timer@details@Concurrency@@MEAA@XZ", ptr: shared_concrt("??1_Timer@details@Concurrency@@MEAA@XZ") },
    Export { name: "??1critical_section@Concurrency@@QEAA@XZ", ptr: shared_concrt("??1critical_section@Concurrency@@QEAA@XZ") },
    Export { name: "??1event@Concurrency@@QEAA@XZ", ptr: shared_concrt("??1event@Concurrency@@QEAA@XZ") },
    Export { name: "??1reader_writer_lock@Concurrency@@QEAA@XZ", ptr: shared_concrt("??1reader_writer_lock@Concurrency@@QEAA@XZ") },
    Export { name: "??1scoped_lock@critical_section@Concurrency@@QEAA@XZ", ptr: shared_concrt("??1scoped_lock@critical_section@Concurrency@@QEAA@XZ") },
    Export { name: "??1scoped_lock@reader_writer_lock@Concurrency@@QEAA@XZ", ptr: shared_concrt("??1scoped_lock@reader_writer_lock@Concurrency@@QEAA@XZ") },
    Export { name: "??1scoped_lock_read@reader_writer_lock@Concurrency@@QEAA@XZ", ptr: shared_concrt("??1scoped_lock_read@reader_writer_lock@Concurrency@@QEAA@XZ") },
    Export { name: "??4SchedulerPolicy@Concurrency@@QEAAAEAV01@AEBV01@@Z", ptr: shared_concrt("??4SchedulerPolicy@Concurrency@@QEAAAEAV01@AEBV01@@Z") },
    Export { name: "??_F?$_SpinWait@$00@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("??_F?$_SpinWait@$00@details@Concurrency@@QEAAXXZ") },
    Export { name: "??_F?$_SpinWait@$0A@@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("??_F?$_SpinWait@$0A@@details@Concurrency@@QEAAXXZ") },
    Export { name: "??_F_Scheduler@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("??_F_Scheduler@details@Concurrency@@QEAAXXZ") },
    Export { name: "?Alloc@Concurrency@@YAPEAX_K@Z", ptr: shared_concrt("?Alloc@Concurrency@@YAPEAX_K@Z") },
    Export { name: "?Block@Context@Concurrency@@SAXXZ", ptr: shared_concrt("?Block@Context@Concurrency@@SAXXZ") },
    Export { name: "?Create@CurrentScheduler@Concurrency@@SAXAEBVSchedulerPolicy@2@@Z", ptr: shared_concrt("?Create@CurrentScheduler@Concurrency@@SAXAEBVSchedulerPolicy@2@@Z") },
    Export { name: "?Create@Scheduler@Concurrency@@SAPEAV12@AEBVSchedulerPolicy@2@@Z", ptr: shared_concrt("?Create@Scheduler@Concurrency@@SAPEAV12@AEBVSchedulerPolicy@2@@Z") },
    Export { name: "?CreateScheduleGroup@CurrentScheduler@Concurrency@@SAPEAVScheduleGroup@2@AEAVlocation@2@@Z", ptr: shared_concrt("?CreateScheduleGroup@CurrentScheduler@Concurrency@@SAPEAVScheduleGroup@2@AEAVlocation@2@@Z") },
    Export { name: "?CreateScheduleGroup@CurrentScheduler@Concurrency@@SAPEAVScheduleGroup@2@XZ", ptr: shared_concrt("?CreateScheduleGroup@CurrentScheduler@Concurrency@@SAPEAVScheduleGroup@2@XZ") },
    Export { name: "?CurrentContext@Context@Concurrency@@SAPEAV12@XZ", ptr: shared_concrt("?CurrentContext@Context@Concurrency@@SAPEAV12@XZ") },
    Export { name: "?Detach@CurrentScheduler@Concurrency@@SAXXZ", ptr: shared_concrt("?Detach@CurrentScheduler@Concurrency@@SAXXZ") },
    Export { name: "?Free@Concurrency@@YAXPEAX@Z", ptr: shared_concrt("?Free@Concurrency@@YAXPEAX@Z") },
    Export { name: "?Get@CurrentScheduler@Concurrency@@SAPEAVScheduler@2@XZ", ptr: shared_concrt("?Get@CurrentScheduler@Concurrency@@SAPEAVScheduler@2@XZ") },
    Export { name: "?GetNumberOfVirtualProcessors@CurrentScheduler@Concurrency@@SAIXZ", ptr: shared_concrt("?GetNumberOfVirtualProcessors@CurrentScheduler@Concurrency@@SAIXZ") },
    Export { name: "?GetPolicy@CurrentScheduler@Concurrency@@SA?AVSchedulerPolicy@2@XZ", ptr: shared_concrt("?GetPolicy@CurrentScheduler@Concurrency@@SA?AVSchedulerPolicy@2@XZ") },
    Export { name: "?GetPolicyValue@SchedulerPolicy@Concurrency@@QEBAIW4PolicyElementKey@2@@Z", ptr: shared_concrt("?GetPolicyValue@SchedulerPolicy@Concurrency@@QEBAIW4PolicyElementKey@2@@Z") },
    Export { name: "?Id@Context@Concurrency@@SAIXZ", ptr: shared_concrt("?Id@Context@Concurrency@@SAIXZ") },
    Export { name: "?Id@CurrentScheduler@Concurrency@@SAIXZ", ptr: shared_concrt("?Id@CurrentScheduler@Concurrency@@SAIXZ") },
    Export { name: "?IsAvailableLocation@CurrentScheduler@Concurrency@@SA_NAEBVlocation@2@@Z", ptr: shared_concrt("?IsAvailableLocation@CurrentScheduler@Concurrency@@SA_NAEBVlocation@2@@Z") },
    Export { name: "?IsCurrentTaskCollectionCanceling@Context@Concurrency@@SA_NXZ", ptr: shared_concrt("?IsCurrentTaskCollectionCanceling@Context@Concurrency@@SA_NXZ") },
    Export { name: "?Oversubscribe@Context@Concurrency@@SAX_N@Z", ptr: shared_concrt("?Oversubscribe@Context@Concurrency@@SAX_N@Z") },
    Export { name: "?RegisterShutdownEvent@CurrentScheduler@Concurrency@@SAXPEAX@Z", ptr: shared_concrt("?RegisterShutdownEvent@CurrentScheduler@Concurrency@@SAXPEAX@Z") },
    Export { name: "?ResetDefaultSchedulerPolicy@Scheduler@Concurrency@@SAXXZ", ptr: shared_concrt("?ResetDefaultSchedulerPolicy@Scheduler@Concurrency@@SAXXZ") },
    Export { name: "?ScheduleGroupId@Context@Concurrency@@SAIXZ", ptr: shared_concrt("?ScheduleGroupId@Context@Concurrency@@SAIXZ") },
    Export { name: "?ScheduleTask@CurrentScheduler@Concurrency@@SAXP6AXPEAX@Z0@Z", ptr: shared_concrt("?ScheduleTask@CurrentScheduler@Concurrency@@SAXP6AXPEAX@Z0@Z") },
    Export { name: "?ScheduleTask@CurrentScheduler@Concurrency@@SAXP6AXPEAX@Z0AEAVlocation@2@@Z", ptr: shared_concrt("?ScheduleTask@CurrentScheduler@Concurrency@@SAXP6AXPEAX@Z0AEAVlocation@2@@Z") },
    Export { name: "?SetConcurrencyLimits@SchedulerPolicy@Concurrency@@QEAAXII@Z", ptr: shared_concrt("?SetConcurrencyLimits@SchedulerPolicy@Concurrency@@QEAAXII@Z") },
    Export { name: "?SetDefaultSchedulerPolicy@Scheduler@Concurrency@@SAXAEBVSchedulerPolicy@2@@Z", ptr: shared_concrt("?SetDefaultSchedulerPolicy@Scheduler@Concurrency@@SAXAEBVSchedulerPolicy@2@@Z") },
    Export { name: "?SetPolicyValue@SchedulerPolicy@Concurrency@@QEAAIW4PolicyElementKey@2@I@Z", ptr: shared_concrt("?SetPolicyValue@SchedulerPolicy@Concurrency@@QEAAIW4PolicyElementKey@2@I@Z") },
    Export { name: "?VirtualProcessorId@Context@Concurrency@@SAIXZ", ptr: shared_concrt("?VirtualProcessorId@Context@Concurrency@@SAIXZ") },
    Export { name: "?Yield@Context@Concurrency@@SAXXZ", ptr: shared_concrt("?Yield@Context@Concurrency@@SAXXZ") },
    Export { name: "?_Acquire@_NonReentrantBlockingLock@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("?_Acquire@_NonReentrantBlockingLock@details@Concurrency@@QEAAXXZ") },
    Export { name: "?_Acquire@_NonReentrantPPLLock@details@Concurrency@@QEAAXPEAX@Z", ptr: shared_concrt("?_Acquire@_NonReentrantPPLLock@details@Concurrency@@QEAAXPEAX@Z") },
    Export { name: "?_Acquire@_ReentrantBlockingLock@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("?_Acquire@_ReentrantBlockingLock@details@Concurrency@@QEAAXXZ") },
    Export { name: "?_Acquire@_ReentrantPPLLock@details@Concurrency@@QEAAXPEAX@Z", ptr: shared_concrt("?_Acquire@_ReentrantPPLLock@details@Concurrency@@QEAAXPEAX@Z") },
    Export { name: "?_CurrentContext@_Context@details@Concurrency@@SA?AV123@XZ", ptr: shared_concrt("?_CurrentContext@_Context@details@Concurrency@@SA?AV123@XZ") },
    Export { name: "?_DoYield@?$_SpinWait@$00@details@Concurrency@@IEAAXXZ", ptr: shared_concrt("?_DoYield@?$_SpinWait@$00@details@Concurrency@@IEAAXXZ") },
    Export { name: "?_DoYield@?$_SpinWait@$0A@@details@Concurrency@@IEAAXXZ", ptr: shared_concrt("?_DoYield@?$_SpinWait@$0A@@details@Concurrency@@IEAAXXZ") },
    Export { name: "?_Get@_CurrentScheduler@details@Concurrency@@SA?AV_Scheduler@23@XZ", ptr: shared_concrt("?_Get@_CurrentScheduler@details@Concurrency@@SA?AV_Scheduler@23@XZ") },
    Export { name: "?_GetConcurrency@details@Concurrency@@YAIXZ", ptr: shared_concrt("?_GetConcurrency@details@Concurrency@@YAIXZ") },
    Export { name: "?_GetNumberOfVirtualProcessors@_CurrentScheduler@details@Concurrency@@SAIXZ", ptr: shared_concrt("?_GetNumberOfVirtualProcessors@_CurrentScheduler@details@Concurrency@@SAIXZ") },
    Export { name: "?_GetScheduler@_Scheduler@details@Concurrency@@QEAAPEAVScheduler@3@XZ", ptr: shared_concrt("?_GetScheduler@_Scheduler@details@Concurrency@@QEAAPEAVScheduler@3@XZ") },
    Export { name: "?_Id@_CurrentScheduler@details@Concurrency@@SAIXZ", ptr: shared_concrt("?_Id@_CurrentScheduler@details@Concurrency@@SAIXZ") },
    Export { name: "?_IsSynchronouslyBlocked@_Context@details@Concurrency@@QEBA_NXZ", ptr: shared_concrt("?_IsSynchronouslyBlocked@_Context@details@Concurrency@@QEBA_NXZ") },
    Export { name: "?_NumberOfSpins@?$_SpinWait@$00@details@Concurrency@@IEAAKXZ", ptr: shared_concrt("?_NumberOfSpins@?$_SpinWait@$00@details@Concurrency@@IEAAKXZ") },
    Export { name: "?_NumberOfSpins@?$_SpinWait@$0A@@details@Concurrency@@IEAAKXZ", ptr: shared_concrt("?_NumberOfSpins@?$_SpinWait@$0A@@details@Concurrency@@IEAAKXZ") },
    Export { name: "?_Reference@_Scheduler@details@Concurrency@@QEAAIXZ", ptr: shared_concrt("?_Reference@_Scheduler@details@Concurrency@@QEAAIXZ") },
    Export { name: "?_Release@_NonReentrantBlockingLock@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("?_Release@_NonReentrantBlockingLock@details@Concurrency@@QEAAXXZ") },
    Export { name: "?_Release@_NonReentrantPPLLock@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("?_Release@_NonReentrantPPLLock@details@Concurrency@@QEAAXXZ") },
    Export { name: "?_Release@_ReentrantBlockingLock@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("?_Release@_ReentrantBlockingLock@details@Concurrency@@QEAAXXZ") },
    Export { name: "?_Release@_ReentrantPPLLock@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("?_Release@_ReentrantPPLLock@details@Concurrency@@QEAAXXZ") },
    Export { name: "?_Release@_Scheduler@details@Concurrency@@QEAAIXZ", ptr: shared_concrt("?_Release@_Scheduler@details@Concurrency@@QEAAIXZ") },
    Export { name: "?_Reset@?$_SpinWait@$00@details@Concurrency@@IEAAXXZ", ptr: shared_concrt("?_Reset@?$_SpinWait@$00@details@Concurrency@@IEAAXXZ") },
    Export { name: "?_Reset@?$_SpinWait@$0A@@details@Concurrency@@IEAAXXZ", ptr: shared_concrt("?_Reset@?$_SpinWait@$0A@@details@Concurrency@@IEAAXXZ") },
    Export { name: "?_ScheduleTask@_CurrentScheduler@details@Concurrency@@SAXP6AXPEAX@Z0@Z", ptr: shared_concrt("?_ScheduleTask@_CurrentScheduler@details@Concurrency@@SAXP6AXPEAX@Z0@Z") },
    Export { name: "?_SetSpinCount@?$_SpinWait@$00@details@Concurrency@@QEAAXI@Z", ptr: shared_concrt("?_SetSpinCount@?$_SpinWait@$00@details@Concurrency@@QEAAXI@Z") },
    Export { name: "?_SetSpinCount@?$_SpinWait@$0A@@details@Concurrency@@QEAAXI@Z", ptr: shared_concrt("?_SetSpinCount@?$_SpinWait@$0A@@details@Concurrency@@QEAAXI@Z") },
    Export { name: "?_ShouldSpinAgain@?$_SpinWait@$00@details@Concurrency@@IEAA_NXZ", ptr: shared_concrt("?_ShouldSpinAgain@?$_SpinWait@$00@details@Concurrency@@IEAA_NXZ") },
    Export { name: "?_ShouldSpinAgain@?$_SpinWait@$0A@@details@Concurrency@@IEAA_NXZ", ptr: shared_concrt("?_ShouldSpinAgain@?$_SpinWait@$0A@@details@Concurrency@@IEAA_NXZ") },
    Export { name: "?_SpinOnce@?$_SpinWait@$00@details@Concurrency@@QEAA_NXZ", ptr: shared_concrt("?_SpinOnce@?$_SpinWait@$00@details@Concurrency@@QEAA_NXZ") },
    Export { name: "?_SpinOnce@?$_SpinWait@$0A@@details@Concurrency@@QEAA_NXZ", ptr: shared_concrt("?_SpinOnce@?$_SpinWait@$0A@@details@Concurrency@@QEAA_NXZ") },
    Export { name: "?_SpinYield@Context@Concurrency@@SAXXZ", ptr: shared_concrt("?_SpinYield@Context@Concurrency@@SAXXZ") },
    Export { name: "?_Start@_Timer@details@Concurrency@@IEAAXXZ", ptr: shared_concrt("?_Start@_Timer@details@Concurrency@@IEAAXXZ") },
    Export { name: "?_Stop@_Timer@details@Concurrency@@IEAAXXZ", ptr: shared_concrt("?_Stop@_Timer@details@Concurrency@@IEAAXXZ") },
    Export { name: "?_Trace_agents@Concurrency@@YAXW4Agents_EventType@1@_JZZ", ptr: shared_concrt("?_Trace_agents@Concurrency@@YAXW4Agents_EventType@1@_JZZ") },
    Export { name: "?_Trace_ppl_function@Concurrency@@YAXAEBU_GUID@@EW4ConcRT_EventType@1@@Z", ptr: shared_concrt("?_Trace_ppl_function@Concurrency@@YAXAEBU_GUID@@EW4ConcRT_EventType@1@@Z") },
    Export { name: "?_TryAcquire@_NonReentrantBlockingLock@details@Concurrency@@QEAA_NXZ", ptr: shared_concrt("?_TryAcquire@_NonReentrantBlockingLock@details@Concurrency@@QEAA_NXZ") },
    Export { name: "?_TryAcquire@_ReentrantBlockingLock@details@Concurrency@@QEAA_NXZ", ptr: shared_concrt("?_TryAcquire@_ReentrantBlockingLock@details@Concurrency@@QEAA_NXZ") },
    Export { name: "?_Value@_SpinCount@details@Concurrency@@SAIXZ", ptr: shared_concrt("?_Value@_SpinCount@details@Concurrency@@SAIXZ") },
    Export { name: "?_Yield@_Context@details@Concurrency@@SAXXZ", ptr: shared_concrt("?_Yield@_Context@details@Concurrency@@SAXXZ") },
    Export { name: "?get_error_code@scheduler_resource_allocation_error@Concurrency@@QEBAJXZ", ptr: shared_concrt("?get_error_code@scheduler_resource_allocation_error@Concurrency@@QEBAJXZ") },
    Export { name: "?lock@critical_section@Concurrency@@QEAAXXZ", ptr: shared_concrt("?lock@critical_section@Concurrency@@QEAAXXZ") },
    Export { name: "?lock@reader_writer_lock@Concurrency@@QEAAXXZ", ptr: shared_concrt("?lock@reader_writer_lock@Concurrency@@QEAAXXZ") },
    Export { name: "?lock_read@reader_writer_lock@Concurrency@@QEAAXXZ", ptr: shared_concrt("?lock_read@reader_writer_lock@Concurrency@@QEAAXXZ") },
    Export { name: "?native_handle@critical_section@Concurrency@@QEAAAEAV12@XZ", ptr: shared_concrt("?native_handle@critical_section@Concurrency@@QEAAAEAV12@XZ") },
    Export { name: "?notify_all@_Condition_variable@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("?notify_all@_Condition_variable@details@Concurrency@@QEAAXXZ") },
    Export { name: "?notify_one@_Condition_variable@details@Concurrency@@QEAAXXZ", ptr: shared_concrt("?notify_one@_Condition_variable@details@Concurrency@@QEAAXXZ") },
    Export { name: "?reset@event@Concurrency@@QEAAXXZ", ptr: shared_concrt("?reset@event@Concurrency@@QEAAXXZ") },
    Export { name: "?set@event@Concurrency@@QEAAXXZ", ptr: shared_concrt("?set@event@Concurrency@@QEAAXXZ") },
    Export { name: "?try_lock@critical_section@Concurrency@@QEAA_NXZ", ptr: shared_concrt("?try_lock@critical_section@Concurrency@@QEAA_NXZ") },
    Export { name: "?try_lock@reader_writer_lock@Concurrency@@QEAA_NXZ", ptr: shared_concrt("?try_lock@reader_writer_lock@Concurrency@@QEAA_NXZ") },
    Export { name: "?try_lock_for@critical_section@Concurrency@@QEAA_NI@Z", ptr: shared_concrt("?try_lock_for@critical_section@Concurrency@@QEAA_NI@Z") },
    Export { name: "?try_lock_read@reader_writer_lock@Concurrency@@QEAA_NXZ", ptr: shared_concrt("?try_lock_read@reader_writer_lock@Concurrency@@QEAA_NXZ") },
    Export { name: "?unlock@critical_section@Concurrency@@QEAAXXZ", ptr: shared_concrt("?unlock@critical_section@Concurrency@@QEAAXXZ") },
    Export { name: "?unlock@reader_writer_lock@Concurrency@@QEAAXXZ", ptr: shared_concrt("?unlock@reader_writer_lock@Concurrency@@QEAAXXZ") },
    Export { name: "?wait@Concurrency@@YAXI@Z", ptr: shared_concrt("?wait@Concurrency@@YAXI@Z") },
    Export { name: "?wait@_Condition_variable@details@Concurrency@@QEAAXAEAVcritical_section@3@@Z", ptr: shared_concrt("?wait@_Condition_variable@details@Concurrency@@QEAAXAEAVcritical_section@3@@Z") },
    Export { name: "?wait@event@Concurrency@@QEAA_KI@Z", ptr: shared_concrt("?wait@event@Concurrency@@QEAA_KI@Z") },
    Export { name: "?wait_for@_Condition_variable@details@Concurrency@@QEAA_NAEAVcritical_section@3@I@Z", ptr: shared_concrt("?wait_for@_Condition_variable@details@Concurrency@@QEAA_NAEAVcritical_section@3@I@Z") },
    Export { name: "?wait_for_multiple@event@Concurrency@@SA_KPEAPEAV12@_K_NI@Z", ptr: shared_concrt("?wait_for_multiple@event@Concurrency@@SA_KPEAPEAV12@_K_NI@Z") },

    // Direct forwards to `ucrt`, `msvcrt`, `vcruntime140`, `crtdll`, `msvcm80` (668 entries)
    Export { name: "__uncaught_exception", ptr: Ptr(crate::misc::vcruntime140::__uncaught_exception as *const ()) },
    Export { name: "_CxxThrowException", ptr: Ptr(crate::ucrt::runtime::_CxxThrowException as *const ()) },
    Export { name: "_Getdays", ptr: Ptr(crate::ucrt::time::_Getdays as *const ()) },
    Export { name: "_Getmonths", ptr: Ptr(crate::ucrt::time::_Getmonths as *const ()) },
    Export { name: "_Gettnames", ptr: Ptr(crate::ucrt::time::_Gettnames as *const ()) },
    Export { name: "_Strftime", ptr: Ptr(crate::msvcrt::lctime::vc110::_Strftime as *const ()) },
    Export { name: "_W_Getdays", ptr: Ptr(crate::ucrt::time::_W_Getdays as *const ()) },
    Export { name: "_W_Getmonths", ptr: Ptr(crate::ucrt::time::_W_Getmonths as *const ()) },
    Export { name: "_W_Gettnames", ptr: Ptr(crate::ucrt::time::_W_Gettnames as *const ()) },
    Export { name: "_Wcsftime", ptr: Ptr(crate::msvcrt::lctime::vc110::_Wcsftime as *const ()) },
    Export { name: "_XcptFilter", ptr: Ptr(crate::ucrt::runtime::_XcptFilter as *const ()) },
    Export { name: "__AdjustPointer", ptr: Ptr(crate::misc::vcruntime140::__AdjustPointer as *const ()) },
    Export { name: "__C_specific_handler", ptr: Ptr(crate::ucrt::runtime::__C_specific_handler as *const ()) },
    Export { name: "__CxxFrameHandler3", ptr: Ptr(crate::ucrt::runtime::__CxxFrameHandler3 as *const ()) },
    Export { name: "__RTDynamicCast", ptr: Ptr(crate::misc::vcruntime140::__RTDynamicCast as *const ()) },
    Export { name: "__RTtypeid", ptr: Ptr(crate::misc::vcruntime140::__RTtypeid as *const ()) },
    Export { name: "___lc_codepage_func", ptr: Ptr(crate::ucrt::locale::___lc_codepage_func as *const ()) },
    Export { name: "___lc_collate_cp_func", ptr: Ptr(crate::ucrt::locale::___lc_collate_cp_func as *const ()) },
    Export { name: "___lc_locale_name_func", ptr: Ptr(crate::ucrt::locale::___lc_locale_name_func as *const ()) },
    Export { name: "___mb_cur_max_func", ptr: Ptr(crate::ucrt::locale::___mb_cur_max_func as *const ()) },
    Export { name: "___mb_cur_max_l_func", ptr: Ptr(crate::ucrt::locale::___mb_cur_max_l_func as *const ()) },
    Export { name: "__daylight", ptr: Ptr(crate::ucrt::time::__daylight as *const ()) },
    Export { name: "__dllonexit", ptr: Ptr(crate::msvcrt::__dllonexit as *const ()) },
    Export { name: "__doserrno", ptr: Ptr(crate::ucrt::errno::__doserrno as *const ()) },
    Export { name: "__dstbias", ptr: Ptr(crate::ucrt::time::__dstbias as *const ()) },
    Export { name: "__fpecode", ptr: Ptr(crate::ucrt::runtime::__fpecode as *const ()) },
    Export { name: "__iob_func", ptr: Ptr(crate::msvcrt::__iob_func as *const ()) },
    Export { name: "__isascii", ptr: Ptr(crate::ucrt::string::__isascii as *const ()) },
    Export { name: "__iscsym", ptr: Ptr(crate::ucrt::string::__iscsym as *const ()) },
    Export { name: "__iscsymf", ptr: Ptr(crate::ucrt::string::__iscsymf as *const ()) },
    Export { name: "__p___argc", ptr: Ptr(crate::ucrt::runtime::__p___argc as *const ()) },
    Export { name: "__p___argv", ptr: Ptr(crate::ucrt::runtime::__p___argv as *const ()) },
    Export { name: "__p___wargv", ptr: Ptr(crate::ucrt::runtime::__p___wargv as *const ()) },
    Export { name: "__p__acmdln", ptr: Ptr(crate::ucrt::runtime::__p__acmdln as *const ()) },
    Export { name: "__p__commode", ptr: Ptr(crate::ucrt::stdio::__p__commode as *const ()) },
    Export { name: "__p__environ", ptr: Ptr(crate::ucrt::runtime::__p__environ as *const ()) },
    Export { name: "__p__fmode", ptr: Ptr(crate::ucrt::stdio::__p__fmode as *const ()) },
    Export { name: "__p__pgmptr", ptr: Ptr(crate::ucrt::runtime::__p__pgmptr as *const ()) },
    Export { name: "__p__wcmdln", ptr: Ptr(crate::ucrt::runtime::__p__wcmdln as *const ()) },
    Export { name: "__p__wenviron", ptr: Ptr(crate::msvcrt::startup::__p__wenviron as *const ()) },
    Export { name: "__p__wpgmptr", ptr: Ptr(crate::ucrt::runtime::__p__wpgmptr as *const ()) },
    Export { name: "__pctype_func", ptr: Ptr(crate::ucrt::string::__pctype_func as *const ()) },
    Export { name: "__pwctype_func", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::__pwctype_func as *const ()) },
    Export { name: "__pxcptinfoptrs", ptr: Ptr(crate::ucrt::runtime::__pxcptinfoptrs as *const ()) },
    Export { name: "__setusermatherr", ptr: Ptr(crate::msvcrt::math::vc120::__setusermatherr as *const ()) },
    Export { name: "__strncnt", ptr: Ptr(crate::ucrt::string::__strncnt as *const ()) },
    Export { name: "__sys_errlist", ptr: Ptr(crate::ucrt::errno::__sys_errlist as *const ()) },
    Export { name: "__sys_nerr", ptr: Ptr(crate::ucrt::errno::__sys_nerr as *const ()) },
    Export { name: "__threadhandle", ptr: Ptr(crate::ucrt::runtime::__threadhandle as *const ()) },
    Export { name: "__threadid", ptr: Ptr(crate::ucrt::runtime::__threadid as *const ()) },
    Export { name: "__timezone", ptr: Ptr(crate::ucrt::time::__timezone as *const ()) },
    Export { name: "__toascii", ptr: Ptr(crate::ucrt::string::__toascii as *const ()) },
    Export { name: "__tzname", ptr: Ptr(crate::ucrt::time::__tzname as *const ()) },
    Export { name: "__unDName", ptr: Ptr(crate::ucrt::undname::__unDName as *const ()) },
    Export { name: "__unDNameEx", ptr: Ptr(crate::msvcrt::__unDNameEx as *const ()) },
    Export { name: "_abs64", ptr: Ptr(crate::ucrt::convert::_abs64 as *const ()) },
    Export { name: "_access", ptr: Ptr(crate::msvcrt::validation::vc120::_access as *const ()) },
    Export { name: "_access_s", ptr: Ptr(crate::msvcrt::validation::vc120::_access_s as *const ()) },
    Export { name: "_aligned_free", ptr: Ptr(crate::ucrt::heap::_aligned_free as *const ()) },
    Export { name: "_aligned_malloc", ptr: Ptr(crate::msvcrt::utility::vc120::_aligned_malloc as *const ()) },
    Export { name: "_aligned_msize", ptr: Ptr(crate::msvcrt::utility::vc120::_aligned_msize as *const ()) },
    Export { name: "_aligned_offset_malloc", ptr: Ptr(crate::msvcrt::utility::vc120::_aligned_offset_malloc as *const ()) },
    Export { name: "_aligned_offset_realloc", ptr: Ptr(crate::msvcrt::utility::vc120::_aligned_offset_realloc as *const ()) },
    Export { name: "_aligned_realloc", ptr: Ptr(crate::msvcrt::utility::vc120::_aligned_realloc as *const ()) },
    Export { name: "_aligned_recalloc", ptr: Ptr(crate::msvcrt::utility::vc120::_aligned_recalloc as *const ()) },
    Export { name: "_amsg_exit", ptr: Ptr(crate::msvcrt::startup::msvcr120_amsg_exit as *const ()) },
    Export { name: "_assert", ptr: Ptr(crate::msvcrt::startup::vc120::_assert as *const ()) },
    Export { name: "_atof_l", ptr: Ptr(crate::msvcrt::numeric::vc120::_atof_l as *const ()) },
    Export { name: "_atoi64", ptr: Ptr(crate::msvcrt::integer::vc120::_atoi64 as *const ()) },
    Export { name: "_beginthread", ptr: Ptr(crate::msvcrt::startup::vc120::_beginthread as *const ()) },
    Export { name: "_beginthreadex", ptr: Ptr(crate::msvcrt::startup::vc120::_beginthreadex as *const ()) },
    Export { name: "_byteswap_uint64", ptr: Ptr(crate::ucrt::convert::_byteswap_uint64 as *const ()) },
    Export { name: "_byteswap_ulong", ptr: Ptr(crate::ucrt::convert::_byteswap_ulong as *const ()) },
    Export { name: "_byteswap_ushort", ptr: Ptr(crate::ucrt::convert::_byteswap_ushort as *const ()) },
    Export { name: "_c_exit", ptr: Ptr(crate::ucrt::runtime::_c_exit as *const ()) },
    Export { name: "_callnewh", ptr: Ptr(crate::ucrt::runtime::_callnewh as *const ()) },
    Export { name: "_cexit", ptr: Ptr(crate::ucrt::runtime::_cexit as *const ()) },
    Export { name: "_chdir", ptr: Ptr(crate::msvcrt::utility::vc120::_chdir as *const ()) },
    Export { name: "_chgsign", ptr: Ptr(crate::ucrt::math::_chgsign as *const ()) },
    Export { name: "_chsize", ptr: Ptr(crate::ucrt::stdio::_chsize as *const ()) },
    Export { name: "_chsize_s", ptr: Ptr(crate::ucrt::stdio::_chsize_s as *const ()) },
    Export { name: "_clearfp", ptr: Ptr(crate::ucrt::runtime::_clearfp as *const ()) },
    Export { name: "_close", ptr: Ptr(crate::ucrt::stdio::_close as *const ()) },
    Export { name: "_commit", ptr: Ptr(crate::msvcrt::validation::vc120::_commit as *const ()) },
    Export { name: "_configthreadlocale", ptr: Ptr(crate::msvcrt::collate::vc120::_configthreadlocale as *const ()) },
    Export { name: "_control87", ptr: Ptr(crate::ucrt::runtime::_control87 as *const ()) },
    Export { name: "_controlfp", ptr: Ptr(crate::ucrt::runtime::_controlfp as *const ()) },
    Export { name: "_controlfp_s", ptr: Ptr(crate::msvcrt::startup::vc120::_controlfp_s as *const ()) },
    Export { name: "_copysign", ptr: Ptr(crate::ucrt::math::_copysign as *const ()) },
    Export { name: "_copysignf", ptr: Ptr(crate::ucrt::math::_copysignf as *const ()) },
    Export { name: "_cputs", ptr: Ptr(crate::msvcrt::startup::vc120::_cputs as *const ()) },
    Export { name: "_create_locale", ptr: Ptr(crate::ucrt::locale::legacy_layout::msvcr120::_create_locale as *const ()) },
    Export { name: "_dclass", ptr: Ptr(crate::ucrt::math::_dclass as *const ()) },
    Export { name: "_difftime32", ptr: Ptr(crate::msvcrt::calendar::_difftime32 as *const ()) },
    Export { name: "_difftime64", ptr: Ptr(crate::msvcrt::calendar::_difftime64 as *const ()) },
    Export { name: "_dpcomp", ptr: Ptr(crate::ucrt::math::_dpcomp as *const ()) },
    Export { name: "_dsign", ptr: Ptr(crate::ucrt::math::_dsign as *const ()) },
    Export { name: "_dtest", ptr: Ptr(crate::ucrt::math::_dtest as *const ()) },
    Export { name: "_dup", ptr: Ptr(crate::ucrt::stdio::_dup as *const ()) },
    Export { name: "_dup2", ptr: Ptr(crate::ucrt::stdio::_dup2 as *const ()) },
    Export { name: "_dupenv_s", ptr: Ptr(crate::msvcrt::startup::vc120::_dupenv_s as *const ()) },
    Export { name: "_endthread", ptr: Ptr(crate::ucrt::runtime::_endthread as *const ()) },
    Export { name: "_endthreadex", ptr: Ptr(crate::ucrt::runtime::_endthreadex as *const ()) },
    Export { name: "_eof", ptr: Ptr(crate::ucrt::stdio::_eof as *const ()) },
    Export { name: "_errno", ptr: Ptr(crate::ucrt::errno::_errno as *const ()) },
    Export { name: "_exit", ptr: Ptr(crate::ucrt::runtime::_exit as *const ()) },
    Export { name: "_expand", ptr: Ptr(crate::msvcrt::utility::vc120::_expand as *const ()) },
    Export { name: "_fcloseall", ptr: Ptr(crate::ucrt::stdio::_fcloseall as *const ()) },
    Export { name: "_fdclass", ptr: Ptr(crate::ucrt::math::_fdclass as *const ()) },
    Export { name: "_fdopen", ptr: Ptr(crate::ucrt::stdio::_fdopen as *const ()) },
    Export { name: "_fdpcomp", ptr: Ptr(crate::ucrt::math::_fdpcomp as *const ()) },
    Export { name: "_fdsign", ptr: Ptr(crate::ucrt::math::_fdsign as *const ()) },
    Export { name: "_fdtest", ptr: Ptr(crate::ucrt::math::_fdtest as *const ()) },
    Export { name: "_fflush_nolock", ptr: Ptr(crate::msvcrt::validation::vc120::_fflush_nolock as *const ()) },
    Export { name: "_fgetc_nolock", ptr: Ptr(crate::ucrt::stdio::_fgetc_nolock as *const ()) },
    Export { name: "_fgetwc_nolock", ptr: Ptr(crate::ucrt::stdio::_fgetwc_nolock as *const ()) },
    Export { name: "_filelength", ptr: Ptr(crate::ucrt::stdio::_filelength as *const ()) },
    Export { name: "_filelengthi64", ptr: Ptr(crate::ucrt::stdio::_filelengthi64 as *const ()) },
    Export { name: "_fileno", ptr: Ptr(crate::ucrt::stdio::_fileno as *const ()) },
    Export { name: "_finite", ptr: Ptr(crate::ucrt::math::_finite as *const ()) },
    Export { name: "_flushall", ptr: Ptr(crate::ucrt::stdio::_flushall as *const ()) },
    Export { name: "_fpclass", ptr: Ptr(crate::ucrt::math::_fpclass as *const ()) },
    Export { name: "_fpreset", ptr: Ptr(crate::ucrt::runtime::_fpreset as *const ()) },
    Export { name: "_fputc_nolock", ptr: Ptr(crate::msvcrt::validation::vc120::_fputc_nolock as *const ()) },
    Export { name: "_fputwc_nolock", ptr: Ptr(crate::msvcrt::validation::vc120::_fputwc_nolock as *const ()) },
    Export { name: "_fread_nolock", ptr: Ptr(crate::ucrt::stdio::_fread_nolock as *const ()) },
    Export { name: "_free_locale", ptr: Ptr(crate::ucrt::locale::_free_locale as *const ()) },
    Export { name: "_fseek_nolock", ptr: Ptr(crate::ucrt::stdio::_fseek_nolock as *const ()) },
    Export { name: "_fseeki64", ptr: Ptr(crate::ucrt::stdio::_fseeki64 as *const ()) },
    Export { name: "_fseeki64_nolock", ptr: Ptr(crate::ucrt::stdio::_fseeki64_nolock as *const ()) },
    Export { name: "_fsopen", ptr: Ptr(crate::msvcrt::validation::vc120::_fsopen as *const ()) },
    Export { name: "_fstat32", ptr: Ptr(crate::ucrt::env::vc_stats::_fstat32 as *const ()) },
    Export { name: "_fstat32i64", ptr: Ptr(crate::ucrt::env::vc_stats::_fstat32i64 as *const ()) },
    Export { name: "_fstat64", ptr: Ptr(crate::ucrt::env::vc_stats::_fstat64 as *const ()) },
    Export { name: "_fstat64i32", ptr: Ptr(crate::ucrt::env::vc_stats::_fstat64i32 as *const ()) },
    Export { name: "_ftell_nolock", ptr: Ptr(crate::ucrt::stdio::_ftell_nolock as *const ()) },
    Export { name: "_ftelli64", ptr: Ptr(crate::ucrt::stdio::_ftelli64 as *const ()) },
    Export { name: "_ftelli64_nolock", ptr: Ptr(crate::ucrt::stdio::_ftelli64_nolock as *const ()) },
    Export { name: "_ftime64", ptr: Ptr(crate::msvcrt::calendar::vc120::_ftime64 as *const ()) },
    Export { name: "_ftime64_s", ptr: Ptr(crate::msvcrt::calendar::vc120::_ftime64_s as *const ()) },
    Export { name: "_fullpath", ptr: Ptr(crate::ucrt::env::_fullpath as *const ()) },
    Export { name: "_fwrite_nolock", ptr: Ptr(crate::ucrt::stdio::_fwrite_nolock as *const ()) },
    Export { name: "_get_current_locale", ptr: Ptr(crate::ucrt::locale::legacy_layout::msvcr120::_get_current_locale as *const ()) },
    Export { name: "_get_daylight", ptr: Ptr(crate::msvcrt::calendar::vc120::_get_daylight as *const ()) },
    Export { name: "_get_doserrno", ptr: Ptr(crate::ucrt::errno::_get_doserrno as *const ()) },
    Export { name: "_get_dstbias", ptr: Ptr(crate::msvcrt::calendar::vc120::_get_dstbias as *const ()) },
    Export { name: "_get_errno", ptr: Ptr(crate::ucrt::errno::_get_errno as *const ()) },
    Export { name: "_get_fmode", ptr: Ptr(crate::msvcrt::startup::vc120::_get_fmode as *const ()) },
    Export { name: "_get_heap_handle", ptr: Ptr(crate::ucrt::heap::_get_heap_handle as *const ()) },
    Export { name: "_get_invalid_parameter_handler", ptr: Ptr(crate::ucrt::runtime::_get_invalid_parameter_handler as *const ()) },
    Export { name: "_get_osfhandle", ptr: Ptr(crate::ucrt::stdio::_get_osfhandle as *const ()) },
    Export { name: "_get_pgmptr", ptr: Ptr(crate::msvcrt::startup::vc120::_get_pgmptr as *const ()) },
    Export { name: "_get_terminate", ptr: Ptr(crate::ucrt::runtime::_get_terminate as *const ()) },
    Export { name: "_get_timezone", ptr: Ptr(crate::msvcrt::calendar::vc120::_get_timezone as *const ()) },
    Export { name: "_get_wpgmptr", ptr: Ptr(crate::msvcrt::startup::vc120::_get_wpgmptr as *const ()) },
    Export { name: "_getc_nolock", ptr: Ptr(crate::ucrt::stdio::_getc_nolock as *const ()) },
    Export { name: "_getch", ptr: Ptr(crate::ucrt::runtime::_getch as *const ()) },
    Export { name: "_getcwd", ptr: Ptr(crate::ucrt::env::vc_stats::_getcwd as *const ()) },
    Export { name: "_getmaxstdio", ptr: Ptr(crate::ucrt::stdio::_getmaxstdio as *const ()) },
    Export { name: "_getmbcp", ptr: Ptr(crate::ucrt::locale::_getmbcp as *const ()) },
    Export { name: "_getpid", ptr: Ptr(crate::ucrt::runtime::_getpid as *const ()) },
    Export { name: "_gmtime32", ptr: Ptr(crate::msvcrt::calendar::vc120::_gmtime32 as *const ()) },
    Export { name: "_gmtime64", ptr: Ptr(crate::msvcrt::calendar::vc120::_gmtime64 as *const ()) },
    Export { name: "_gmtime64_s", ptr: Ptr(crate::msvcrt::calendar::vc120::_gmtime64_s as *const ()) },
    Export { name: "_heapchk", ptr: Ptr(crate::ucrt::heap::_heapchk as *const ()) },
    Export { name: "_heapmin", ptr: Ptr(crate::ucrt::heap::_heapmin as *const ()) },
    Export { name: "_heapwalk", ptr: Ptr(crate::msvcrt::utility::vc120::_heapwalk as *const ()) },
    Export { name: "_hypot", ptr: Ptr(crate::ucrt::math::_hypot as *const ()) },
    Export { name: "_hypotf", ptr: Ptr(crate::ucrt::math::_hypotf as *const ()) },
    Export { name: "_i64toa", ptr: Ptr(crate::msvcrt::integer::vc120::_i64toa as *const ()) },
    Export { name: "_i64toa_s", ptr: Ptr(crate::msvcrt::integer::vc120::_i64toa_s as *const ()) },
    Export { name: "_i64tow", ptr: Ptr(crate::msvcrt::integer::vc120::_i64tow as *const ()) },
    Export { name: "_i64tow_s", ptr: Ptr(crate::msvcrt::integer::vc120::_i64tow_s as *const ()) },
    Export { name: "_initterm", ptr: Ptr(crate::ucrt::runtime::_initterm as *const ()) },
    Export { name: "_initterm_e", ptr: Ptr(crate::ucrt::runtime::_initterm_e as *const ()) },
    Export { name: "_invalid_parameter", ptr: Ptr(crate::msvcrt::compat::msvcr120_invalid_parameter_args as *const ()) },
    Export { name: "_invalid_parameter_noinfo", ptr: Ptr(crate::msvcrt::compat::msvcr120_invalid_parameter_noinfo as *const ()) },
    Export { name: "_invalid_parameter_noinfo_noreturn", ptr: Ptr(crate::msvcrt::compat::msvcr120_invalid_parameter_noinfo_noreturn as *const ()) },
    Export { name: "_isalnum_l", ptr: Ptr(crate::ucrt::string::_isalnum_l as *const ()) },
    Export { name: "_isalpha_l", ptr: Ptr(crate::ucrt::string::_isalpha_l as *const ()) },
    Export { name: "_isatty", ptr: Ptr(crate::msvcrt::compat::_isatty as *const ()) },
    Export { name: "_iscntrl_l", ptr: Ptr(crate::ucrt::string::_iscntrl_l as *const ()) },
    Export { name: "_isctype", ptr: Ptr(crate::ucrt::string::_isctype as *const ()) },
    Export { name: "_isctype_l", ptr: Ptr(crate::ucrt::string::_isctype_l as *const ()) },
    Export { name: "_isdigit_l", ptr: Ptr(crate::ucrt::string::_isdigit_l as *const ()) },
    Export { name: "_isgraph_l", ptr: Ptr(crate::ucrt::string::_isgraph_l as *const ()) },
    Export { name: "_islower_l", ptr: Ptr(crate::ucrt::string::_islower_l as *const ()) },
    Export { name: "_isnan", ptr: Ptr(crate::ucrt::math::_isnan as *const ()) },
    Export { name: "_isnanf", ptr: Ptr(crate::ucrt::math::_isnanf as *const ()) },
    Export { name: "_isprint_l", ptr: Ptr(crate::ucrt::string::_isprint_l as *const ()) },
    Export { name: "_ispunct_l", ptr: Ptr(crate::ucrt::string::_ispunct_l as *const ()) },
    Export { name: "_isspace_l", ptr: Ptr(crate::ucrt::string::_isspace_l as *const ()) },
    Export { name: "_isupper_l", ptr: Ptr(crate::ucrt::string::_isupper_l as *const ()) },
    Export { name: "_iswctype_l", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::_iswctype_l as *const ()) },
    Export { name: "_isxdigit_l", ptr: Ptr(crate::ucrt::string::_isxdigit_l as *const ()) },
    Export { name: "_itoa", ptr: Ptr(crate::msvcrt::integer::vc120::_itoa as *const ()) },
    Export { name: "_itoa_s", ptr: Ptr(crate::msvcrt::integer::vc120::_itoa_s as *const ()) },
    Export { name: "_itow", ptr: Ptr(crate::msvcrt::integer::vc120::_itow as *const ()) },
    Export { name: "_itow_s", ptr: Ptr(crate::msvcrt::integer::vc120::_itow_s as *const ()) },
    Export { name: "_kbhit", ptr: Ptr(crate::ucrt::runtime::_kbhit as *const ()) },
    Export { name: "_ldclass", ptr: Ptr(crate::ucrt::math::_ldclass as *const ()) },
    Export { name: "_ldpcomp", ptr: Ptr(crate::ucrt::math::_ldpcomp as *const ()) },
    Export { name: "_ldsign", ptr: Ptr(crate::ucrt::math::_ldsign as *const ()) },
    Export { name: "_ldtest", ptr: Ptr(crate::ucrt::math::_ldtest as *const ()) },
    Export { name: "_localtime32", ptr: Ptr(crate::msvcrt::calendar::vc120::_localtime32 as *const ()) },
    Export { name: "_localtime64", ptr: Ptr(crate::msvcrt::calendar::vc120::_localtime64 as *const ()) },
    Export { name: "_localtime64_s", ptr: Ptr(crate::msvcrt::calendar::vc120::_localtime64_s as *const ()) },
    Export { name: "_lock", ptr: Ptr(crate::msvcrt::_lock as *const ()) },
    Export { name: "_lock_file", ptr: Ptr(crate::ucrt::stdio::_lock_file as *const ()) },
    Export { name: "_logb", ptr: Ptr(crate::msvcrt::math::vc120::_logb as *const ()) },
    Export { name: "_lrotl", ptr: Ptr(crate::ucrt::convert::_lrotl as *const ()) },
    Export { name: "_lrotr", ptr: Ptr(crate::ucrt::convert::_lrotr as *const ()) },
    Export { name: "_lseek", ptr: Ptr(crate::ucrt::stdio::_lseek as *const ()) },
    Export { name: "_lseeki64", ptr: Ptr(crate::ucrt::stdio::_lseeki64 as *const ()) },
    Export { name: "_ltoa", ptr: Ptr(crate::msvcrt::integer::vc120::_ltoa as *const ()) },
    Export { name: "_ltoa_s", ptr: Ptr(crate::msvcrt::integer::vc120::_ltoa_s as *const ()) },
    Export { name: "_ltow", ptr: Ptr(crate::msvcrt::integer::vc120::_ltow as *const ()) },
    Export { name: "_makepath", ptr: Ptr(crate::msvcrt::validation::vc120::_makepath as *const ()) },
    Export { name: "_makepath_s", ptr: Ptr(crate::msvcrt::validation::vc120::_makepath_s as *const ()) },
    // Win64 declarations shared by Wine 12.0-rc2 dlls/msvcr120/msvcr120.spec
    // and dlls/ucrtbase/ucrtbase.spec. Reuse the concrete CRT entry points
    // so locale snapshots, guest callbacks and mixed XMM slots stay intact.
    Export { name: "__iswcsym", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::__iswcsym as *const ()) },
    Export { name: "__iswcsymf", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::__iswcsymf as *const ()) },
    Export { name: "_isblank_l", ptr: Ptr(crate::ucrt::locale::_isblank_l as *const ()) },
    Export { name: "_isleadbyte_l", ptr: Ptr(crate::ucrt::locale::_isleadbyte_l as *const ()) },
    Export { name: "_ismbbkana", ptr: Ptr(crate::ucrt::locale::_ismbbkana as *const ()) },
    Export { name: "_ismbbkana_l", ptr: Ptr(crate::ucrt::locale::_ismbbkana_l as *const ()) },
    Export { name: "_ismbblead", ptr: Ptr(crate::ucrt::locale::_ismbblead as *const ()) },
    Export { name: "_ismbblead_l", ptr: Ptr(crate::ucrt::locale::_ismbblead_l as *const ()) },
    Export { name: "_ismbbtrail", ptr: Ptr(crate::ucrt::locale::_ismbbtrail as *const ()) },
    Export { name: "_ismbbtrail_l", ptr: Ptr(crate::ucrt::locale::_ismbbtrail_l as *const ()) },
    Export { name: "_ismbcalnum", ptr: Ptr(crate::ucrt::locale::_ismbcalnum as *const ()) },
    Export { name: "_ismbcalnum_l", ptr: Ptr(crate::ucrt::locale::_ismbcalnum_l as *const ()) },
    Export { name: "_ismbcalpha", ptr: Ptr(crate::ucrt::locale::_ismbcalpha as *const ()) },
    Export { name: "_ismbcalpha_l", ptr: Ptr(crate::ucrt::locale::_ismbcalpha_l as *const ()) },
    Export { name: "_ismbcdigit", ptr: Ptr(crate::ucrt::locale::_ismbcdigit as *const ()) },
    Export { name: "_ismbcdigit_l", ptr: Ptr(crate::ucrt::locale::_ismbcdigit_l as *const ()) },
    Export { name: "_ismbcgraph", ptr: Ptr(crate::ucrt::locale::_ismbcgraph as *const ()) },
    Export { name: "_ismbcgraph_l", ptr: Ptr(crate::ucrt::locale::_ismbcgraph_l as *const ()) },
    Export { name: "_ismbchira", ptr: Ptr(crate::ucrt::locale::_ismbchira as *const ()) },
    Export { name: "_ismbchira_l", ptr: Ptr(crate::ucrt::locale::_ismbchira_l as *const ()) },
    Export { name: "_ismbckata", ptr: Ptr(crate::ucrt::locale::_ismbckata as *const ()) },
    Export { name: "_ismbckata_l", ptr: Ptr(crate::ucrt::locale::_ismbckata_l as *const ()) },
    Export { name: "_ismbcl0", ptr: Ptr(crate::ucrt::locale::_ismbcl0 as *const ()) },
    Export { name: "_ismbcl0_l", ptr: Ptr(crate::ucrt::locale::_ismbcl0_l as *const ()) },
    Export { name: "_ismbcl1", ptr: Ptr(crate::ucrt::locale::_ismbcl1 as *const ()) },
    Export { name: "_ismbcl1_l", ptr: Ptr(crate::ucrt::locale::_ismbcl1_l as *const ()) },
    Export { name: "_ismbcl2", ptr: Ptr(crate::ucrt::locale::_ismbcl2 as *const ()) },
    Export { name: "_ismbcl2_l", ptr: Ptr(crate::ucrt::locale::_ismbcl2_l as *const ()) },
    Export { name: "_ismbclegal", ptr: Ptr(crate::ucrt::locale::_ismbclegal as *const ()) },
    Export { name: "_ismbclegal_l", ptr: Ptr(crate::ucrt::locale::_ismbclegal_l as *const ()) },
    Export { name: "_ismbclower", ptr: Ptr(crate::ucrt::locale::_ismbclower as *const ()) },
    Export { name: "_ismbclower_l", ptr: Ptr(crate::ucrt::locale::_ismbclower_l as *const ()) },
    Export { name: "_ismbcprint", ptr: Ptr(crate::ucrt::locale::_ismbcprint as *const ()) },
    Export { name: "_ismbcprint_l", ptr: Ptr(crate::ucrt::locale::_ismbcprint_l as *const ()) },
    Export { name: "_ismbcpunct", ptr: Ptr(crate::ucrt::locale::_ismbcpunct as *const ()) },
    Export { name: "_ismbcpunct_l", ptr: Ptr(crate::ucrt::locale::_ismbcpunct_l as *const ()) },
    Export { name: "_ismbcspace", ptr: Ptr(crate::ucrt::locale::_ismbcspace as *const ()) },
    Export { name: "_ismbcspace_l", ptr: Ptr(crate::ucrt::locale::_ismbcspace_l as *const ()) },
    Export { name: "_ismbcsymbol", ptr: Ptr(crate::ucrt::locale::_ismbcsymbol as *const ()) },
    Export { name: "_ismbcsymbol_l", ptr: Ptr(crate::ucrt::locale::_ismbcsymbol_l as *const ()) },
    Export { name: "_ismbcupper", ptr: Ptr(crate::ucrt::locale::_ismbcupper as *const ()) },
    Export { name: "_ismbcupper_l", ptr: Ptr(crate::ucrt::locale::_ismbcupper_l as *const ()) },
    Export { name: "_ismbslead", ptr: Ptr(crate::msvcrt::collate::vc120::_ismbslead as *const ()) },
    Export { name: "_ismbslead_l", ptr: Ptr(crate::msvcrt::collate::vc120::_ismbslead_l as *const ()) },
    Export { name: "_ismbstrail", ptr: Ptr(crate::msvcrt::collate::vc120::_ismbstrail as *const ()) },
    Export { name: "_ismbstrail_l", ptr: Ptr(crate::msvcrt::collate::vc120::_ismbstrail_l as *const ()) },
    Export { name: "_iswalnum_l", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::_iswalnum_l as *const ()) },
    Export { name: "_iswalpha_l", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::_iswalpha_l as *const ()) },
    Export { name: "_iswblank_l", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::_iswblank_l as *const ()) },
    Export { name: "_iswcntrl_l", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::_iswcntrl_l as *const ()) },
    Export { name: "_iswdigit_l", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::_iswdigit_l as *const ()) },
    Export { name: "_iswgraph_l", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::_iswgraph_l as *const ()) },
    Export { name: "_iswlower_l", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::_iswlower_l as *const ()) },
    Export { name: "_iswprint_l", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::_iswprint_l as *const ()) },
    Export { name: "_iswpunct_l", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::_iswpunct_l as *const ()) },
    Export { name: "_iswspace_l", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::_iswspace_l as *const ()) },
    Export { name: "_iswupper_l", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::_iswupper_l as *const ()) },
    Export { name: "_iswxdigit_l", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::_iswxdigit_l as *const ()) },
    Export { name: "_mbbtombc", ptr: Ptr(crate::ucrt::locale::_mbbtombc as *const ()) },
    Export { name: "_mbbtombc_l", ptr: Ptr(crate::ucrt::locale::_mbbtombc_l as *const ()) },
    Export { name: "_mbbtype", ptr: Ptr(crate::ucrt::locale::_mbbtype as *const ()) },
    Export { name: "_mbbtype_l", ptr: Ptr(crate::ucrt::locale::_mbbtype_l as *const ()) },
    Export { name: "_mbcjistojms", ptr: Ptr(crate::ucrt::locale::_mbcjistojms as *const ()) },
    Export { name: "_mbcjistojms_l", ptr: Ptr(crate::ucrt::locale::_mbcjistojms_l as *const ()) },
    Export { name: "_mbcjmstojis", ptr: Ptr(crate::ucrt::locale::_mbcjmstojis as *const ()) },
    Export { name: "_mbcjmstojis_l", ptr: Ptr(crate::ucrt::locale::_mbcjmstojis_l as *const ()) },
    Export { name: "_mbctohira", ptr: Ptr(crate::ucrt::locale::_mbctohira as *const ()) },
    Export { name: "_mbctohira_l", ptr: Ptr(crate::ucrt::locale::_mbctohira_l as *const ()) },
    Export { name: "_mbctokata", ptr: Ptr(crate::ucrt::locale::_mbctokata as *const ()) },
    Export { name: "_mbctokata_l", ptr: Ptr(crate::ucrt::locale::_mbctokata_l as *const ()) },
    Export { name: "_mbctombb", ptr: Ptr(crate::ucrt::locale::_mbctombb as *const ()) },
    Export { name: "_mbctombb_l", ptr: Ptr(crate::ucrt::locale::_mbctombb_l as *const ()) },
    Export { name: "_mbsbtype", ptr: Ptr(crate::msvcrt::collate::vc120::_mbsbtype as *const ()) },
    Export { name: "_mbsbtype_l", ptr: Ptr(crate::msvcrt::collate::vc120::_mbsbtype_l as *const ()) },
    Export { name: "_mbscoll", ptr: Ptr(crate::msvcrt::collate::vc120::_mbscoll as *const ()) },
    Export { name: "_mbscoll_l", ptr: Ptr(crate::msvcrt::collate::vc120::_mbscoll_l as *const ()) },
    Export { name: "_mbsicoll", ptr: Ptr(crate::msvcrt::collate::vc120::_mbsicoll as *const ()) },
    Export { name: "_mbsicoll_l", ptr: Ptr(crate::msvcrt::collate::vc120::_mbsicoll_l as *const ()) },
    Export { name: "_mbsnbcoll", ptr: Ptr(crate::msvcrt::collate::vc120::_mbsnbcoll as *const ()) },
    Export { name: "_mbsnbcoll_l", ptr: Ptr(crate::msvcrt::collate::vc120::_mbsnbcoll_l as *const ()) },
    Export { name: "_mbsnbicoll", ptr: Ptr(crate::msvcrt::collate::vc120::_mbsnbicoll as *const ()) },
    Export { name: "_mbsnbicoll_l", ptr: Ptr(crate::msvcrt::collate::vc120::_mbsnbicoll_l as *const ()) },
    Export { name: "_strcoll_l", ptr: Ptr(crate::msvcrt::collate::vc120::_strcoll_l as *const ()) },
    Export { name: "_stricoll_l", ptr: Ptr(crate::msvcrt::collate::vc120::_stricoll_l as *const ()) },
    Export { name: "_strncoll_l", ptr: Ptr(crate::msvcrt::collate::vc120::_strncoll_l as *const ()) },
    Export { name: "_strnicoll_l", ptr: Ptr(crate::msvcrt::collate::vc120::_strnicoll_l as *const ()) },
    Export { name: "_strxfrm_l", ptr: Ptr(crate::msvcrt::collate::vc120::_strxfrm_l as *const ()) },
    Export { name: "_wcscoll_l", ptr: Ptr(crate::msvcrt::collate::vc120::_wcscoll_l as *const ()) },
    Export { name: "_wcsicoll_l", ptr: Ptr(crate::msvcrt::collate::vc120::_wcsicoll_l as *const ()) },
    Export { name: "_wcsncoll_l", ptr: Ptr(crate::msvcrt::collate::vc120::_wcsncoll_l as *const ()) },
    Export { name: "_wcsnicoll_l", ptr: Ptr(crate::msvcrt::collate::vc120::_wcsnicoll_l as *const ()) },
    Export { name: "_wcsxfrm_l", ptr: Ptr(crate::msvcrt::collate::vc120::_wcsxfrm_l as *const ()) },
    Export { name: "_mbccpy", ptr: Ptr(crate::ucrt::string::_mbccpy as *const ()) },
    Export { name: "_mbccpy_l", ptr: Ptr(crate::ucrt::string::_mbccpy_l as *const ()) },
    Export { name: "_mbccpy_s", ptr: Ptr(crate::ucrt::string::_mbccpy_s as *const ()) },
    Export { name: "_mbccpy_s_l", ptr: Ptr(crate::ucrt::string::_mbccpy_s_l as *const ()) },
    Export { name: "_mbclen", ptr: Ptr(crate::ucrt::string::_mbclen as *const ()) },
    Export { name: "_mbclen_l", ptr: Ptr(crate::ucrt::string::_mbclen_l as *const ()) },
    Export { name: "_mbctolower", ptr: Ptr(crate::ucrt::string::_mbctolower as *const ()) },
    Export { name: "_mbctolower_l", ptr: Ptr(crate::ucrt::string::_mbctolower_l as *const ()) },
    Export { name: "_mbctoupper", ptr: Ptr(crate::ucrt::string::_mbctoupper as *const ()) },
    Export { name: "_mbctoupper_l", ptr: Ptr(crate::ucrt::string::_mbctoupper_l as *const ()) },
    Export { name: "_mbscat_s", ptr: Ptr(crate::ucrt::string::_mbscat_s as *const ()) },
    Export { name: "_mbscat_s_l", ptr: Ptr(crate::ucrt::string::_mbscat_s_l as *const ()) },
    Export { name: "_mbschr", ptr: Ptr(crate::ucrt::string::_mbschr as *const ()) },
    Export { name: "_mbschr_l", ptr: Ptr(crate::ucrt::string::_mbschr_l as *const ()) },
    Export { name: "_mbscpy_s", ptr: Ptr(crate::ucrt::string::_mbscpy_s as *const ()) },
    Export { name: "_mbscpy_s_l", ptr: Ptr(crate::ucrt::string::_mbscpy_s_l as *const ()) },
    Export { name: "_mbscspn", ptr: Ptr(crate::ucrt::string::_mbscspn as *const ()) },
    Export { name: "_mbscspn_l", ptr: Ptr(crate::ucrt::string::_mbscspn_l as *const ()) },
    Export { name: "_mbsdec", ptr: Ptr(crate::ucrt::string::_mbsdec as *const ()) },
    Export { name: "_mbsdec_l", ptr: Ptr(crate::ucrt::string::_mbsdec_l as *const ()) },
    Export { name: "_mbsicmp", ptr: Ptr(crate::ucrt::string::_mbsicmp as *const ()) },
    Export { name: "_mbsicmp_l", ptr: Ptr(crate::ucrt::string::_mbsicmp_l as *const ()) },
    Export { name: "_mbsinc", ptr: Ptr(crate::ucrt::string::_mbsinc as *const ()) },
    Export { name: "_mbsinc_l", ptr: Ptr(crate::ucrt::string::_mbsinc_l as *const ()) },
    Export { name: "_mbslen", ptr: Ptr(crate::ucrt::string::_mbslen as *const ()) },
    Export { name: "_mbslen_l", ptr: Ptr(crate::ucrt::string::_mbslen_l as *const ()) },
    Export { name: "_mbslwr", ptr: Ptr(crate::ucrt::string::_mbslwr as *const ()) },
    Export { name: "_mbslwr_l", ptr: Ptr(crate::ucrt::string::_mbslwr_l as *const ()) },
    Export { name: "_mbslwr_s", ptr: Ptr(crate::ucrt::string::_mbslwr_s as *const ()) },
    Export { name: "_mbslwr_s_l", ptr: Ptr(crate::ucrt::string::_mbslwr_s_l as *const ()) },
    Export { name: "_mbsnbcat", ptr: Ptr(crate::ucrt::string::_mbsnbcat as *const ()) },
    Export { name: "_mbsnbcat_l", ptr: Ptr(crate::ucrt::string::_mbsnbcat_l as *const ()) },
    Export { name: "_mbsnbcat_s", ptr: Ptr(crate::ucrt::string::_mbsnbcat_s as *const ()) },
    Export { name: "_mbsnbcat_s_l", ptr: Ptr(crate::ucrt::string::_mbsnbcat_s_l as *const ()) },
    Export { name: "_mbsnbcmp", ptr: Ptr(crate::ucrt::string::_mbsnbcmp as *const ()) },
    Export { name: "_mbsnbcmp_l", ptr: Ptr(crate::ucrt::string::_mbsnbcmp_l as *const ()) },
    Export { name: "_mbsnbcnt", ptr: Ptr(crate::ucrt::string::_mbsnbcnt as *const ()) },
    Export { name: "_mbsnbcnt_l", ptr: Ptr(crate::ucrt::string::_mbsnbcnt_l as *const ()) },
    Export { name: "_mbsnbcpy", ptr: Ptr(crate::ucrt::string::_mbsnbcpy as *const ()) },
    Export { name: "_mbsnbcpy_l", ptr: Ptr(crate::ucrt::string::_mbsnbcpy_l as *const ()) },
    Export { name: "_mbsnbcpy_s", ptr: Ptr(crate::ucrt::string::_mbsnbcpy_s as *const ()) },
    Export { name: "_mbsnbcpy_s_l", ptr: Ptr(crate::ucrt::string::_mbsnbcpy_s_l as *const ()) },
    Export { name: "_mbsnbicmp", ptr: Ptr(crate::ucrt::string::_mbsnbicmp as *const ()) },
    Export { name: "_mbsnbicmp_l", ptr: Ptr(crate::ucrt::string::_mbsnbicmp_l as *const ()) },
    Export { name: "_mbsnbset", ptr: Ptr(crate::ucrt::string::_mbsnbset as *const ()) },
    Export { name: "_mbsnbset_l", ptr: Ptr(crate::ucrt::string::_mbsnbset_l as *const ()) },
    Export { name: "_mbsncat", ptr: Ptr(crate::ucrt::string::_mbsncat as *const ()) },
    Export { name: "_mbsncat_l", ptr: Ptr(crate::ucrt::string::_mbsncat_l as *const ()) },
    Export { name: "_mbsnccnt", ptr: Ptr(crate::ucrt::string::_mbsnccnt as *const ()) },
    Export { name: "_mbsnccnt_l", ptr: Ptr(crate::ucrt::string::_mbsnccnt_l as *const ()) },
    Export { name: "_mbsncmp", ptr: Ptr(crate::ucrt::string::_mbsncmp as *const ()) },
    Export { name: "_mbsncmp_l", ptr: Ptr(crate::ucrt::string::_mbsncmp_l as *const ()) },
    Export { name: "_mbsncpy", ptr: Ptr(crate::ucrt::string::_mbsncpy as *const ()) },
    Export { name: "_mbsncpy_l", ptr: Ptr(crate::ucrt::string::_mbsncpy_l as *const ()) },
    Export { name: "_mbsncpy_s", ptr: Ptr(crate::ucrt::string::_mbsncpy_s as *const ()) },
    Export { name: "_mbsncpy_s_l", ptr: Ptr(crate::ucrt::string::_mbsncpy_s_l as *const ()) },
    Export { name: "_mbsnextc", ptr: Ptr(crate::ucrt::string::_mbsnextc as *const ()) },
    Export { name: "_mbsnextc_l", ptr: Ptr(crate::ucrt::string::_mbsnextc_l as *const ()) },
    Export { name: "_mbsnicmp", ptr: Ptr(crate::ucrt::string::_mbsnicmp as *const ()) },
    Export { name: "_mbsnicmp_l", ptr: Ptr(crate::ucrt::string::_mbsnicmp_l as *const ()) },
    Export { name: "_mbsninc", ptr: Ptr(crate::ucrt::string::_mbsninc as *const ()) },
    Export { name: "_mbsnlen", ptr: Ptr(crate::ucrt::string::_mbsnlen as *const ()) },
    Export { name: "_mbsnlen_l", ptr: Ptr(crate::ucrt::string::_mbsnlen_l as *const ()) },
    Export { name: "_mbsnset", ptr: Ptr(crate::ucrt::string::_mbsnset as *const ()) },
    Export { name: "_mbsnset_l", ptr: Ptr(crate::ucrt::string::_mbsnset_l as *const ()) },
    Export { name: "_mbspbrk", ptr: Ptr(crate::ucrt::string::_mbspbrk as *const ()) },
    Export { name: "_mbspbrk_l", ptr: Ptr(crate::ucrt::string::_mbspbrk_l as *const ()) },
    Export { name: "_mbsrchr", ptr: Ptr(crate::ucrt::string::_mbsrchr as *const ()) },
    Export { name: "_mbsrchr_l", ptr: Ptr(crate::ucrt::string::_mbsrchr_l as *const ()) },
    Export { name: "_mbsrev", ptr: Ptr(crate::ucrt::string::_mbsrev as *const ()) },
    Export { name: "_mbsrev_l", ptr: Ptr(crate::ucrt::string::_mbsrev_l as *const ()) },
    Export { name: "_mbsset", ptr: Ptr(crate::ucrt::string::_mbsset as *const ()) },
    Export { name: "_mbsset_l", ptr: Ptr(crate::ucrt::string::_mbsset_l as *const ()) },
    Export { name: "_mbsspn", ptr: Ptr(crate::ucrt::string::_mbsspn as *const ()) },
    Export { name: "_mbsspn_l", ptr: Ptr(crate::ucrt::string::_mbsspn_l as *const ()) },
    Export { name: "_mbsspnp", ptr: Ptr(crate::ucrt::string::_mbsspnp as *const ()) },
    Export { name: "_mbsspnp_l", ptr: Ptr(crate::ucrt::string::_mbsspnp_l as *const ()) },
    Export { name: "_mbsstr", ptr: Ptr(crate::ucrt::mbcs::legacy::_mbsstr as *const ()) },
    Export { name: "_mbstok", ptr: Ptr(crate::ucrt::string::_mbstok as *const ()) },
    Export { name: "_mbstok_l", ptr: Ptr(crate::ucrt::string::_mbstok_l as *const ()) },
    Export { name: "_mbstok_s", ptr: Ptr(crate::ucrt::string::_mbstok_s as *const ()) },
    Export { name: "_mbstok_s_l", ptr: Ptr(crate::ucrt::string::_mbstok_s_l as *const ()) },
    Export { name: "_mbsupr", ptr: Ptr(crate::ucrt::string::_mbsupr as *const ()) },
    Export { name: "_mbsupr_l", ptr: Ptr(crate::ucrt::string::_mbsupr_l as *const ()) },
    Export { name: "_mbsupr_s", ptr: Ptr(crate::ucrt::string::_mbsupr_s as *const ()) },
    Export { name: "_mbsupr_s_l", ptr: Ptr(crate::ucrt::string::_mbsupr_s_l as *const ()) },
    Export { name: "_memicmp_l", ptr: Ptr(crate::msvcrt::secure::vc120::_memicmp_l as *const ()) },
    Export { name: "_strlwr_l", ptr: Ptr(crate::msvcrt::secure::vc120::_strlwr_l as *const ()) },
    Export { name: "_strlwr_s_l", ptr: Ptr(crate::msvcrt::secure::vc120::_strlwr_s_l as *const ()) },
    Export { name: "_strnset_s", ptr: Ptr(crate::msvcrt::secure::vc120::_strnset_s as *const ()) },
    Export { name: "_strupr_l", ptr: Ptr(crate::msvcrt::secure::vc120::_strupr_l as *const ()) },
    Export { name: "_strupr_s_l", ptr: Ptr(crate::msvcrt::secure::vc120::_strupr_s_l as *const ()) },
    Export { name: "_wcslwr_l", ptr: Ptr(crate::msvcrt::secure::vc120::_wcslwr_l as *const ()) },
    Export { name: "_wcslwr_s_l", ptr: Ptr(crate::msvcrt::secure::vc120::_wcslwr_s_l as *const ()) },
    Export { name: "_wcsnset_s", ptr: Ptr(crate::msvcrt::secure::vc120::_wcsnset_s as *const ()) },
    Export { name: "_wcsset_s", ptr: Ptr(crate::msvcrt::secure::vc120::_wcsset_s as *const ()) },
    Export { name: "_wcsupr_l", ptr: Ptr(crate::msvcrt::secure::vc120::_wcsupr_l as *const ()) },
    Export { name: "_wcsupr_s_l", ptr: Ptr(crate::msvcrt::secure::vc120::_wcsupr_s_l as *const ()) },
    Export { name: "_atodbl", ptr: Ptr(crate::msvcrt::numeric::vc120::_atodbl as *const ()) },
    Export { name: "_atodbl_l", ptr: Ptr(crate::msvcrt::numeric::vc120::_atodbl_l as *const ()) },
    Export { name: "_atoflt", ptr: Ptr(crate::msvcrt::numeric::vc120::_atoflt as *const ()) },
    Export { name: "_atoflt_l", ptr: Ptr(crate::msvcrt::numeric::vc120::_atoflt_l as *const ()) },
    Export { name: "_atoi64_l", ptr: Ptr(crate::msvcrt::integer::vc120::_atoi64_l as *const ()) },
    Export { name: "_atoi_l", ptr: Ptr(crate::msvcrt::integer::vc120::_atoi_l as *const ()) },
    Export { name: "_atol_l", ptr: Ptr(crate::msvcrt::integer::vc120::_atol_l as *const ()) },
    Export { name: "_atoll_l", ptr: Ptr(crate::msvcrt::integer::vc120::_atoll_l as *const ()) },
    Export { name: "_lfind_s", ptr: Ptr(crate::msvcrt::utility::vc120::_lfind_s as *const ()) },
    Export { name: "_ltow_s", ptr: Ptr(crate::msvcrt::integer::vc120::_ltow_s as *const ()) },
    Export { name: "_mblen_l", ptr: Ptr(crate::ucrt::convert::_mblen_l as *const ()) },
    Export { name: "_mbstowcs_l", ptr: Ptr(crate::ucrt::convert::_mbstowcs_l as *const ()) },
    Export { name: "_mbstowcs_s_l", ptr: Ptr(crate::msvcrt::multibyte::vc120::_mbstowcs_s_l as *const ()) },
    Export { name: "_mbtowc_l", ptr: Ptr(crate::ucrt::convert::_mbtowc_l as *const ()) },
    Export { name: "_strtoimax_l", ptr: Ptr(crate::msvcrt::integer::vc120::_strtoimax_l as *const ()) },
    Export { name: "_strtold_l", ptr: Ptr(crate::msvcrt::numeric::vc120::_strtod_l as *const ()) },
    Export { name: "_strtoll_l", ptr: Ptr(crate::msvcrt::integer::vc120::_strtoll_l as *const ()) },
    Export { name: "_strtoull_l", ptr: Ptr(crate::msvcrt::integer::vc120::_strtoull_l as *const ()) },
    Export { name: "_strtoumax_l", ptr: Ptr(crate::msvcrt::integer::vc120::_strtoumax_l as *const ()) },
    Export { name: "_ultow_s", ptr: Ptr(crate::msvcrt::integer::vc120::_ultow_s as *const ()) },
    Export { name: "_wcstod_l", ptr: Ptr(crate::msvcrt::numeric::vc120::_wcstod_l as *const ()) },
    Export { name: "_wcstof_l", ptr: Ptr(crate::msvcrt::numeric::vc120::_wcstof_l as *const ()) },
    Export { name: "_wcstoi64_l", ptr: Ptr(crate::msvcrt::integer::vc120::_wcstoi64_l as *const ()) },
    Export { name: "_wcstoimax_l", ptr: Ptr(crate::msvcrt::integer::vc120::_wcstoimax_l as *const ()) },
    Export { name: "_wcstol_l", ptr: Ptr(crate::msvcrt::integer::vc120::_wcstol_l as *const ()) },
    Export { name: "_wcstold_l", ptr: Ptr(crate::msvcrt::numeric::vc120::_wcstod_l as *const ()) },
    Export { name: "_wcstoll_l", ptr: Ptr(crate::msvcrt::integer::vc120::_wcstoll_l as *const ()) },
    Export { name: "_wcstombs_l", ptr: Ptr(crate::ucrt::convert::_wcstombs_l as *const ()) },
    Export { name: "_wcstombs_s_l", ptr: Ptr(crate::msvcrt::multibyte::vc120::_wcstombs_s_l as *const ()) },
    Export { name: "_wcstoui64_l", ptr: Ptr(crate::msvcrt::integer::vc120::_wcstoui64_l as *const ()) },
    Export { name: "_wcstoul_l", ptr: Ptr(crate::msvcrt::integer::vc120::_wcstoul_l as *const ()) },
    Export { name: "_wcstoull_l", ptr: Ptr(crate::msvcrt::integer::vc120::_wcstoull_l as *const ()) },
    Export { name: "_wcstoumax_l", ptr: Ptr(crate::msvcrt::integer::vc120::_wcstoumax_l as *const ()) },
    Export { name: "_wctomb_l", ptr: Ptr(crate::ucrt::convert::_wctomb_l as *const ()) },
    Export { name: "_wctomb_s_l", ptr: Ptr(crate::msvcrt::multibyte::vc120::_wctomb_s_l as *const ()) },
    Export { name: "_wtof_l", ptr: Ptr(crate::msvcrt::numeric::vc120::_wtof_l as *const ()) },
    Export { name: "_wtoi64_l", ptr: Ptr(crate::msvcrt::integer::vc120::_wtoi64_l as *const ()) },
    Export { name: "_wtoi_l", ptr: Ptr(crate::msvcrt::integer::vc120::_wtoi_l as *const ()) },
    Export { name: "_wtol_l", ptr: Ptr(crate::msvcrt::integer::vc120::_wtol_l as *const ()) },
    Export { name: "_wtoll_l", ptr: Ptr(crate::msvcrt::integer::vc120::_wtoll_l as *const ()) },
    Export { name: "mbsrtowcs_s", ptr: Ptr(crate::msvcrt::multibyte::vc120::mbsrtowcs_s as *const ()) },
    Export { name: "wcsrtombs_s", ptr: Ptr(crate::msvcrt::multibyte::vc120::wcsrtombs_s as *const ()) },
    Export { name: "_aligned_offset_recalloc", ptr: Ptr(crate::msvcrt::utility::vc120::_aligned_offset_recalloc as *const ()) },
    Export { name: "_fread_nolock_s", ptr: Ptr(crate::msvcrt::validation::vc120::_fread_nolock_s as *const ()) },
    Export { name: "_getwc_nolock", ptr: Ptr(crate::ucrt::stdio::_getwc_nolock as *const ()) },
    Export { name: "_putwc_nolock", ptr: Ptr(crate::msvcrt::validation::vc120::_putwc_nolock as *const ()) },
    Export { name: "_wcreat", ptr: Ptr(crate::ucrt::stdio::_wcreat as *const ()) },
    Export { name: "_wfreopen_s", ptr: Ptr(crate::msvcrt::validation::vc120::_wfreopen_s as *const ()) },
    Export { name: "_wpopen", ptr: Ptr(crate::ucrt::stdio::_wpopen as *const ()) },
    Export { name: "_finitef", ptr: Ptr(crate::ucrt::math::_finitef as *const ()) },
    Export { name: "_fpclassf", ptr: Ptr(crate::ucrt::math::_fpclassf as *const ()) },
    Export { name: "_logbf", ptr: Ptr(crate::ucrt::math::_logbf as *const ()) },
    Export { name: "_nextafterf", ptr: Ptr(crate::ucrt::math::_nextafterf as *const ()) },
    Export { name: "_scalbf", ptr: Ptr(crate::msvcrt::math::vc120::_scalbf as *const ()) },
    Export { name: "acosf", ptr: Ptr(crate::ucrt::math::acosf as *const ()) },
    Export { name: "asinf", ptr: Ptr(crate::ucrt::math::asinf as *const ()) },
    Export { name: "atan2f", ptr: Ptr(crate::ucrt::math::atan2f as *const ()) },
    Export { name: "atanf", ptr: Ptr(crate::ucrt::math::atanf as *const ()) },
    Export { name: "ceilf", ptr: Ptr(crate::ucrt::math::ceilf as *const ()) },
    Export { name: "cosf", ptr: Ptr(crate::ucrt::math::cosf as *const ()) },
    Export { name: "coshf", ptr: Ptr(crate::ucrt::math::coshf as *const ()) },
    Export { name: "expf", ptr: Ptr(crate::msvcrt::math::vc120::expf as *const ()) },
    Export { name: "floorf", ptr: Ptr(crate::ucrt::math::floorf as *const ()) },
    Export { name: "fmodf", ptr: Ptr(crate::ucrt::math::fmodf as *const ()) },
    Export { name: "log10f", ptr: Ptr(crate::ucrt::math::log10f as *const ()) },
    Export { name: "logf", ptr: Ptr(crate::ucrt::math::logf as *const ()) },
    Export { name: "modff", ptr: Ptr(crate::ucrt::math::modff as *const ()) },
    Export { name: "powf", ptr: Ptr(crate::ucrt::math::powf as *const ()) },
    Export { name: "sinf", ptr: Ptr(crate::ucrt::math::sinf as *const ()) },
    Export { name: "sinhf", ptr: Ptr(crate::ucrt::math::sinhf as *const ()) },
    Export { name: "sqrtf", ptr: Ptr(crate::ucrt::math::sqrtf as *const ()) },
    Export { name: "tanf", ptr: Ptr(crate::ucrt::math::tanf as *const ()) },
    Export { name: "tanhf", ptr: Ptr(crate::msvcrt::math::vc120::tanhf as *const ()) },
    Export { name: "_mbscmp", ptr: Ptr(crate::ucrt::string::_mbscmp as *const ()) },
    Export { name: "_mbscmp_l", ptr: Ptr(crate::ucrt::string::_mbscmp_l as *const ()) },
    Export { name: "_mbstrlen", ptr: Ptr(crate::ucrt::string::_mbstrlen as *const ()) },
    Export { name: "_mbstrlen_l", ptr: Ptr(crate::ucrt::string::_mbstrlen_l as *const ()) },
    Export { name: "_memccpy", ptr: Ptr(crate::ucrt::string::_memccpy as *const ()) },
    Export { name: "_memicmp", ptr: Ptr(crate::msvcrt::secure::vc120::_memicmp as *const ()) },
    Export { name: "_mkdir", ptr: Ptr(crate::ucrt::env::_mkdir as *const ()) },
    Export { name: "_mkgmtime32", ptr: Ptr(crate::msvcrt::calendar::vc120::_mkgmtime32 as *const ()) },
    Export { name: "_mkgmtime64", ptr: Ptr(crate::msvcrt::calendar::vc120::_mkgmtime64 as *const ()) },
    Export { name: "_mktime32", ptr: Ptr(crate::msvcrt::calendar::vc120::_mktime32 as *const ()) },
    Export { name: "_mktime64", ptr: Ptr(crate::msvcrt::calendar::vc120::_mktime64 as *const ()) },
    Export { name: "_msize", ptr: Ptr(crate::msvcrt::utility::vc120::_msize as *const ()) },
    Export { name: "_onexit", ptr: Ptr(crate::msvcrt::_onexit as *const ()) },
    Export { name: "_open", ptr: Ptr(crate::ucrt::stdio::_open as *const ()) },
    Export { name: "_open_osfhandle", ptr: Ptr(crate::ucrt::stdio::_open_osfhandle as *const ()) },
    Export { name: "_pclose", ptr: Ptr(crate::msvcrt::validation::vc120::_pclose as *const ()) },
    Export { name: "_pipe", ptr: Ptr(crate::ucrt::stdio::_pipe as *const ()) },
    Export { name: "_popen", ptr: Ptr(crate::ucrt::stdio::_popen as *const ()) },
    Export { name: "_purecall", ptr: Ptr(crate::msvcrt::startup::msvcr120_purecall as *const ()) },
    Export { name: "_putc_nolock", ptr: Ptr(crate::msvcrt::validation::vc120::_putc_nolock as *const ()) },
    Export { name: "_putenv", ptr: Ptr(crate::ucrt::env::_putenv as *const ()) },
    Export { name: "_putenv_s", ptr: Ptr(crate::msvcrt::startup::vc120::_putenv_s as *const ()) },
    Export { name: "_read", ptr: Ptr(crate::ucrt::stdio::_read as *const ()) },
    Export { name: "_recalloc", ptr: Ptr(crate::ucrt::heap::_recalloc as *const ()) },
    Export { name: "_rmdir", ptr: Ptr(crate::ucrt::env::_rmdir as *const ()) },
    Export { name: "_rotl", ptr: Ptr(crate::ucrt::convert::_rotl as *const ()) },
    Export { name: "_rotl64", ptr: Ptr(crate::ucrt::convert::_rotl64 as *const ()) },
    Export { name: "_rotr", ptr: Ptr(crate::ucrt::convert::_rotr as *const ()) },
    Export { name: "_rotr64", ptr: Ptr(crate::ucrt::convert::_rotr64 as *const ()) },
    Export { name: "_scalb", ptr: Ptr(crate::msvcrt::math::vc120::_scalb as *const ()) },
    Export { name: "_set_abort_behavior", ptr: Ptr(crate::msvcrt::startup::vc120::_set_abort_behavior as *const ()) },
    Export { name: "_set_doserrno", ptr: Ptr(crate::ucrt::errno::_set_doserrno as *const ()) },
    Export { name: "_set_errno", ptr: Ptr(crate::ucrt::errno::_set_errno as *const ()) },
    Export { name: "_set_error_mode", ptr: Ptr(crate::msvcrt::utility::vc120::_set_error_mode as *const ()) },
    Export { name: "_set_fmode", ptr: Ptr(crate::msvcrt::startup::vc120::_set_fmode as *const ()) },
    Export { name: "_set_invalid_parameter_handler", ptr: Ptr(crate::ucrt::runtime::_set_invalid_parameter_handler as *const ()) },
    Export { name: "_set_purecall_handler", ptr: Ptr(crate::misc::vcruntime140::_set_purecall_handler as *const ()) },
    Export { name: "_setmaxstdio", ptr: Ptr(crate::msvcrt::compat::msvcr120_setmaxstdio as *const ()) },
    Export { name: "_setmbcp", ptr: Ptr(crate::ucrt::locale::_setmbcp as *const ()) },
    Export { name: "_setmode", ptr: Ptr(crate::msvcrt::validation::vc120::_setmode as *const ()) },
    Export { name: "_snprintf", ptr: Ptr(crate::msvcrt::print::_snprintf as *const ()) },
    Export { name: "_snwprintf", ptr: Ptr(crate::msvcrt::print::_snwprintf as *const ()) },
    Export { name: "_sopen", ptr: Ptr(crate::ucrt::stdio::_sopen as *const ()) },
    Export { name: "_sopen_s", ptr: Ptr(crate::msvcrt::validation::vc120::_sopen_s as *const ()) },
    Export { name: "_splitpath", ptr: Ptr(crate::msvcrt::validation::vc120::_splitpath as *const ()) },
    Export { name: "_splitpath_s", ptr: Ptr(crate::msvcrt::validation::vc120::_splitpath_s as *const ()) },
    Export { name: "_stat32", ptr: Ptr(crate::ucrt::env::vc_stats::_stat32 as *const ()) },
    Export { name: "_stat32i64", ptr: Ptr(crate::ucrt::env::vc_stats::_stat32i64 as *const ()) },
    Export { name: "_stat64", ptr: Ptr(crate::ucrt::env::vc_stats::_stat64 as *const ()) },
    Export { name: "_stat64i32", ptr: Ptr(crate::ucrt::env::vc_stats::_stat64i32 as *const ()) },
    Export { name: "_statusfp", ptr: Ptr(crate::ucrt::runtime::_statusfp as *const ()) },
    Export { name: "_strdup", ptr: Ptr(crate::ucrt::string::_strdup as *const ()) },
    Export { name: "_strftime_l", ptr: Ptr(crate::msvcrt::lctime::vc100::_strftime_l as *const ()) },
    Export { name: "_stricmp", ptr: Ptr(crate::msvcrt::secure::vc120::_stricmp as *const ()) },
    Export { name: "_stricmp_l", ptr: Ptr(crate::msvcrt::secure::vc120::_stricmp_l as *const ()) },
    Export { name: "_stricoll", ptr: Ptr(crate::msvcrt::collate::vc120::_stricoll as *const ()) },
    Export { name: "_strlwr", ptr: Ptr(crate::msvcrt::secure::vc120::_strlwr as *const ()) },
    Export { name: "_strlwr_s", ptr: Ptr(crate::msvcrt::secure::vc120::_strlwr_s as *const ()) },
    Export { name: "_strncoll", ptr: Ptr(crate::msvcrt::collate::vc120::_strncoll as *const ()) },
    Export { name: "_strnicmp", ptr: Ptr(crate::msvcrt::secure::vc120::_strnicmp as *const ()) },
    Export { name: "_strnicmp_l", ptr: Ptr(crate::msvcrt::secure::vc120::_strnicmp_l as *const ()) },
    Export { name: "_strnicoll", ptr: Ptr(crate::msvcrt::collate::vc120::_strnicoll as *const ()) },
    Export { name: "_strnset", ptr: Ptr(crate::ucrt::string::_strnset as *const ()) },
    Export { name: "_strrev", ptr: Ptr(crate::ucrt::string::_strrev as *const ()) },
    Export { name: "_strset", ptr: Ptr(crate::ucrt::string::_strset as *const ()) },
    Export { name: "_strtod_l", ptr: Ptr(crate::msvcrt::numeric::vc120::_strtod_l as *const ()) },
    Export { name: "_strtof_l", ptr: Ptr(crate::msvcrt::numeric::vc120::_strtof_l as *const ()) },
    Export { name: "_strtoi64", ptr: Ptr(crate::msvcrt::integer::vc120::_strtoi64 as *const ()) },
    Export { name: "_strtoi64_l", ptr: Ptr(crate::msvcrt::integer::vc120::_strtoi64_l as *const ()) },
    Export { name: "_strtol_l", ptr: Ptr(crate::msvcrt::integer::vc120::_strtol_l as *const ()) },
    Export { name: "_strtoui64", ptr: Ptr(crate::msvcrt::integer::vc120::_strtoui64 as *const ()) },
    Export { name: "_strtoui64_l", ptr: Ptr(crate::msvcrt::integer::vc120::_strtoui64_l as *const ()) },
    Export { name: "_strtoul_l", ptr: Ptr(crate::msvcrt::integer::vc120::_strtoul_l as *const ()) },
    Export { name: "_strupr", ptr: Ptr(crate::msvcrt::secure::vc120::_strupr as *const ()) },
    Export { name: "_strupr_s", ptr: Ptr(crate::msvcrt::secure::vc120::_strupr_s as *const ()) },
    Export { name: "_tell", ptr: Ptr(crate::ucrt::stdio::_tell as *const ()) },
    Export { name: "_telli64", ptr: Ptr(crate::ucrt::stdio::_telli64 as *const ()) },
    Export { name: "_time32", ptr: Ptr(crate::ucrt::time::_time32 as *const ()) },
    Export { name: "_time64", ptr: Ptr(crate::ucrt::time::_time64 as *const ()) },
    Export { name: "_tolower", ptr: Ptr(crate::ucrt::string::_tolower as *const ()) },
    Export { name: "_tolower_l", ptr: Ptr(crate::ucrt::string::_tolower_l as *const ()) },
    Export { name: "_toupper", ptr: Ptr(crate::ucrt::string::_toupper as *const ()) },
    Export { name: "_toupper_l", ptr: Ptr(crate::ucrt::string::_toupper_l as *const ()) },
    Export { name: "_towlower_l", ptr: Ptr(crate::ucrt::string::_towlower_l as *const ()) },
    Export { name: "_towupper_l", ptr: Ptr(crate::ucrt::string::_towupper_l as *const ()) },
    Export { name: "_tzset", ptr: Ptr(crate::ucrt::time::_tzset as *const ()) },
    Export { name: "_ui64toa", ptr: Ptr(crate::msvcrt::integer::vc120::_ui64toa as *const ()) },
    Export { name: "_ui64toa_s", ptr: Ptr(crate::msvcrt::integer::vc120::_ui64toa_s as *const ()) },
    Export { name: "_ui64tow", ptr: Ptr(crate::msvcrt::integer::vc120::_ui64tow as *const ()) },
    Export { name: "_ui64tow_s", ptr: Ptr(crate::msvcrt::integer::vc120::_ui64tow_s as *const ()) },
    Export { name: "_ultoa", ptr: Ptr(crate::msvcrt::integer::vc120::_ultoa as *const ()) },
    Export { name: "_ultoa_s", ptr: Ptr(crate::msvcrt::integer::vc120::_ultoa_s as *const ()) },
    Export { name: "_ultow", ptr: Ptr(crate::msvcrt::integer::vc120::_ultow as *const ()) },
    Export { name: "_ungetc_nolock", ptr: Ptr(crate::ucrt::stdio::_ungetc_nolock as *const ()) },
    Export { name: "_unlink", ptr: Ptr(crate::ucrt::env::_unlink as *const ()) },
    Export { name: "_unlock", ptr: Ptr(crate::msvcrt::_unlock as *const ()) },
    Export { name: "_unlock_file", ptr: Ptr(crate::ucrt::stdio::_unlock_file as *const ()) },
    Export { name: "_vsnprintf", ptr: Ptr(crate::msvcrt::print::_vsnprintf as *const ()) },
    Export { name: "_waccess", ptr: Ptr(crate::msvcrt::validation::vc120::_waccess as *const ()) },
    Export { name: "_waccess_s", ptr: Ptr(crate::msvcrt::validation::vc120::_waccess_s as *const ()) },
    Export { name: "_wassert", ptr: Ptr(crate::msvcrt::startup::vc120::_wassert as *const ()) },
    Export { name: "_wchdir", ptr: Ptr(crate::msvcrt::utility::vc120::_wchdir as *const ()) },
    Export { name: "_wcreate_locale", ptr: Ptr(crate::ucrt::locale::legacy_layout::msvcr120::_wcreate_locale as *const ()) },
    Export { name: "_wcsdup", ptr: Ptr(crate::ucrt::string::_wcsdup as *const ()) },
    Export { name: "_wcserror", ptr: Ptr(crate::ucrt::errno::_wcserror as *const ()) },
    Export { name: "_wcserror_s", ptr: Ptr(crate::msvcrt::validation::vc120::_wcserror_s as *const ()) },
    Export { name: "_wcsftime_l", ptr: Ptr(crate::msvcrt::lctime::vc100::_wcsftime_l as *const ()) },
    Export { name: "_wcsicmp", ptr: Ptr(crate::msvcrt::secure::vc120::_wcsicmp as *const ()) },
    Export { name: "_wcsicmp_l", ptr: Ptr(crate::msvcrt::secure::vc120::_wcsicmp_l as *const ()) },
    Export { name: "_wcsicoll", ptr: Ptr(crate::msvcrt::collate::vc120::_wcsicoll as *const ()) },
    Export { name: "_wcslwr", ptr: Ptr(crate::msvcrt::secure::vc120::_wcslwr as *const ()) },
    Export { name: "_wcslwr_s", ptr: Ptr(crate::msvcrt::secure::vc120::_wcslwr_s as *const ()) },
    Export { name: "_wcsncoll", ptr: Ptr(crate::msvcrt::collate::vc120::_wcsncoll as *const ()) },
    Export { name: "_wcsnicmp", ptr: Ptr(crate::msvcrt::secure::vc120::_wcsnicmp as *const ()) },
    Export { name: "_wcsnicmp_l", ptr: Ptr(crate::msvcrt::secure::vc120::_wcsnicmp_l as *const ()) },
    Export { name: "_wcsnicoll", ptr: Ptr(crate::msvcrt::collate::vc120::_wcsnicoll as *const ()) },
    Export { name: "_wcsnset", ptr: Ptr(crate::ucrt::string::_wcsnset as *const ()) },
    Export { name: "_wcsrev", ptr: Ptr(crate::ucrt::string::_wcsrev as *const ()) },
    Export { name: "_wcsset", ptr: Ptr(crate::ucrt::string::_wcsset as *const ()) },
    Export { name: "_wcstoi64", ptr: Ptr(crate::msvcrt::integer::vc120::_wcstoi64 as *const ()) },
    Export { name: "_wcstoui64", ptr: Ptr(crate::msvcrt::integer::vc120::_wcstoui64 as *const ()) },
    Export { name: "_wcsupr", ptr: Ptr(crate::msvcrt::secure::vc120::_wcsupr as *const ()) },
    Export { name: "_wcsupr_s", ptr: Ptr(crate::msvcrt::secure::vc120::_wcsupr_s as *const ()) },
    Export { name: "_wfdopen", ptr: Ptr(crate::ucrt::stdio::_wfdopen as *const ()) },
    Export { name: "_wfopen", ptr: Ptr(crate::msvcrt::validation::vc120::_wfopen as *const ()) },
    Export { name: "_wfopen_s", ptr: Ptr(crate::msvcrt::validation::vc120::_wfopen_s as *const ()) },
    Export { name: "_wfreopen", ptr: Ptr(crate::msvcrt::validation::vc120::_wfreopen as *const ()) },
    Export { name: "_wfsopen", ptr: Ptr(crate::msvcrt::validation::vc120::_wfsopen as *const ()) },
    Export { name: "_wfullpath", ptr: Ptr(crate::ucrt::env::_wfullpath as *const ()) },
    Export { name: "_wgetcwd", ptr: Ptr(crate::ucrt::env::vc_stats::_wgetcwd as *const ()) },
    Export { name: "_wgetenv", ptr: Ptr(crate::msvcrt::startup::vc120::_wgetenv as *const ()) },
    Export { name: "_wgetenv_s", ptr: Ptr(crate::msvcrt::startup::vc120::_wgetenv_s as *const ()) },
    Export { name: "_wmakepath", ptr: Ptr(crate::msvcrt::validation::vc120::_wmakepath as *const ()) },
    Export { name: "_wmakepath_s", ptr: Ptr(crate::msvcrt::validation::vc120::_wmakepath_s as *const ()) },
    Export { name: "_wmkdir", ptr: Ptr(crate::ucrt::env::_wmkdir as *const ()) },
    Export { name: "_wopen", ptr: Ptr(crate::ucrt::stdio::_wopen as *const ()) },
    Export { name: "_wputenv", ptr: Ptr(crate::msvcrt::startup::_wputenv as *const ()) },
    Export { name: "_wputenv_s", ptr: Ptr(crate::msvcrt::startup::vc120::_wputenv_s as *const ()) },
    Export { name: "_wremove", ptr: Ptr(crate::ucrt::env::_wremove as *const ()) },
    Export { name: "_wrename", ptr: Ptr(crate::ucrt::env::_wrename as *const ()) },
    Export { name: "_write", ptr: Ptr(crate::ucrt::stdio::_write as *const ()) },
    Export { name: "_wrmdir", ptr: Ptr(crate::ucrt::env::_wrmdir as *const ()) },
    Export { name: "_wsetlocale", ptr: Ptr(crate::ucrt::locale::_wsetlocale as *const ()) },
    Export { name: "_wsopen", ptr: Ptr(crate::ucrt::stdio::_wsopen as *const ()) },
    Export { name: "_wsopen_s", ptr: Ptr(crate::msvcrt::validation::vc120::_wsopen_s as *const ()) },
    Export { name: "_wsplitpath_s", ptr: Ptr(crate::msvcrt::validation::vc120::_wsplitpath_s as *const ()) },
    Export { name: "_wstat32", ptr: Ptr(crate::ucrt::env::vc_stats::_wstat32 as *const ()) },
    Export { name: "_wstat32i64", ptr: Ptr(crate::ucrt::env::vc_stats::_wstat32i64 as *const ()) },
    Export { name: "_wstat64", ptr: Ptr(crate::ucrt::env::vc_stats::_wstat64 as *const ()) },
    Export { name: "_wstat64i32", ptr: Ptr(crate::ucrt::env::vc_stats::_wstat64i32 as *const ()) },
    Export { name: "_wtof", ptr: Ptr(crate::msvcrt::numeric::vc120::_wtof as *const ()) },
    Export { name: "_wtoi", ptr: Ptr(crate::msvcrt::integer::vc120::_wtoi as *const ()) },
    Export { name: "_wtoi64", ptr: Ptr(crate::msvcrt::integer::vc120::_wtoi64 as *const ()) },
    Export { name: "_wtol", ptr: Ptr(crate::msvcrt::integer::vc120::_wtol as *const ()) },
    Export { name: "_wtoll", ptr: Ptr(crate::msvcrt::integer::vc120::_wtoll as *const ()) },
    Export { name: "_wunlink", ptr: Ptr(crate::ucrt::env::_wunlink as *const ()) },
    Export { name: "abort", ptr: Ptr(crate::msvcrt::startup::vc120::abort as *const ()) },
    Export { name: "abs", ptr: Ptr(crate::ucrt::convert::abs as *const ()) },
    Export { name: "acos", ptr: Ptr(crate::ucrt::math::acos as *const ()) },
    Export { name: "acosh", ptr: Ptr(crate::ucrt::math::acosh as *const ()) },
    Export { name: "asctime", ptr: Ptr(crate::msvcrt::asctime as *const ()) },
    Export { name: "asctime_s", ptr: Ptr(crate::msvcrt::calendar::vc120::asctime_s as *const ()) },
    Export { name: "asin", ptr: Ptr(crate::ucrt::math::asin as *const ()) },
    Export { name: "asinh", ptr: Ptr(crate::ucrt::math::asinh as *const ()) },
    Export { name: "atan", ptr: Ptr(crate::ucrt::math::atan as *const ()) },
    Export { name: "atan2", ptr: Ptr(crate::ucrt::math::atan2 as *const ()) },
    Export { name: "atanh", ptr: Ptr(crate::ucrt::math::atanh as *const ()) },
    Export { name: "atexit", ptr: Ptr(crate::ucrt::runtime::atexit as *const ()) },
    Export { name: "atof", ptr: Ptr(crate::msvcrt::numeric::vc120::atof as *const ()) },
    Export { name: "atoi", ptr: Ptr(crate::msvcrt::integer::vc120::atoi as *const ()) },
    Export { name: "atol", ptr: Ptr(crate::msvcrt::integer::vc120::atol as *const ()) },
    Export { name: "atoll", ptr: Ptr(crate::msvcrt::integer::vc120::atoll as *const ()) },
    Export { name: "bsearch", ptr: Ptr(crate::msvcrt::utility::vc120::bsearch as *const ()) },
    Export { name: "bsearch_s", ptr: Ptr(crate::msvcrt::utility::vc120::bsearch_s as *const ()) },
    Export { name: "btowc", ptr: Ptr(crate::ucrt::convert::btowc as *const ()) },
    Export { name: "calloc", ptr: Ptr(crate::ucrt::heap::calloc as *const ()) },
    Export { name: "cbrt", ptr: Ptr(crate::ucrt::math::cbrt as *const ()) },
    Export { name: "cbrtf", ptr: Ptr(crate::ucrt::math::cbrtf as *const ()) },
    Export { name: "ceil", ptr: Ptr(crate::ucrt::math::ceil as *const ()) },
    Export { name: "clearerr", ptr: Ptr(crate::ucrt::stdio::clearerr as *const ()) },
    Export { name: "clearerr_s", ptr: Ptr(crate::ucrt::stdio::clearerr_s as *const ()) },
    Export { name: "clock", ptr: Ptr(crate::ucrt::time::clock as *const ()) },
    Export { name: "copysign", ptr: Ptr(crate::ucrt::math::copysign as *const ()) },
    Export { name: "copysignf", ptr: Ptr(crate::ucrt::math::copysignf as *const ()) },
    Export { name: "cos", ptr: Ptr(crate::ucrt::math::cos as *const ()) },
    Export { name: "cosh", ptr: Ptr(crate::ucrt::math::cosh as *const ()) },
    Export { name: "div", ptr: Ptr(crate::ucrt::convert::div as *const ()) },
    Export { name: "erf", ptr: Ptr(crate::ucrt::math::erf as *const ()) },
    Export { name: "erfc", ptr: Ptr(crate::ucrt::math::erfc as *const ()) },
    Export { name: "exit", ptr: Ptr(crate::ucrt::runtime::exit as *const ()) },
    Export { name: "exp", ptr: Ptr(crate::msvcrt::math::vc120::exp as *const ()) },
    Export { name: "exp2", ptr: Ptr(crate::ucrt::math::exp2 as *const ()) },
    Export { name: "exp2f", ptr: Ptr(crate::ucrt::math::exp2f as *const ()) },
    Export { name: "expm1", ptr: Ptr(crate::ucrt::math::expm1 as *const ()) },
    Export { name: "expm1f", ptr: Ptr(crate::ucrt::math::expm1f as *const ()) },
    Export { name: "fabs", ptr: Ptr(crate::ucrt::math::fabs as *const ()) },
    Export { name: "fabsf", ptr: Ptr(crate::ucrt::math::fabsf as *const ()) },
    Export { name: "fclose", ptr: Ptr(crate::msvcrt::validation::vc120::fclose as *const ()) },
    Export { name: "fdim", ptr: Ptr(crate::ucrt::math::fdim as *const ()) },
    Export { name: "feclearexcept", ptr: Ptr(crate::ucrt::runtime::feclearexcept as *const ()) },
    Export { name: "fegetenv", ptr: Ptr(crate::ucrt::runtime::msvcr120_fegetenv as *const ()) },
    Export { name: "fegetround", ptr: Ptr(crate::ucrt::runtime::fegetround as *const ()) },
    Export { name: "feholdexcept", ptr: Ptr(crate::ucrt::runtime::msvcr120_feholdexcept as *const ()) },
    Export { name: "feof", ptr: Ptr(crate::ucrt::stdio::feof as *const ()) },
    Export { name: "ferror", ptr: Ptr(crate::ucrt::stdio::ferror as *const ()) },
    Export { name: "fesetenv", ptr: Ptr(crate::ucrt::runtime::msvcr120_fesetenv as *const ()) },
    Export { name: "fesetround", ptr: Ptr(crate::ucrt::runtime::fesetround as *const ()) },
    Export { name: "fetestexcept", ptr: Ptr(crate::ucrt::runtime::fetestexcept as *const ()) },
    Export { name: "fflush", ptr: Ptr(crate::msvcrt::validation::vc120::fflush as *const ()) },
    Export { name: "fgetc", ptr: Ptr(crate::ucrt::stdio::fgetc as *const ()) },
    Export { name: "fgetpos", ptr: Ptr(crate::ucrt::stdio::fgetpos as *const ()) },
    Export { name: "fgets", ptr: Ptr(crate::ucrt::stdio::fgets as *const ()) },
    Export { name: "fgetwc", ptr: Ptr(crate::ucrt::stdio::fgetwc as *const ()) },
    Export { name: "fgetws", ptr: Ptr(crate::ucrt::stdio::fgetws as *const ()) },
    Export { name: "floor", ptr: Ptr(crate::ucrt::math::floor as *const ()) },
    Export { name: "fma", ptr: Ptr(crate::ucrt::math::fma as *const ()) },
    Export { name: "fmaf", ptr: Ptr(crate::ucrt::math::fmaf as *const ()) },
    Export { name: "fmax", ptr: Ptr(crate::ucrt::math::fmax as *const ()) },
    Export { name: "fmaxf", ptr: Ptr(crate::ucrt::math::fmaxf as *const ()) },
    Export { name: "fmin", ptr: Ptr(crate::ucrt::math::fmin as *const ()) },
    Export { name: "fminf", ptr: Ptr(crate::ucrt::math::fminf as *const ()) },
    Export { name: "fmod", ptr: Ptr(crate::ucrt::math::fmod as *const ()) },
    Export { name: "fopen", ptr: Ptr(crate::msvcrt::validation::vc120::fopen as *const ()) },
    Export { name: "fopen_s", ptr: Ptr(crate::msvcrt::validation::vc120::fopen_s as *const ()) },
    Export { name: "fprintf", ptr: Ptr(crate::msvcrt::print::fprintf as *const ()) },
    Export { name: "fputc", ptr: Ptr(crate::msvcrt::validation::vc120::fputc as *const ()) },
    Export { name: "fputs", ptr: Ptr(crate::msvcrt::validation::vc120::fputs as *const ()) },
    Export { name: "fputwc", ptr: Ptr(crate::msvcrt::validation::vc120::fputwc as *const ()) },
    Export { name: "fputws", ptr: Ptr(crate::msvcrt::validation::vc120::fputws as *const ()) },
    Export { name: "fread", ptr: Ptr(crate::ucrt::stdio::fread as *const ()) },
    Export { name: "fread_s", ptr: Ptr(crate::msvcrt::validation::vc120::fread_s as *const ()) },
    Export { name: "free", ptr: Ptr(crate::ucrt::heap::free as *const ()) },
    Export { name: "freopen", ptr: Ptr(crate::msvcrt::validation::vc120::freopen as *const ()) },
    Export { name: "frexp", ptr: Ptr(crate::ucrt::math::frexp as *const ()) },
    Export { name: "fscanf", ptr: Ptr(crate::msvcrt::scan::fscanf as *const ()) },
    Export { name: "fseek", ptr: Ptr(crate::ucrt::stdio::fseek as *const ()) },
    Export { name: "fsetpos", ptr: Ptr(crate::ucrt::stdio::fsetpos as *const ()) },
    Export { name: "ftell", ptr: Ptr(crate::ucrt::stdio::ftell as *const ()) },
    Export { name: "fwprintf", ptr: Ptr(crate::msvcrt::print::fwprintf as *const ()) },
    Export { name: "fwrite", ptr: Ptr(crate::ucrt::stdio::fwrite as *const ()) },
    Export { name: "getc", ptr: Ptr(crate::ucrt::stdio::getc as *const ()) },
    Export { name: "getchar", ptr: Ptr(crate::ucrt::stdio::getchar as *const ()) },
    Export { name: "getenv", ptr: Ptr(crate::msvcrt::startup::vc120::getenv as *const ()) },
    Export { name: "getenv_s", ptr: Ptr(crate::msvcrt::startup::vc120::getenv_s as *const ()) },
    Export { name: "getwc", ptr: Ptr(crate::ucrt::stdio::getwc as *const ()) },
    Export { name: "ilogb", ptr: Ptr(crate::ucrt::math::ilogb as *const ()) },
    Export { name: "ilogbf", ptr: Ptr(crate::ucrt::math::ilogbf as *const ()) },
    Export { name: "imaxabs", ptr: Ptr(crate::ucrt::convert::imaxabs as *const ()) },
    Export { name: "isalnum", ptr: Ptr(crate::ucrt::string::isalnum as *const ()) },
    Export { name: "isalpha", ptr: Ptr(crate::ucrt::string::isalpha as *const ()) },
    Export { name: "isblank", ptr: Ptr(crate::ucrt::string::isblank as *const ()) },
    Export { name: "iscntrl", ptr: Ptr(crate::ucrt::string::iscntrl as *const ()) },
    Export { name: "isdigit", ptr: Ptr(crate::ucrt::string::isdigit as *const ()) },
    Export { name: "isgraph", ptr: Ptr(crate::ucrt::string::isgraph as *const ()) },
    Export { name: "islower", ptr: Ptr(crate::ucrt::string::islower as *const ()) },
    Export { name: "isprint", ptr: Ptr(crate::ucrt::string::isprint as *const ()) },
    Export { name: "ispunct", ptr: Ptr(crate::ucrt::string::ispunct as *const ()) },
    Export { name: "isspace", ptr: Ptr(crate::ucrt::string::isspace as *const ()) },
    Export { name: "isupper", ptr: Ptr(crate::ucrt::string::isupper as *const ()) },
    Export { name: "iswalnum", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::iswalnum as *const ()) },
    Export { name: "iswalpha", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::iswalpha as *const ()) },
    Export { name: "iswascii", ptr: Ptr(crate::ucrt::string::iswascii as *const ()) },
    Export { name: "iswblank", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::iswblank as *const ()) },
    Export { name: "iswcntrl", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::iswcntrl as *const ()) },
    Export { name: "iswctype", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::iswctype as *const ()) },
    Export { name: "iswdigit", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::iswdigit as *const ()) },
    Export { name: "iswgraph", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::iswgraph as *const ()) },
    Export { name: "iswlower", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::iswlower as *const ()) },
    Export { name: "iswprint", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::iswprint as *const ()) },
    Export { name: "iswpunct", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::iswpunct as *const ()) },
    Export { name: "iswspace", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::iswspace as *const ()) },
    Export { name: "iswupper", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::iswupper as *const ()) },
    Export { name: "iswxdigit", ptr: Ptr(crate::msvcrt::legacy_wctype::msvcr120::iswxdigit as *const ()) },
    Export { name: "isxdigit", ptr: Ptr(crate::ucrt::string::isxdigit as *const ()) },
    Export { name: "labs", ptr: Ptr(crate::ucrt::convert::labs as *const ()) },
    Export { name: "ldexp", ptr: Ptr(crate::ucrt::math::ldexp as *const ()) },
    Export { name: "ldiv", ptr: Ptr(crate::ucrt::convert::ldiv as *const ()) },
    Export { name: "lgamma", ptr: Ptr(crate::ucrt::math::lgamma as *const ()) },
    Export { name: "llabs", ptr: Ptr(crate::ucrt::convert::llabs as *const ()) },
    Export { name: "lldiv", ptr: Ptr(crate::ucrt::convert::lldiv as *const ()) },
    Export { name: "llrint", ptr: Ptr(crate::ucrt::math::llrint as *const ()) },
    Export { name: "llrintf", ptr: Ptr(crate::ucrt::math::llrintf as *const ()) },
    Export { name: "llround", ptr: Ptr(crate::ucrt::math::llround as *const ()) },
    Export { name: "llroundf", ptr: Ptr(crate::ucrt::math::llroundf as *const ()) },
    Export { name: "localeconv", ptr: Ptr(crate::ucrt::locale::localeconv as *const ()) },
    Export { name: "log", ptr: Ptr(crate::ucrt::math::log as *const ()) },
    Export { name: "log10", ptr: Ptr(crate::ucrt::math::log10 as *const ()) },
    Export { name: "log1p", ptr: Ptr(crate::ucrt::math::log1p as *const ()) },
    Export { name: "log1pf", ptr: Ptr(crate::ucrt::math::log1pf as *const ()) },
    Export { name: "log2", ptr: Ptr(crate::ucrt::math::log2 as *const ()) },
    Export { name: "log2f", ptr: Ptr(crate::ucrt::math::log2f as *const ()) },
    Export { name: "logb", ptr: Ptr(crate::ucrt::math::logb as *const ()) },
    Export { name: "longjmp", ptr: Ptr(crate::misc::vcruntime140::longjmp as *const ()) },
    Export { name: "lrint", ptr: Ptr(crate::ucrt::math::lrint as *const ()) },
    Export { name: "lrintf", ptr: Ptr(crate::ucrt::math::lrintf as *const ()) },
    Export { name: "lround", ptr: Ptr(crate::ucrt::math::lround as *const ()) },
    Export { name: "lroundf", ptr: Ptr(crate::ucrt::math::lroundf as *const ()) },
    Export { name: "malloc", ptr: Ptr(crate::ucrt::heap::malloc as *const ()) },
    Export { name: "mblen", ptr: Ptr(crate::ucrt::convert::mblen as *const ()) },
    Export { name: "mbrlen", ptr: Ptr(crate::ucrt::convert::mbrlen as *const ()) },
    Export { name: "mbrtowc", ptr: Ptr(crate::ucrt::convert::mbrtowc as *const ()) },
    Export { name: "mbsrtowcs", ptr: Ptr(crate::msvcrt::multibyte::vc120::mbsrtowcs as *const ()) },
    Export { name: "mbstowcs", ptr: Ptr(crate::ucrt::convert::mbstowcs as *const ()) },
    Export { name: "mbstowcs_s", ptr: Ptr(crate::msvcrt::multibyte::vc120::mbstowcs_s as *const ()) },
    Export { name: "mbtowc", ptr: Ptr(crate::ucrt::convert::mbtowc as *const ()) },
    Export { name: "memchr", ptr: Ptr(crate::ucrt::string::memchr as *const ()) },
    Export { name: "memcmp", ptr: Ptr(crate::ucrt::string::memcmp as *const ()) },
    Export { name: "memcpy", ptr: Ptr(crate::ucrt::string::memcpy as *const ()) },
    Export { name: "memcpy_s", ptr: Ptr(crate::msvcrt::secure::vc120::memcpy_s as *const ()) },
    Export { name: "memmove", ptr: Ptr(crate::ucrt::string::memmove as *const ()) },
    Export { name: "memmove_s", ptr: Ptr(crate::msvcrt::secure::vc120::memmove_s as *const ()) },
    Export { name: "memset", ptr: Ptr(crate::ucrt::string::memset as *const ()) },
    Export { name: "modf", ptr: Ptr(crate::ucrt::math::modf as *const ()) },
    Export { name: "nan", ptr: Ptr(crate::ucrt::math::nan as *const ()) },
    Export { name: "nanf", ptr: Ptr(crate::ucrt::math::nanf as *const ()) },
    Export { name: "nearbyint", ptr: Ptr(crate::ucrt::math::nearbyint as *const ()) },
    Export { name: "nearbyintf", ptr: Ptr(crate::ucrt::math::nearbyintf as *const ()) },
    Export { name: "nextafter", ptr: Ptr(crate::ucrt::math::nextafter as *const ()) },
    Export { name: "nextafterf", ptr: Ptr(crate::ucrt::math::nextafterf as *const ()) },
    Export { name: "perror", ptr: Ptr(crate::ucrt::stdio::perror as *const ()) },
    Export { name: "pow", ptr: Ptr(crate::ucrt::math::pow as *const ()) },
    Export { name: "printf", ptr: Ptr(crate::msvcrt::print::printf as *const ()) },
    Export { name: "putc", ptr: Ptr(crate::msvcrt::validation::vc120::putc as *const ()) },
    Export { name: "putchar", ptr: Ptr(crate::ucrt::stdio::putchar as *const ()) },
    Export { name: "puts", ptr: Ptr(crate::msvcrt::validation::vc120::puts as *const ()) },
    Export { name: "putwc", ptr: Ptr(crate::msvcrt::validation::vc120::putwc as *const ()) },
    Export { name: "qsort", ptr: Ptr(crate::msvcrt::utility::vc120::qsort as *const ()) },
    Export { name: "qsort_s", ptr: Ptr(crate::msvcrt::utility::vc120::qsort_s as *const ()) },
    Export { name: "raise", ptr: Ptr(crate::msvcrt::startup::vc120::raise as *const ()) },
    Export { name: "rand", ptr: Ptr(crate::ucrt::convert::rand as *const ()) },
    Export { name: "rand_s", ptr: Ptr(crate::msvcrt::utility::vc120::rand_s as *const ()) },
    Export { name: "realloc", ptr: Ptr(crate::ucrt::heap::realloc as *const ()) },
    Export { name: "remainder", ptr: Ptr(crate::msvcrt::math::vc120_remainder as *const ()) },
    Export { name: "remainderf", ptr: Ptr(crate::msvcrt::math::vc120_remainderf as *const ()) },
    Export { name: "remove", ptr: Ptr(crate::ucrt::env::remove as *const ()) },
    Export { name: "rename", ptr: Ptr(crate::ucrt::env::rename as *const ()) },
    Export { name: "rewind", ptr: Ptr(crate::ucrt::stdio::rewind as *const ()) },
    Export { name: "rint", ptr: Ptr(crate::ucrt::math::rint as *const ()) },
    Export { name: "rintf", ptr: Ptr(crate::ucrt::math::rintf as *const ()) },
    Export { name: "round", ptr: Ptr(crate::ucrt::math::round as *const ()) },
    Export { name: "roundf", ptr: Ptr(crate::ucrt::math::roundf as *const ()) },
    Export { name: "scalbn", ptr: Ptr(crate::msvcrt::math::vc120::_scalb as *const ()) },
    Export { name: "scalbnf", ptr: Ptr(crate::msvcrt::math::vc120::_scalbf as *const ()) },
    Export { name: "scanf", ptr: Ptr(crate::msvcrt::scan::scanf as *const ()) },
    Export { name: "setbuf", ptr: Ptr(crate::msvcrt::validation::vc120::setbuf as *const ()) },
    Export { name: "setlocale", ptr: Ptr(crate::ucrt::locale::setlocale as *const ()) },
    Export { name: "setvbuf", ptr: Ptr(crate::msvcrt::validation::vc120::setvbuf as *const ()) },
    Export { name: "signal", ptr: Ptr(crate::msvcrt::startup::vc120::signal as *const ()) },
    Export { name: "sin", ptr: Ptr(crate::ucrt::math::sin as *const ()) },
    Export { name: "sinh", ptr: Ptr(crate::ucrt::math::sinh as *const ()) },
    Export { name: "sprintf", ptr: Ptr(crate::msvcrt::print::sprintf as *const ()) },
    Export { name: "sqrt", ptr: Ptr(crate::ucrt::math::sqrt as *const ()) },
    Export { name: "srand", ptr: Ptr(crate::ucrt::convert::srand as *const ()) },
    Export { name: "sscanf", ptr: Ptr(crate::msvcrt::scan::sscanf as *const ()) },
    Export { name: "strcat", ptr: Ptr(crate::ucrt::string::strcat as *const ()) },
    Export { name: "strcat_s", ptr: Ptr(crate::msvcrt::secure::vc120::strcat_s as *const ()) },
    Export { name: "strchr", ptr: Ptr(crate::ucrt::string::strchr as *const ()) },
    Export { name: "strcmp", ptr: Ptr(crate::ucrt::string::strcmp as *const ()) },
    Export { name: "strcoll", ptr: Ptr(crate::msvcrt::collate::vc120::strcoll as *const ()) },
    Export { name: "strcpy", ptr: Ptr(crate::ucrt::string::strcpy as *const ()) },
    Export { name: "strcpy_s", ptr: Ptr(crate::msvcrt::secure::vc120::strcpy_s as *const ()) },
    Export { name: "strcspn", ptr: Ptr(crate::ucrt::string::strcspn as *const ()) },
    Export { name: "strerror", ptr: Ptr(crate::ucrt::errno::strerror as *const ()) },
    Export { name: "strerror_s", ptr: Ptr(crate::msvcrt::validation::vc120::strerror_s as *const ()) },
    Export { name: "strftime", ptr: Ptr(crate::msvcrt::lctime::vc100::strftime as *const ()) },
    Export { name: "strlen", ptr: Ptr(crate::ucrt::string::strlen as *const ()) },
    Export { name: "strncat", ptr: Ptr(crate::ucrt::string::strncat as *const ()) },
    Export { name: "strncat_s", ptr: Ptr(crate::msvcrt::secure::vc120::strncat_s as *const ()) },
    Export { name: "strncmp", ptr: Ptr(crate::ucrt::string::strncmp as *const ()) },
    Export { name: "strncpy", ptr: Ptr(crate::ucrt::string::strncpy as *const ()) },
    Export { name: "strncpy_s", ptr: Ptr(crate::msvcrt::secure::vc120::strncpy_s as *const ()) },
    Export { name: "strnlen", ptr: Ptr(crate::ucrt::string::strnlen as *const ()) },
    Export { name: "strpbrk", ptr: Ptr(crate::ucrt::string::strpbrk as *const ()) },
    Export { name: "strrchr", ptr: Ptr(crate::ucrt::string::strrchr as *const ()) },
    Export { name: "strspn", ptr: Ptr(crate::ucrt::string::strspn as *const ()) },
    Export { name: "strstr", ptr: Ptr(crate::ucrt::string::strstr as *const ()) },
    Export { name: "strtod", ptr: Ptr(crate::msvcrt::numeric::vc120::strtod as *const ()) },
    Export { name: "strtof", ptr: Ptr(crate::msvcrt::numeric::vc120::strtof as *const ()) },
    Export { name: "strtoimax", ptr: Ptr(crate::msvcrt::integer::vc120::strtoimax as *const ()) },
    Export { name: "strtok", ptr: Ptr(crate::msvcrt::secure::vc120::strtok as *const ()) },
    Export { name: "strtok_s", ptr: Ptr(crate::msvcrt::secure::vc120::strtok_s as *const ()) },
    Export { name: "strtol", ptr: Ptr(crate::msvcrt::integer::vc120::strtol as *const ()) },
    Export { name: "strtold", ptr: Ptr(crate::msvcrt::numeric::vc120::strtod as *const ()) },
    Export { name: "strtoll", ptr: Ptr(crate::msvcrt::integer::vc120::strtoll as *const ()) },
    Export { name: "strtoul", ptr: Ptr(crate::msvcrt::integer::vc120::strtoul as *const ()) },
    Export { name: "strtoull", ptr: Ptr(crate::msvcrt::integer::vc120::strtoull as *const ()) },
    Export { name: "strtoumax", ptr: Ptr(crate::msvcrt::integer::vc120::strtoumax as *const ()) },
    Export { name: "strxfrm", ptr: Ptr(crate::msvcrt::collate::vc120::strxfrm as *const ()) },
    Export { name: "swscanf", ptr: Ptr(crate::msvcrt::scan::swscanf as *const ()) },
    Export { name: "system", ptr: Ptr(crate::ucrt::runtime::system as *const ()) },
    Export { name: "tan", ptr: Ptr(crate::ucrt::math::tan as *const ()) },
    Export { name: "tanh", ptr: Ptr(crate::msvcrt::math::vc120::tanh as *const ()) },
    Export { name: "tgamma", ptr: Ptr(crate::ucrt::math::tgamma as *const ()) },
    Export { name: "tmpfile", ptr: Ptr(crate::ucrt::stdio::tmpfile as *const ()) },
    Export { name: "tolower", ptr: Ptr(crate::ucrt::string::tolower as *const ()) },
    Export { name: "toupper", ptr: Ptr(crate::ucrt::string::toupper as *const ()) },
    Export { name: "towctrans", ptr: Ptr(crate::misc::msvcm80::towctrans as *const ()) },
    Export { name: "towlower", ptr: Ptr(crate::ucrt::string::towlower as *const ()) },
    Export { name: "towupper", ptr: Ptr(crate::ucrt::string::towupper as *const ()) },
    Export { name: "trunc", ptr: Ptr(crate::ucrt::math::trunc as *const ()) },
    Export { name: "truncf", ptr: Ptr(crate::ucrt::math::truncf as *const ()) },
    Export { name: "ungetc", ptr: Ptr(crate::ucrt::stdio::ungetc as *const ()) },
    Export { name: "ungetwc", ptr: Ptr(crate::ucrt::stdio::ungetwc as *const ()) },
    Export { name: "vfprintf", ptr: Ptr(crate::msvcrt::print::vfprintf as *const ()) },
    Export { name: "wcrtomb", ptr: Ptr(crate::ucrt::convert::wcrtomb as *const ()) },
    Export { name: "wcrtomb_s", ptr: Ptr(crate::msvcrt::multibyte::vc120::wcrtomb_s as *const ()) },
    Export { name: "wcscat", ptr: Ptr(crate::ucrt::string::wcscat as *const ()) },
    Export { name: "wcscat_s", ptr: Ptr(crate::msvcrt::secure::vc120::wcscat_s as *const ()) },
    Export { name: "wcschr", ptr: Ptr(crate::ucrt::string::wcschr as *const ()) },
    Export { name: "wcscmp", ptr: Ptr(crate::ucrt::string::wcscmp as *const ()) },
    Export { name: "wcscoll", ptr: Ptr(crate::msvcrt::collate::vc120::wcscoll as *const ()) },
    Export { name: "wcscpy", ptr: Ptr(crate::ucrt::string::wcscpy as *const ()) },
    Export { name: "wcscpy_s", ptr: Ptr(crate::msvcrt::secure::vc120::wcscpy_s as *const ()) },
    Export { name: "wcscspn", ptr: Ptr(crate::ucrt::string::wcscspn as *const ()) },
    Export { name: "wcsftime", ptr: Ptr(crate::msvcrt::lctime::vc100::wcsftime as *const ()) },
    Export { name: "wcslen", ptr: Ptr(crate::ucrt::string::wcslen as *const ()) },
    Export { name: "wcsncat", ptr: Ptr(crate::ucrt::string::wcsncat as *const ()) },
    Export { name: "wcsncat_s", ptr: Ptr(crate::msvcrt::secure::vc120::wcsncat_s as *const ()) },
    Export { name: "wcsncmp", ptr: Ptr(crate::ucrt::string::wcsncmp as *const ()) },
    Export { name: "wcsncpy", ptr: Ptr(crate::ucrt::string::wcsncpy as *const ()) },
    Export { name: "wcsncpy_s", ptr: Ptr(crate::msvcrt::secure::vc120::wcsncpy_s as *const ()) },
    Export { name: "wcsnlen", ptr: Ptr(crate::ucrt::string::wcsnlen as *const ()) },
    Export { name: "wcspbrk", ptr: Ptr(crate::ucrt::string::wcspbrk as *const ()) },
    Export { name: "wcsrchr", ptr: Ptr(crate::ucrt::string::wcsrchr as *const ()) },
    Export { name: "wcsrtombs", ptr: Ptr(crate::msvcrt::multibyte::vc120::wcsrtombs as *const ()) },
    Export { name: "wcsspn", ptr: Ptr(crate::ucrt::string::wcsspn as *const ()) },
    Export { name: "wcsstr", ptr: Ptr(crate::ucrt::string::wcsstr as *const ()) },
    Export { name: "wcstod", ptr: Ptr(crate::msvcrt::numeric::vc120::wcstod as *const ()) },
    Export { name: "wcstof", ptr: Ptr(crate::msvcrt::numeric::vc120::wcstof as *const ()) },
    Export { name: "wcstoimax", ptr: Ptr(crate::msvcrt::integer::vc120::wcstoimax as *const ()) },
    Export { name: "wcstok", ptr: Ptr(crate::ucrt::string::_wcstok as *const ()) },
    Export { name: "wcstok_s", ptr: Ptr(crate::msvcrt::secure::vc120::wcstok_s as *const ()) },
    Export { name: "wcstol", ptr: Ptr(crate::msvcrt::integer::vc120::wcstol as *const ()) },
    Export { name: "wcstold", ptr: Ptr(crate::msvcrt::numeric::vc120::wcstod as *const ()) },
    Export { name: "wcstoll", ptr: Ptr(crate::msvcrt::integer::vc120::wcstoll as *const ()) },
    Export { name: "wcstombs", ptr: Ptr(crate::ucrt::convert::wcstombs as *const ()) },
    Export { name: "wcstombs_s", ptr: Ptr(crate::msvcrt::multibyte::vc120::wcstombs_s as *const ()) },
    Export { name: "wcstoul", ptr: Ptr(crate::msvcrt::integer::vc120::wcstoul as *const ()) },
    Export { name: "wcstoull", ptr: Ptr(crate::msvcrt::integer::vc120::wcstoull as *const ()) },
    Export { name: "wcstoumax", ptr: Ptr(crate::msvcrt::integer::vc120::wcstoumax as *const ()) },
    Export { name: "wcsxfrm", ptr: Ptr(crate::msvcrt::collate::vc120::wcsxfrm as *const ()) },
    Export { name: "wctob", ptr: Ptr(crate::ucrt::convert::wctob as *const ()) },
    Export { name: "wctomb", ptr: Ptr(crate::ucrt::convert::wctomb as *const ()) },
    Export { name: "wctomb_s", ptr: Ptr(crate::msvcrt::multibyte::vc120::wctomb_s as *const ()) },
    Export { name: "wctrans", ptr: Ptr(crate::misc::msvcm80::wctrans as *const ()) },
    Export { name: "wctype", ptr: Ptr(crate::misc::msvcm80::wctype as *const ()) },
    Export { name: "wmemcpy_s", ptr: Ptr(crate::msvcrt::secure::vc120::wmemcpy_s as *const ()) },
    Export { name: "wmemmove_s", ptr: Ptr(crate::msvcrt::secure::vc120::wmemmove_s as *const ()) },
    Export { name: "wprintf", ptr: Ptr(crate::msvcrt::print::wprintf as *const ()) },
];

#[cfg(test)]
mod tests {
    use crate::msvcrt::print::swprintf_s_args as swprintf_s_impl;
    use crate::msvcrt::scan::tests::{sscanf_s_impl, swscanf_s_impl};
    use super::*;
    use crate::msvcrt::cxx::MsvcException;
    use std::ffi::c_void;

    #[test]
    fn shared_win64_crt_exports_use_real_entry_points_and_live_mbctype() {
        for name in [
            "_mbslen_l", "_mbsnbcnt", "_mbsncpy_s_l", "_mbcjmstojis", "_mbsicoll_l",
            "_strnset_s", "_iswupper_l", "_strtoimax_l", "_wcstombs_s_l", "_lfind_s",
            "_aligned_offset_recalloc", "_wcreat", "_fread_nolock_s", "_gmtime32_s",
            "_fpclassf", "_nextafterf", "_scalbf", "modff",
        ] {
            let actual = crate::lookup("msvcr120.dll", name).unwrap_or_else(|| panic!("missing {name}"));
            let expected = match name {
                "_scalbf" => crate::msvcrt::math::vc120::_scalbf as *const (),
                "_iswupper_l" => crate::msvcrt::legacy_wctype::msvcr120::_iswupper_l as *const (),
                "_lfind_s" => crate::msvcrt::utility::vc120::_lfind_s as *const (),
                "_wcstombs_s_l" => crate::msvcrt::multibyte::vc120::_wcstombs_s_l as *const (),
                "_mbsicoll_l" => crate::msvcrt::collate::vc120::_mbsicoll_l as *const (),
                "_strtoimax_l" => crate::msvcrt::integer::vc120::_strtoimax_l as *const (),
                "_strnset_s" => crate::msvcrt::secure::vc120::_strnset_s as *const (),
                "_gmtime32_s" => crate::msvcrt::calendar::vc120::_gmtime32_s as *const (),
                "_fread_nolock_s" => crate::msvcrt::validation::vc120::_fread_nolock_s as *const (),
                "_aligned_offset_recalloc" => crate::msvcrt::utility::vc120::_aligned_offset_recalloc as *const (),
                _ => crate::lookup("ucrtbase.dll", name).unwrap(),
            };
            assert_eq!(actual, expected, "{name}");
        }
        for name in ["_mbslen", "_mbsinc", "_mbsnbcmp", "_mbctoupper", "_ismbslead", "_ismbchira"] {
            let expected = if name == "_ismbslead" {
                crate::msvcrt::collate::_ismbslead as *const ()
            } else {
                crate::lookup("ucrtbase.dll", name).unwrap()
            };
            assert_eq!(
                crate::lookup("crtdll.dll", name).unwrap_or_else(|| panic!("missing {name}")),
                expected, "{name}"
            );
        }
        unsafe {
            let old = crate::ucrt::locale::_getmbcp();
            let table = crate::lookup("msvcr120.dll", "_mbctype").unwrap().cast::<u8>();
            assert_eq!(crate::ucrt::locale::_setmbcp(932), 0);
            assert_eq!(table, crate::ucrt::locale::__p__mbctype().cast_const());
            assert_ne!(*table.add(0x82 + 1) & 4, 0);
            assert_eq!(crate::ucrt::locale::_setmbcp(0), 0);
            assert_eq!(*table.add(0x82 + 1) & 4, 0);
            assert_eq!(crate::ucrt::locale::_setmbcp(old), 0);
        }
    }

    #[test]
    fn secure_wide_format_and_scan_use_legacy_units() {
        let fmt: Vec<u16> = "%S %s\0".encode_utf16().collect();
        let wide: Vec<u16> = "xy\0".encode_utf16().collect();
        let narrow = *b"ab\0\0";
        let mut output = [0xaaaa_u16; 8];
        let print = [
            output.as_mut_ptr() as u64, 6, fmt.as_ptr() as u64,
            narrow.as_ptr() as u64, wide.as_ptr() as u64,
        ];
        assert_eq!(unsafe { swprintf_s_impl(print.as_ptr()) }, 5);
        assert_eq!(output, [97, 98, 32, 120, 121, 0, 0xaaaa, 0xaaaa]);
        let mut out_bytes = [0xcc_u8; 8];
        let mut out_wide = [0xaaaa_u16; 4];
        let scan = [
            output.as_ptr() as u64, fmt.as_ptr() as u64,
            out_bytes.as_mut_ptr() as u64, 3, out_wide.as_mut_ptr() as u64, 3,
        ];
        assert_eq!(unsafe { swscanf_s_impl(scan.as_ptr()) }, 2);
        assert_eq!(out_bytes, [97, 98, 0, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc]);
        assert_eq!(out_wide, [120, 121, 0, 0xaaaa]);
    }

    #[test]
    fn extra_exports_unique_and_non_null() {
        let mut seen = std::collections::HashSet::new();
        for e in EXTRA_EXPORTS {
            assert!(seen.insert(e.name), "duplicate export: {}", e.name);
            assert!(!e.ptr.0.is_null(), "null export: {}", e.name);
        }
        assert!(EXTRA_EXPORTS.len() >= 950);
    }

    #[test]
    fn fma3_symlink_and_concrt_forwarding() {
        unsafe {
            let saved = m120_get_fma3_enable();
            assert_eq!(m120_set_fma3_enable(0), 0);
            assert_eq!(m120_get_fma3_enable(), 0);
            let expected = i32::from(crate::ucrt::math::fma3_available());
            assert_eq!(m120_set_fma3_enable(1), expected);
            assert_eq!(m120_get_fma3_enable(), expected);
            assert_eq!(m120_set_fma3_enable(0), 0);
            m120_set_fma3_enable(saved);

            // NULL link/target fails cleanly
            assert_eq!(m120_crt_create_symlink_w(ptr::null(), ptr::null(), 0), 0);

            // Concurrency forwarding resolves real concrt140 symbols
            let name = "?_GetConcurrency@details@Concurrency@@YAIXZ";
            let entry = crate::lookup("msvcr120.dll", name).unwrap();
            assert!(!entry.is_null());
            assert_eq!(entry, crate::lookup("concrt140.dll", name).unwrap());
            let concurrency: unsafe extern "win64" fn() -> u32 = std::mem::transmute(entry);
            assert!(concurrency() >= 1);
        }
    }

    #[test]
    fn std_exception_and_frame_info_lifecycle() {
        unsafe {
            let mut exc = MsvcException { vtable: ptr::null(), what: ptr::null(), do_free: 0 };
            let msg = b"boom\0".as_ptr();
            cxx::exception_ctor::<false>(&mut exc, &msg);
            let w = cxx::exception_what(&exc);
            assert_eq!(std::ffi::CStr::from_ptr(w.cast()).to_str().unwrap(), "boom");
            // Virtual destructor (slot 0) must be registered for ARM64 VA_DISPATCH
            assert_eq!(
                crate::com::com_call_slot_raw((&mut exc as *mut MsvcException).cast(), 0, &[0]),
                Some((&mut exc as *mut MsvcException) as u64)
            );
            assert!(exc.what.is_null());

            use crate::misc::vcruntime140 as frames;
            let obj = 0x1234usize as *const c_void;
            assert_eq!(frames::_IsExceptionObjectToBeDestroyed(obj), 1);
            let mut fi = [0usize; 2];
            frames::_CreateFrameInfo(fi.as_mut_ptr().cast(), obj);
            assert_eq!(frames::_IsExceptionObjectToBeDestroyed(obj), 0);
            frames::_FindAndUnlinkFrame(fi.as_mut_ptr().cast());
            assert_eq!(frames::_IsExceptionObjectToBeDestroyed(obj), 1);
        }
    }

    #[test]
    fn c99_complex_math_and_imaxdiv() {
        unsafe {
            let mut z = Dcomplex { val: [0.0, 0.0] };
            m120_cbuild(&mut z, 3.0, 4.0);
            assert!((m120_creal(&z) - 3.0).abs() < 1e-12);
            assert!((m120_cimag(&z) - 4.0).abs() < 1e-12);

            let fz = m120_fcbuild(1.5, -2.5);
            assert!((m120_crealf(fz) - 1.5).abs() < 1e-6);
            assert!((m120_cimagf(fz) + 2.5).abs() < 1e-6);

            let mut quo = 0i32;
            let rem = m120_remquo(10.0, 3.0, &mut quo);
            assert!((rem - 1.0).abs() < 1e-12);
            assert_eq!(quo, 3);

            // Win64 imaxdiv_t has two 64-bit members, returned through
            // the hidden pointer in RCX. Exercise the exported address.
            type ImaxDiv = unsafe extern "win64" fn(*mut i64, i64, i64) -> *mut i64;
            let divide: ImaxDiv = std::mem::transmute(crate::lookup("msvcr120.dll", "imaxdiv").unwrap());
            let mut bytes = [0xa5u8; 18];
            let out = bytes.as_mut_ptr().add(1).cast::<i64>();
            assert_eq!(divide(out, 17, 5), out);
            assert_eq!(out.read_unaligned(), 3);
            assert_eq!(out.add(1).read_unaligned(), 2);
            assert_eq!((bytes[0], bytes[17]), (0xa5, 0xa5));

            // scalbln / scalblnf edge cases: no NaN for 0 * 2^1024, no overflow for 1e-300 * 2^1024
            #[cfg(target_arch = "aarch64")]
            type Scale<T> = unsafe extern "win64" fn(u64, i32, T) -> T;
            #[cfg(not(target_arch = "aarch64"))]
            type Scale<T> = unsafe extern "win64" fn(T, i32) -> T;
            let double: Scale<f64> = std::mem::transmute(crate::lookup("msvcr120.dll", "scalbln").unwrap());
            let single: Scale<f32> = std::mem::transmute(crate::lookup("msvcr120.dll", "scalblnf").unwrap());
            #[cfg(target_arch = "aarch64")]
            let (m120_scalbln, m120_scalblnf) = (|x, n| double(0, n, x), |x, n| single(0, n, x));
            #[cfg(not(target_arch = "aarch64"))]
            let (m120_scalbln, m120_scalblnf) = (double, single);
            assert_eq!(m120_scalbln(0.0, 1024), 0.0);
            let tiny_scaled = m120_scalbln(1e-300, 1024);
            assert!(tiny_scaled.is_finite() && tiny_scaled > 0.0);
            assert_eq!(m120_scalblnf(0.0, 200), 0.0);
            let tiny_f = m120_scalblnf(1e-35, 130);
            assert!(tiny_f.is_finite() && tiny_f > 0.0);

            // pure-Rust nexttowardf handles f64 distinction cleanly
            let up = m120_nexttowardf(1.0f32, 1.0 + 1e-12);
            assert_eq!(up, 1.0f32.next_up());
            let dn = m120_nexttowardf(1.0f32, 1.0 - 1e-12);
            assert_eq!(dn, 1.0f32.next_down());
            assert_eq!(m120_nexttowardf(-0.0f32, 0.0f64).to_bits(), 0.0f32.to_bits());
        }
    }

    #[test]
    fn secure_scanf_ctype_table_and_sys_errlist() {
        unsafe {
            // sscanf_s with %s consumes (dst, buf_size) pair cleanly before %d
            let mut word = [0u8; 16];
            let mut num: i32 = 0;
            let input = b"hello 42\0";
            let fmt = b"%s %d\0";
            let args: [u64; 5] = [
                input.as_ptr() as u64,
                fmt.as_ptr() as u64,
                word.as_mut_ptr() as u64,
                word.len() as u64,
                (&mut num as *mut i32) as u64,
            ];
            assert_eq!(sscanf_s_impl(args.as_ptr()), 2);
            assert_eq!(&word[..5], b"hello");
            assert_eq!(num, 42);

            // _pctype ASCII table must be populated (non-zero for 'A', '5', ' ')
            let pctype = crate::msvcrt::locale::__p__pctype().read_unaligned();
            assert_ne!(*pctype.add(b'A' as usize) & 0x0001, 0);
            assert_ne!(*pctype.add(b'5' as usize) & 0x0004, 0);
            assert_ne!(*pctype.add(b' ' as usize) & 0x0008, 0);

            // _sys_errlist has all 43 valid strings matching _sys_nerr
            let nerr = crate::lookup("msvcr120.dll", "_sys_nerr").unwrap().cast::<i32>();
            let list = crate::lookup("msvcr120.dll", "_sys_errlist").unwrap().cast::<*const u8>();
            assert_eq!(nerr.read_unaligned() as usize + 1, crate::ucrt::errno::MESSAGES.len());
            assert_eq!(list, crate::ucrt::errno::__sys_errlist());
            assert_eq!(
                std::ffi::CStr::from_ptr(list.add(22).read_unaligned().cast()).to_str().unwrap(),
                "Invalid argument"
            );
        }
    }
}
