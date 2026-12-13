//! Legacy Win64 CRT entry points. ABI-compatible calls have explicit
//! bindings to the shared CRT backends. Version-specific entry points
//! preserve the older layouts, callbacks and parameter conventions.
//!
//! DLL callback lists adapted from Wine 12.0-rc2, dlls/msvcrt/exit.c.
//! Copyright 2000 Jon Griffiths. LGPL-2.1-or-later.

use crate::ucrt::stdio::FILE;
use crate::ucrt::time::{calendar_exports, TimeCrt, Tm};
use std::ffi::c_void;

use crate::{Export, Ptr};

pub unsafe extern "win64" fn _set_SSE2_enable(flag: i32) -> i32 {
    crate::msvcrt::math::set_sse2::<0>(flag)
}

// The generated table derives names from Rust identifiers. Preserve the
// exact PE decoration for C++ and x87 symbols in the same static table.
// These are named exports, with no fixed ordinals in Wine 12.0-rc2.
pub static EXTRA_EXPORTS: &[Export] = &[
    Export { name: "_heapused", ptr: Ptr(alloc::heapused as *const ()) },
    Export { name: "?set_new_handler@@YAP6AXXZP6AXXZ@Z", ptr: Ptr(alloc::reset_new_handler as *const ()) },
    Export { name: "??0__non_rtti_object@@QEAA@AEBV0@@Z", ptr: Ptr(cxx::__non_rtti_object_copy_ctor::<true> as *const ()) },
    Export { name: "??0__non_rtti_object@@QEAA@PEBD@Z", ptr: Ptr(cxx::__non_rtti_object_ctor::<true> as *const ()) },
    Export { name: "??0bad_cast@@AEAA@PEBQEBD@Z", ptr: Ptr(cxx::bad_cast_ctor::<true> as *const ()) },
    Export { name: "??0bad_cast@@QEAA@AEBQEBD@Z", ptr: Ptr(cxx::bad_cast_ctor::<true> as *const ()) },
    Export { name: "??0bad_cast@@QEAA@AEBV0@@Z", ptr: Ptr(cxx::bad_cast_copy_ctor::<true> as *const ()) },
    Export { name: "??0bad_cast@@QEAA@PEBD@Z", ptr: Ptr(cxx::bad_cast_ctor_charptr::<true> as *const ()) },
    Export { name: "??0bad_typeid@@QEAA@AEBV0@@Z", ptr: Ptr(cxx::bad_typeid_copy_ctor::<true> as *const ()) },
    Export { name: "??0bad_typeid@@QEAA@PEBD@Z", ptr: Ptr(cxx::bad_typeid_ctor::<true> as *const ()) },
    Export { name: "??0exception@@QEAA@AEBQEBD@Z", ptr: Ptr(cxx::exception_ctor::<true> as *const ()) },
    Export { name: "??0exception@@QEAA@AEBQEBDH@Z", ptr: Ptr(cxx::exception_ctor_noalloc::<true> as *const ()) },
    Export { name: "??0exception@@QEAA@AEBV0@@Z", ptr: Ptr(cxx::exception_copy_ctor::<true> as *const ()) },
    Export { name: "??0exception@@QEAA@XZ", ptr: Ptr(cxx::exception_default_ctor::<true> as *const ()) },
    Export { name: "??1__non_rtti_object@@UEAA@XZ", ptr: Ptr(cxx::exception_dtor as *const ()) },
    Export { name: "??1bad_cast@@UEAA@XZ", ptr: Ptr(cxx::exception_dtor as *const ()) },
    Export { name: "??1bad_typeid@@UEAA@XZ", ptr: Ptr(cxx::exception_dtor as *const ()) },
    Export { name: "??1exception@@UEAA@XZ", ptr: Ptr(cxx::exception_dtor as *const ()) },
    Export { name: "??1type_info@@UEAA@XZ", ptr: Ptr(cxx::type_info_dtor as *const ()) },
    Export { name: "??4__non_rtti_object@@QEAAAEAV0@AEBV0@@Z", ptr: Ptr(cxx::exception_opequals as *const ()) },
    Export { name: "??4bad_cast@@QEAAAEAV0@AEBV0@@Z", ptr: Ptr(cxx::exception_opequals as *const ()) },
    Export { name: "??4bad_typeid@@QEAAAEAV0@AEBV0@@Z", ptr: Ptr(cxx::exception_opequals as *const ()) },
    Export { name: "??4exception@@QEAAAEAV0@AEBV0@@Z", ptr: Ptr(cxx::exception_opequals as *const ()) },
    Export { name: "??8type_info@@QEBAHAEBV0@@Z", ptr: Ptr(cxx::type_info_eq as *const ()) },
    Export { name: "??9type_info@@QEBAHAEBV0@@Z", ptr: Ptr(cxx::type_info_ne as *const ()) },
    Export { name: "??_7__non_rtti_object@@6B@", ptr: Ptr(cxx::Class::NonRtti.vtable(true).cast()) },
    Export { name: "??_7bad_cast@@6B@", ptr: Ptr(cxx::Class::BadCast.vtable(true).cast()) },
    Export { name: "??_7bad_typeid@@6B@", ptr: Ptr(cxx::Class::BadTypeId.vtable(true).cast()) },
    Export { name: "??_7exception@@6B@", ptr: Ptr(cxx::Class::Exception.vtable(true).cast()) },
    Export { name: "??_Fbad_cast@@QEAAXXZ", ptr: Ptr(cxx::bad_cast_default_ctor::<true> as *const ()) },
    Export { name: "??_Fbad_typeid@@QEAAXXZ", ptr: Ptr(cxx::bad_typeid_default_ctor::<true> as *const ()) },
    Export { name: "?before@type_info@@QEBAHAEBV1@@Z", ptr: Ptr(cxx::type_info_before as *const ()) },
    Export { name: "?name@type_info@@QEBAPEBDXZ", ptr: Ptr(cxx::type_info_name as *const ()) },
    Export { name: "?raw_name@type_info@@QEBAPEBDXZ", ptr: Ptr(cxx::type_info_raw_name as *const ()) },
    Export { name: "?what@exception@@UEBAPEBDXZ", ptr: Ptr(cxx::exception_what as *const ()) },
    Export { name: "$I10_OUTPUT", ptr: Ptr(decimal::i10_output as *const ()) },
    Export { name: "??2@YAPEAX_K@Z", ptr: Ptr(alloc::operator_new as *const ()) },
    Export { name: "??2@YAPEAX_KHPEBDH@Z", ptr: Ptr(alloc::operator_new_dbg as *const ()) },
    Export { name: "??3@YAXPEAX@Z", ptr: Ptr(crate::ucrt::heap::free as *const ()) },
    Export { name: "??_U@YAPEAX_K@Z", ptr: Ptr(alloc::operator_new as *const ()) },
    Export { name: "??_U@YAPEAX_KHPEBDH@Z", ptr: Ptr(alloc::operator_new_dbg as *const ()) },
    Export { name: "??_V@YAXPEAX@Z", ptr: Ptr(crate::ucrt::heap::free as *const ()) },
    Export { name: "?_query_new_handler@@YAP6AH_K@ZXZ", ptr: Ptr(crate::ucrt::runtime::_query_new_handler as *const ()) },
    Export { name: "?_query_new_mode@@YAHXZ", ptr: Ptr(crate::ucrt::runtime::_query_new_mode as *const ()) },
    Export { name: "?_set_new_handler@@YAP6AH_K@ZP6AH0@Z@Z", ptr: Ptr(crate::ucrt::runtime::_set_new_handler as *const ()) },
    Export { name: "?_set_new_mode@@YAHH@Z", ptr: Ptr(startup::_set_new_mode as *const ()) },
    Export { name: "?_set_se_translator@@YAP6AXIPEAU_EXCEPTION_POINTERS@@@ZP6AXI0@Z@Z", ptr: Ptr(crate::misc::vcruntime140::_set_se_translator as *const ()) },
    Export { name: "?set_terminate@@YAP6AXXZP6AXXZ@Z", ptr: Ptr(crate::ucrt::runtime::set_terminate as *const ()) },
    Export { name: "?set_unexpected@@YAP6AXXZP6AXXZ@Z", ptr: Ptr(crate::misc::vcruntime140::set_unexpected as *const ()) },
    Export { name: "?terminate@@YAXXZ", ptr: Ptr(crate::ucrt::runtime::terminate as *const ()) },
    Export { name: "?unexpected@@YAXXZ", ptr: Ptr(crate::misc::vcruntime140::unexpected as *const ()) },
];

const AUTO_EXPORTS: &[Export] = include!(concat!(env!("OUT_DIR"), "/msvcrt_exports.rs"));
pub static EXPORTS: &[Export] =
    &crate::combine_exports::<{ AUTO_EXPORTS.len() + EXTRA_EXPORTS.len() }>(AUTO_EXPORTS, EXTRA_EXPORTS);

#[path = "msvcrt/handlers.rs"]
pub(crate) mod handlers;
#[path = "msvcrt/ptd.rs"]
pub(crate) mod ptd;
#[path = "msvcrt/capture.rs"]
pub(crate) mod capture;
#[path = "msvcrt/multibyte.rs"]
pub(crate) mod multibyte;
#[path = "msvcrt/collate.rs"]
pub(crate) mod collate;
#[path = "msvcrt/integer.rs"]
pub(crate) mod integer;
#[path = "msvcrt/calendar.rs"]
pub(crate) mod calendar;
#[path = "msvcrt/secure.rs"]
pub(crate) mod secure;
#[path = "msvcrt/utility.rs"]
pub(crate) mod utility;
#[path = "msvcrt/cxx.rs"]
pub(crate) mod cxx;
#[path = "msvcrt/typeinfo.rs"]
pub(crate) mod typeinfo;
#[path = "msvcrt/alloc.rs"]
pub(crate) mod alloc;
#[path = "msvcrt/decimal.rs"]
pub(crate) mod decimal;

#[path = "msvcrt/math.rs"]
pub(crate) mod math;
#[path = "msvcrt/compat.rs"]
pub(crate) mod compat;
#[path = "msvcrt/print.rs"]
pub(crate) mod print;
#[path = "msvcrt/scan.rs"]
pub(crate) mod scan;
#[path = "msvcrt/numeric.rs"]
pub(crate) mod numeric;
#[path = "msvcrt/systime.rs"]
pub(crate) mod systime;
#[path = "msvcrt/process.rs"]
pub(crate) mod process;
#[path = "msvcrt/startup.rs"]
pub(crate) mod startup;
#[path = "msvcrt/validation.rs"]
pub(crate) mod validation;
#[path = "msvcrt/tasks.rs"]
pub(crate) mod tasks;
#[path = "msvcrt/ioinfo.rs"]
pub(crate) mod ioinfo;
#[path = "msvcrt/lctime.rs"]
pub(crate) mod lctime;
#[path = "msvcrt/legacy_wctype.rs"]
pub(crate) mod legacy_wctype;
#[path = "msvcrt/locale.rs"]
pub(crate) mod locale;

// @exports __lc_codepage __lc_collate_cp __lc_handle __mb_cur_max __setlc_active __unguarded_readlc_active
// @exports _ctype _pctype ___lc_handle_func ___setlc_active_func
// @exports ___unguarded_readlc_active_add_func
pub(crate) use locale::{
    __lc_codepage, __lc_collate_cp, __lc_handle, __mb_cur_max, __setlc_active,
    __unguarded_readlc_active, _ctype, _pctype, ___lc_handle_func,
    ___setlc_active_func, ___unguarded_readlc_active_add_func,
};
// @exports _iob
pub(crate) const _iob: *const () = crate::ucrt::stdio::DATA_IOB.0;

// @exports __argc __argv __wargv __initenv __winitenv _environ _wenviron _acmdln _wcmdln _pgmptr _wpgmptr
// @exports _osplatform _osver _winmajor _winminor _winver _fmode _commode _daylight _dstbias _timezone
// @exports _tzname _HUGE __getmainargs __wgetmainargs __set_app_type _get_environ _get_wenviron
// @exports _get_osplatform _get_osver _get_winmajor _get_winminor _wgetenv _wgetenv_s _wputenv _wputenv_s
pub(crate) use startup::{
    __argc, __argv, __wargv, __initenv, __winitenv, _environ, _wenviron, _acmdln, _wcmdln, _pgmptr,
    _wpgmptr, _osplatform, _osver, _winmajor, _winminor, _winver, _fmode, _commode, _daylight, _dstbias,
    _timezone, _tzname, _HUGE, __getmainargs, __wgetmainargs, __set_app_type, _get_environ,
    _get_wenviron, _get_osplatform, _get_osver, _get_winmajor, _get_winminor, _wgetenv, _wgetenv_s,
    _wputenv, _wputenv_s,
};

pub(crate) use compat::exponent_flags;
// @exports __crtGetStringTypeW __crtLCMapStringA __crtLCMapStringW _get_output_format _get_sbh_threshold
// @exports _heapadd _set_output_format
pub(crate) use compat::{
    __crtGetStringTypeW, __crtLCMapStringA, __crtLCMapStringW, _get_output_format, _get_sbh_threshold,
    _heapadd, _set_output_format,
};

// Wine 12.0-rc2 dlls/msvcrt/{locale,mbcs}.c. These calls have exactly the
// kernel32 prototypes or operate on raw bytes, including a terminating NUL.
// @exports __crtCompareStringA __crtCompareStringW __crtGetLocaleInfoW
pub(crate) use crate::kernel32::string::{
    CompareStringA as __crtCompareStringA, CompareStringW as __crtCompareStringW,
    GetLocaleInfoW as __crtGetLocaleInfoW,
};
// @exports _mbscat _mbscpy
pub(crate) use crate::ucrt::string::{strcat as _mbscat, strcpy as _mbscpy};
// @exports _mbctype
pub(crate) const _mbctype: *const () = crate::ucrt::locale::LEGACY_MBCTYPE.as_ptr().cast();

// @exports __RTCastToVoid __RTDynamicCast __RTtypeid
pub(crate) use crate::misc::vcruntime140::legacy_rtti::{__RTCastToVoid, __RTDynamicCast, __RTtypeid};
// @exports _resetstkoflw
pub(crate) use crate::ucrt::runtime::_resetstkoflw;
// @exports _abnormal_termination
pub(crate) use crate::misc::vcruntime140::abnormal_termination as _abnormal_termination;

// @exports _get_unexpected _setjmpex
pub(crate) use crate::misc::vcruntime140::{
    _get_unexpected, __intrinsic_setjmpex as _setjmpex,
};

// @exports _fprintf_l _fprintf_p _fprintf_p_l _fprintf_s_l _fwprintf_l _fwprintf_p _fwprintf_p_l
// @exports _fwprintf_s_l _scprintf _scprintf_l _scprintf_p_l _scwprintf _scwprintf_l _scwprintf_p_l
// @exports _snprintf_c _snprintf_c_l _snprintf_l _snprintf_s _snprintf_s_l _snwprintf_l _snwprintf_s
// @exports _snwprintf_s_l _sprintf_l _sprintf_p_l _sprintf_s_l _swprintf_c _swprintf_c_l _swprintf_p_l
// @exports _swprintf_s_l _vfprintf_l _vfprintf_p _vfprintf_p_l _vfprintf_s_l _vfwprintf_l _vfwprintf_p
// @exports _vfwprintf_p_l _vfwprintf_s_l _vscprintf _vscprintf_l _vscprintf_p_l _vscwprintf _vscwprintf_l
// @exports _vscwprintf_p_l _vsnprintf_c _vsnprintf_c_l _vsnprintf_l _vsnprintf_s _vsnprintf_s_l _vsnwprintf_l
// @exports _vsnwprintf_s _vsnwprintf_s_l _vsprintf_l _vsprintf_p _vsprintf_p_l _vsprintf_s_l _vswprintf_c
// @exports _vswprintf_c_l _vswprintf_l _vswprintf_p_l _vswprintf_s_l _vwprintf_l _wprintf_l fprintf_s
// @exports fwprintf_s printf_s vfprintf_s vfwprintf_s vprintf_s vwprintf_s wprintf_s
pub(crate) use print::pre80::{
    _fprintf_l, _fprintf_p, _fprintf_p_l, _fprintf_s_l, _fwprintf_l, _fwprintf_p, _fwprintf_p_l,
    _fwprintf_s_l, _scprintf, _scprintf_l, _scprintf_p_l, _scwprintf, _scwprintf_l, _scwprintf_p_l,
    _snprintf_c, _snprintf_c_l, _snprintf_l, _snprintf_s, _snprintf_s_l, _snwprintf_l, _snwprintf_s,
    _snwprintf_s_l, _sprintf_l, _sprintf_p_l, _sprintf_s_l, _swprintf_c, _swprintf_c_l, _swprintf_p_l,
    _swprintf_s_l, _vfprintf_l, _vfprintf_p, _vfprintf_p_l, _vfprintf_s_l, _vfwprintf_l, _vfwprintf_p,
    _vfwprintf_p_l, _vfwprintf_s_l, _vscprintf, _vscprintf_l, _vscprintf_p_l, _vscwprintf,
    _vscwprintf_l, _vscwprintf_p_l, _vsnprintf_c, _vsnprintf_c_l, _vsnprintf_l, _vsnprintf_s,
    _vsnprintf_s_l, _vsnwprintf_l, _vsnwprintf_s, _vsnwprintf_s_l, _vsprintf_l, _vsprintf_p,
    _vsprintf_p_l, _vsprintf_s_l, _vswprintf_c, _vswprintf_c_l, _vswprintf_l, _vswprintf_p_l,
    _vswprintf_s_l, _vwprintf_l, _wprintf_l, fprintf_s, fwprintf_s, printf_s, vfprintf_s, vfwprintf_s,
    vprintf_s, vwprintf_s, wprintf_s,
};

// @exports _fscanf_l _fscanf_s_l _fwscanf_l _fwscanf_s_l _scanf_l _scanf_s_l _snscanf _snscanf_l _snscanf_s
// @exports _snscanf_s_l _snwscanf _snwscanf_l _snwscanf_s _snwscanf_s_l _sscanf_l _sscanf_s_l _swscanf_l
// @exports _swscanf_s_l _wscanf_l _wscanf_s_l fwscanf fwscanf_s wscanf wscanf_s
pub(crate) use scan::pre80::{
    _fscanf_l, _fscanf_s_l, _fwscanf_l, _fwscanf_s_l, _scanf_l, _scanf_s_l, _snscanf, _snscanf_l,
    _snscanf_s, _snscanf_s_l, _snwscanf, _snwscanf_l, _snwscanf_s, _snwscanf_s_l, _sscanf_l,
    _sscanf_s_l, _swscanf_l, _swscanf_s_l, _wscanf_l, _wscanf_s_l, fwscanf, fwscanf_s, wscanf, wscanf_s,
};

// @exports _ismbbalnum _ismbbalpha _ismbbgraph _ismbbkalnum _ismbbkprint _ismbbkpunct _ismbbprint _ismbbpunct
pub(crate) use crate::ucrt::mbcs::{
    _ismbbalnum, _ismbbalpha, _ismbbgraph, _ismbbkalnum, _ismbbkprint, _ismbbkpunct, _ismbbprint,
    _ismbbpunct,
};
// @exports __CxxDetectRethrow __CxxExceptionFilter __CxxQueryExceptionSize __CxxRegisterExceptionObject
// @exports _purecall
pub(crate) use startup::_purecall;
// @exports __CxxUnregisterExceptionObject __DestructExceptionObject __uncaught_exception _setjmp
// @exports longjmp
pub(crate) use crate::misc::vcruntime140::{
    __CxxDetectRethrow, __CxxExceptionFilter, __CxxQueryExceptionSize, __CxxRegisterExceptionObject,
    __CxxUnregisterExceptionObject, destruct_exception_object as __DestructExceptionObject,
    __uncaught_exception,
    __intrinsic_setjmp as _setjmp, longjmp,
};
// @exports _sys_errlist _sys_nerr
pub(crate) const _sys_errlist: *const () = crate::ucrt::errno::DATA_SYS_ERRLIST.0;
pub(crate) const _sys_nerr: *const () = crate::ucrt::errno::DATA_SYS_NERR.0;

// @exports _mktemp _mktemp_s _wmktemp _wmktemp_s tmpnam tmpnam_s _wtmpnam _wtmpnam_s _tempnam _wtempnam
// @exports _rmtmp
pub(crate) use crate::ucrt::temp::{
    _mktemp, legacy_mktemp_s as _mktemp_s, _wmktemp, legacy_wmktemp_s as _wmktemp_s,
    legacy_tmpnam as tmpnam, legacy_tmpnam_s as tmpnam_s,
    legacy_wtmpnam as _wtmpnam, legacy_wtmpnam_s as _wtmpnam_s, _tempnam, _wtempnam, _rmtmp,
};
// @exports _ungetch _ungetwch _putch _putwch _getwch _getche _getwche
pub(crate) use crate::ucrt::conio::{
    _ungetch, _ungetwch, _putch, _putwch, _getwch, _getche, _getwche,
};
// @exports _seterrormode _sleep _loaddll _unloaddll _getdllprocaddr _cwait _wsystem
pub(crate) use crate::ucrt::process::{
    _seterrormode, _sleep, _loaddll, _unloaddll, _getdllprocaddr, _cwait, _wsystem,
};
// @exports _wperror
pub(crate) use crate::ucrt::stdio::_wperror;
// @exports _set_controlfp
pub(crate) use crate::ucrt::runtime::_set_controlfp;
// @exports isleadbyte
pub(crate) use crate::ucrt::locale::isleadbyte;
// @exports _cprintf _cprintf_l _cwprintf _cwprintf_l _vcprintf _vcprintf_l _vcwprintf _vcwprintf_l
pub(crate) use print::pre80::{
    _cprintf, _cprintf_l, _cwprintf, _cwprintf_l, _vcprintf, _vcprintf_l, _vcwprintf, _vcwprintf_l,
};
// @exports _cscanf _cscanf_l _cscanf_s _cscanf_s_l _cwscanf _cwscanf_l _cwscanf_s _cwscanf_s_l
pub(crate) use scan::pre80::{
    _cscanf, _cscanf_l, _cscanf_s, _cscanf_s_l, _cwscanf, _cwscanf_l, _cwscanf_s, _cwscanf_s_l,
};
// @exports _aexit_rtn _amsg_exit _get_pgmptr _get_wpgmptr _get_fmode _set_fmode
pub(crate) use startup::{_aexit_rtn, _amsg_exit, _get_pgmptr, _get_wpgmptr, _get_fmode, _set_fmode};

// @exports _execl _execle _execlp _execlpe _execv _execve _execvp _execvpe _spawnl _spawnle _spawnlp
// @exports _spawnlpe _spawnv _spawnve _spawnvp _spawnvpe _wexecl _wexecle _wexeclp _wexeclpe _wexecv _wexecve
// @exports _wexecvp _wexecvpe _wspawnl _wspawnle _wspawnlp _wspawnlpe _wspawnv _wspawnve _wspawnvp _wspawnvpe
pub(crate) use process::{
    _execl, _execle, _execlp, _execlpe, _execv, _execve, _execvp, _execvpe, _spawnl, _spawnle, _spawnlp,
    _spawnlpe, _spawnv, _spawnve, _spawnvp, _spawnvpe, _wexecl, _wexecle, _wexeclp, _wexeclpe, _wexecv,
    _wexecve, _wexecvp, _wexecvpe, _wspawnl, _wspawnle, _wspawnlp, _wspawnlpe, _wspawnv, _wspawnve,
    _wspawnvp, _wspawnvpe,
};
// @exports _putenv_s getenv getenv_s
pub(crate) use startup::{_putenv_s, getenv, getenv_s};

// The unversioned CRT only consults the process handler. Before MSVCR80,
// the default is non-fatal (Wine 12.0-rc2 dlls/msvcrt/errno.c).
pub unsafe extern "win64" fn _invalid_parameter(
    expr: *const u16,
    func: *const u16,
    file: *const u16,
    line: u32,
    reserved: usize,
) {
    let handler = crate::ucrt::runtime::_get_invalid_parameter_handler();
    if handler != 0 {
        crate::call_guest8(handler, expr as u64, func as u64, file as u64, u64::from(line), reserved as u64, 0, 0, 0);
    } else {
        log::warn!("msvcrt!_invalid_parameter called without an installed handler (line {line})");
    }
}

// @exports atof _atof_l strtod _strtod_l wcstod _wcstod_l _wtof _wtof_l _atodbl _atodbl_l _atoflt_l
// @exports __STRINGTOLD _atoldbl _atoldbl_l
pub(crate) use numeric::pre80::{
    atof, _atof_l, strtod, _strtod_l, wcstod, _wcstod_l, _wtof, _wtof_l, _atodbl, _atodbl_l, _atoflt_l,
    __STRINGTOLD, _atoldbl, _atoldbl_l,
};
// @exports _getsystime
pub(crate) use systime::legacy_getsystime as _getsystime;
// @exports signal raise
pub(crate) use compat::{signal, raise};
// @exports _XcptFilter __CppXcptFilter
pub(crate) use crate::ucrt::runtime::{_XcptFilter, _seh_filter_dll as __CppXcptFilter};

// @exports _ecvt _fcvt _ecvt_s _fcvt_s
pub(crate) use crate::ucrt::cvt::{_ecvt, _fcvt, _ecvt_s, _fcvt_s};
// @exports _gcvt _gcvt_s
pub(crate) use numeric::{_gcvt, _gcvt_s};

// @exports tmpfile_s
pub(crate) use crate::ucrt::temp::legacy_tmpfile_s as tmpfile_s;

// @exports __lconv_init
pub(crate) use crate::ucrt::locale::__initialize_lconv_for_unsigned_char as __lconv_init;

// The legacy CRT predates per-thread invalid-parameter handlers. Preserve
// its validation paths for assertions, console, thread and control-word APIs.
// @exports _assert _beginthread _beginthreadex _controlfp_s _cputs _cputws _wassert
pub(crate) use startup::{
    _assert, _beginthread, _beginthreadex, _controlfp_s, _cputs, _cputws, _wassert,
};
// @exports __fpecode __pxcptinfoptrs __threadhandle __threadid _callnewh _clearfp _control87 _controlfp
// @exports _endthread _endthreadex _exit _fpreset _get_terminate _getch _getpid _initterm _initterm_e _kbhit
// @exports _statusfp system
pub(crate) use crate::ucrt::runtime::{
    __fpecode, __pxcptinfoptrs, __threadhandle, __threadid, _callnewh, _clearfp, _control87, _controlfp,
    _endthread, _endthreadex, _exit, _fpreset, _get_terminate, _getch, _getpid, _initterm, _initterm_e,
    _kbhit, _statusfp, system,
};

// Share the code-page-sensitive byte routines and their mbctype state. The
// two-argument wcstok has a separate legacy entry point below.
// @exports _mblen_l _mbstowcs_l _mbtowc_l
pub(crate) use crate::ucrt::convert::{_mblen_l, _mbstowcs_l, _mbtowc_l};
// @exports _getmbcp _ismbbkana _ismbbkana_l _ismbblead _ismbblead_l _ismbbtrail _ismbbtrail_l _ismbcalnum
// @exports _ismbcalnum_l _ismbcalpha _ismbcalpha_l _ismbcdigit _ismbcdigit_l _ismbcgraph _ismbcgraph_l
// @exports _ismbchira _ismbchira_l _ismbckata _ismbckata_l _ismbcl0 _ismbcl0_l _ismbcl1 _ismbcl1_l _ismbcl2
// @exports _ismbcl2_l _ismbclegal _ismbclegal_l _ismbclower _ismbclower_l _ismbcprint _ismbcprint_l
// @exports _ismbcpunct _ismbcpunct_l _ismbcspace _ismbcspace_l _ismbcsymbol _ismbcsymbol_l _ismbcupper
// @exports _ismbcupper_l _mbbtombc _mbbtombc_l _mbbtype _mbcjistojms _mbcjistojms_l _mbcjmstojis
// @exports _mbcjmstojis_l _mbctohira _mbctohira_l _mbctokata _mbctokata_l _mbctombb _mbctombb_l _setmbcp
pub(crate) use crate::ucrt::locale::{
    _getmbcp, _ismbbkana, _ismbbkana_l, _ismbblead, _ismbblead_l, _ismbbtrail, _ismbbtrail_l,
    _ismbcalnum, _ismbcalnum_l, _ismbcalpha, _ismbcalpha_l, _ismbcdigit, _ismbcdigit_l, _ismbcgraph,
    _ismbcgraph_l, _ismbchira, _ismbchira_l, _ismbckata, _ismbckata_l, _ismbcl0, _ismbcl0_l, _ismbcl1,
    _ismbcl1_l, _ismbcl2, _ismbcl2_l, _ismbclegal, _ismbclegal_l, _ismbclower, _ismbclower_l,
    _ismbcprint, _ismbcprint_l, _ismbcpunct, _ismbcpunct_l, _ismbcspace, _ismbcspace_l, _ismbcsymbol,
    _ismbcsymbol_l, _ismbcupper, _ismbcupper_l, _mbbtombc, _mbbtombc_l, _mbbtype, _mbcjistojms,
    _mbcjistojms_l, _mbcjmstojis, _mbcjmstojis_l, _mbctohira, _mbctohira_l, _mbctokata, _mbctokata_l,
    _mbctombb, _mbctombb_l, _setmbcp,
};
// @exports _mbccpy _mbccpy_l _mbccpy_s _mbccpy_s_l _mbclen _mbclen_l _mbctolower _mbctolower_l _mbctoupper
// @exports _mbctoupper_l _mbscat_s _mbscat_s_l _mbschr _mbschr_l _mbscmp _mbscmp_l _mbscpy_s _mbscpy_s_l
// @exports _mbscspn _mbscspn_l _mbsdec _mbsdec_l _mbsdup _mbsicmp _mbsicmp_l _mbsinc _mbsinc_l _mbslen
// @exports _mbslen_l _mbslwr _mbslwr_l _mbslwr_s _mbslwr_s_l _mbsnbcat _mbsnbcat_l _mbsnbcat_s _mbsnbcat_s_l
// @exports _mbsnbcmp _mbsnbcmp_l _mbsnbcnt _mbsnbcnt_l _mbsnbcpy _mbsnbcpy_l _mbsnbcpy_s _mbsnbcpy_s_l
// @exports _mbsnbicmp _mbsnbicmp_l _mbsnbset _mbsnbset_l _mbsncat _mbsncat_l _mbsnccnt _mbsnccnt_l _mbsncmp
// @exports _mbsncmp_l _mbsncpy _mbsncpy_l _mbsnextc _mbsnextc_l _mbsnicmp _mbsnicmp_l _mbsninc _mbsnlen
// @exports _mbsnlen_l _mbsnset _mbsnset_l _mbspbrk _mbspbrk_l _mbsrchr _mbsrchr_l _mbsrev _mbsrev_l _mbsset
// @exports _mbsset_l _mbsspn _mbsspn_l _mbsspnp _mbsspnp_l _mbstok _mbstok_l _mbstok_s _mbstok_s_l _mbstrlen
// @exports _mbstrlen_l _mbsupr _mbsupr_l _mbsupr_s _mbsupr_s_l
pub(crate) use crate::ucrt::string::{
    _mbccpy, _mbccpy_l, _mbccpy_s, _mbccpy_s_l, _mbclen, _mbclen_l, _mbctolower, _mbctolower_l,
    _mbctoupper, _mbctoupper_l, _mbscat_s, _mbscat_s_l, _mbschr, _mbschr_l, _mbscmp, _mbscmp_l,
    _mbscpy_s, _mbscpy_s_l, _mbscspn, _mbscspn_l, _mbsdec, _mbsdec_l, _strdup as _mbsdup, _mbsicmp,
    _mbsicmp_l, _mbsinc, _mbsinc_l, _mbslen, _mbslen_l, _mbslwr, _mbslwr_l, _mbslwr_s, _mbslwr_s_l,
    _mbsnbcat, _mbsnbcat_l, _mbsnbcat_s, _mbsnbcat_s_l, _mbsnbcmp, _mbsnbcmp_l, _mbsnbcnt, _mbsnbcnt_l,
    _mbsnbcpy, _mbsnbcpy_l, _mbsnbcpy_s, _mbsnbcpy_s_l, _mbsnbicmp, _mbsnbicmp_l, _mbsnbset,
    _mbsnbset_l, _mbsncat, _mbsncat_l, _mbsnccnt, _mbsnccnt_l, _mbsncmp, _mbsncmp_l, _mbsncpy,
    _mbsncpy_l, _mbsnextc, _mbsnextc_l, _mbsnicmp, _mbsnicmp_l, _mbsninc, _mbsnlen, _mbsnlen_l,
    _mbsnset, _mbsnset_l, _mbspbrk, _mbspbrk_l, _mbsrchr, _mbsrchr_l, _mbsrev, _mbsrev_l, _mbsset,
    _mbsset_l, _mbsspn, _mbsspn_l, _mbsspnp, _mbsspnp_l, _mbstok, _mbstok_l, _mbstok_s, _mbstok_s_l,
    _mbstrlen, _mbstrlen_l, _mbsupr, _mbsupr_l, _mbsupr_s, _mbsupr_s_l,
};

// Use the reviewed raw floating-point bridges directly. They retain the
// register positions of mixed Win64 arguments, including ldexp and modf.
// @exports _cabs _chgsign _chgsignf _copysign _copysignf _finite _finitef _fpclass _fpclassf _hypot _hypotf
// @exports _isnan _isnanf _logbf _nextafter _nextafterf acos acosf asin asinf atan2 atan2f ceil ceilf cos
// @exports cosf cosh coshf fabs floor floorf fmod fmodf frexp frexpf ldexp log log10 log10f logf modf modff
// @exports pow powf sin sinf sinh sinhf sqrt sqrtf tan tanf
pub(crate) use crate::ucrt::math::{
    _cabs, _chgsign, _chgsignf, _copysign, _copysignf, _finite, _finitef, _fpclass, _fpclassf, _hypot,
    _hypotf, _isnan, _isnanf, _logbf, _nextafter, _nextafterf, acos, acosf, asin, asinf, atan2, atan2f,
    ceil, ceilf, cos, cosf, cosh, coshf, fabs, floor, floorf, fmod, fmodf, frexp, frexpf, ldexp, log,
    log10, log10f, logf, modf, modff, pow, powf, sin, sinf, sinh, sinhf, sqrt, sqrtf, tan, tanf,
};
// @exports __setusermatherr _j0 _j1 _jn _logb _scalb _scalbf _y0 _y1 _yn atan atanf exp expf tanh tanhf
pub(crate) use math::{
    __setusermatherr, _j0, _j1, _jn, _logb, _scalb, _scalbf, _y0, _y1, _yn, atan, atanf, exp, expf,
    tanh, tanhf,
};

// @exports __unDName _local_unwind
pub(crate) use crate::misc::vcruntime140::{__unDName, _local_unwind};
// Win64 _FPIEEE_RECORD is 112 bytes with the result at +80 across these
// CRT generations. Only the known _except1 software record is actionable.
// @exports _fpieee_flt
pub(crate) use crate::ucrt::math::_fpieee_flt;

// Wine 12.0-rc2 dlls/msvcrt/undname.c declares unsigned short for the
// final pre-140 parameter. Widen the low word to the modern DWORD ABI.
pub unsafe extern "win64" fn __unDNameEx(
    output: *mut u8,
    name: *const u8,
    capacity: i32,
    alloc: usize,
    free: usize,
    get_param: *const c_void,
    flags: u16,
) -> *mut u8 {
    crate::ucrt::undname::__unDNameEx(output, name, capacity, alloc, free, get_param, flags.into())
}

// _c_exit returns immediately. Unlike _cexit it does not run callbacks
// (Wine 12.0-rc2 dlls/msvcrt/exit.c).
// Wine's private atexit(ptr) avoids a MinGW import-library conflict,
// but the PE export names the same callback table as _onexit and _cexit.
// @exports _c_exit _cexit atexit exit
pub(crate) use crate::ucrt::runtime::{_c_exit, _cexit, atexit, exit};
// @exports _setmaxstdio
pub(crate) use compat::_setmaxstdio;
// @exports _getmaxstdio
pub(crate) use crate::ucrt::stdio::_getmaxstdio;

// @exports __pioinfo __badioinfo
pub(crate) use ioinfo::{__pioinfo, __badioinfo};
// @exports _Gettnames _Strftime strftime wcsftime _wcsftime_l
pub(crate) use lctime::{_Gettnames, _Strftime, strftime, wcsftime, _wcsftime_l};
// @exports _filbuf _flsbuf
pub(crate) use crate::misc::crtdll::{crt_filbuf as _filbuf, crt_flsbuf as _flsbuf};

// @exports __pwctype_func _iswalnum_l _iswalpha_l _iswcntrl_l _iswctype_l _iswdigit_l _iswgraph_l _iswlower_l
// @exports _iswprint_l _iswpunct_l _iswspace_l _iswupper_l _iswxdigit_l _pwctype _wctype is_wctype iswalnum
// @exports iswalpha iswcntrl iswctype iswdigit iswgraph iswlower iswprint iswpunct iswspace iswupper
// @exports iswxdigit
pub(crate) use legacy_wctype::msvcrt::{
    __pwctype_func, _iswalnum_l, _iswalpha_l, _iswcntrl_l, _iswctype_l, _iswdigit_l, _iswgraph_l,
    _iswlower_l, _iswprint_l, _iswpunct_l, _iswspace_l, _iswupper_l, _iswxdigit_l, _pwctype, _wctype,
    is_wctype, iswalnum, iswalpha, iswcntrl, iswctype, iswdigit, iswgraph, iswlower, iswprint, iswpunct,
    iswspace, iswupper, iswxdigit,
};

// Wine's x86-64 FH1/FH2 entry points share the FH3 record/dispatcher
// signature. Use the same handler address so the guest unwinder sees it.
// @exports __CxxFrameHandler __CxxFrameHandler2 __CxxFrameHandler3 __C_specific_handler _CxxThrowException
pub(crate) use crate::misc::vcruntime140::{
    __CxxFrameHandler3 as __CxxFrameHandler, __CxxFrameHandler3 as __CxxFrameHandler2,
    __CxxFrameHandler3, __C_specific_handler, _CxxThrowException,
};

// @exports rand_s qsort qsort_s bsearch bsearch_s _lfind _lfind_s _lsearch _msize _expand _aligned_malloc
// @exports _aligned_offset_malloc _aligned_realloc _aligned_offset_realloc _set_error_mode
pub(crate) use utility::{
    rand_s, qsort, qsort_s, bsearch, bsearch_s, _lfind, _lfind_s, _lsearch, _msize, _expand,
    _aligned_malloc, _aligned_offset_malloc, _aligned_realloc, _aligned_offset_realloc, _set_error_mode,
};
// @exports _aligned_free _get_heap_handle _set_sbh_threshold calloc free malloc realloc
pub(crate) use crate::ucrt::heap::{
    _aligned_free, _get_heap_handle, _set_sbh_threshold, calloc, free, malloc, realloc,
};


// Integer conversion, rotation and restartable multibyte operations use
// 32-bit C longs and four-byte mbstate_t on Win64. Floating-point parsing
// and the CRT-specific search validators remain separate above.
// @exports _abs64 _lrotl _lrotr _rotl _rotl64 _rotr _rotr64 _wcstombs_l _wctomb_l abs btowc labs mblen mbrlen
// @exports mbrtowc mbstowcs mbtowc rand srand wcrtomb wcstombs wctob wctomb
pub(crate) use crate::ucrt::convert::{
    _abs64, _lrotl, _lrotr, _rotl, _rotl64, _rotr, _rotr64, _wcstombs_l, _wctomb_l, abs, btowc, labs,
    mblen, mbrlen, mbrtowc, mbstowcs, mbtowc, rand, srand, wcrtomb, wcstombs, wctob, wctomb,
};

// The CRT locale handles are opaque to these calls. The creation paths
// publish generation-specific layouts and share the release function.
// @exports ___lc_codepage_func ___lc_collate_cp_func ___mb_cur_max_func _free_locale _isleadbyte_l
// @exports _wsetlocale localeconv setlocale
pub(crate) use crate::ucrt::locale::{
    ___lc_codepage_func, ___lc_collate_cp_func, ___mb_cur_max_func, _free_locale, _isleadbyte_l,
    _wsetlocale, localeconv, setlocale,
};

// Byte and UTF-16 string routines share size_t widths and 16-bit code
// units. wcstok_s always receives a context slot. Plain wcstok must use
// the two-argument entry below. The Wine _strcmpi alias is _stricmp.
// @exports __isascii __iscsym __iscsymf __pctype_func __strncnt __toascii _isalnum_l _isalpha_l _iscntrl_l
// @exports _isctype _isctype_l _isdigit_l _isgraph_l _islower_l _isprint_l _isspace_l _isupper_l _isxdigit_l
// @exports _memccpy _strdup _strnset _strrev _strset _swab _tolower _tolower_l _toupper _toupper_l
// @exports _towlower_l _towupper_l _wcsdup _wcsnset _wcsrev _wcsset isalnum isalpha iscntrl isdigit isgraph
// @exports islower isprint ispunct isspace isupper iswascii isxdigit strcat strchr strcmp strcpy strcspn
// @exports strlen strncat strncmp strncpy strnlen strpbrk strrchr strspn strstr tolower toupper towlower
// @exports towupper wcscat wcschr wcscmp wcscpy wcscspn wcslen wcsncat wcsncmp wcsncpy wcsnlen wcspbrk
// @exports wcsrchr wcsspn wcsstr
pub(crate) use crate::ucrt::string::{
    __isascii, __iscsym, __iscsymf, __pctype_func, __strncnt, __toascii, _isalnum_l, _isalpha_l,
    _iscntrl_l, _isctype, _isctype_l, _isdigit_l, _isgraph_l, _islower_l, _isprint_l, _isspace_l,
    _isupper_l, _isxdigit_l, _memccpy, _strdup, _strnset, _strrev, _strset, _swab, _tolower, _tolower_l,
    _toupper, _toupper_l, _towlower_l, _towupper_l, _wcsdup, _wcsnset, _wcsrev, _wcsset, isalnum,
    isalpha, iscntrl, isdigit, isgraph, islower, isprint, ispunct, isspace, isupper, iswascii, isxdigit,
    strcat, strchr, strcmp, strcpy, strcspn, strlen, strncat, strncmp, strncpy, strnlen, strpbrk,
    strrchr, strspn, strstr, tolower, toupper, towlower, towupper, wcscat, wcschr, wcscmp, wcscpy,
    wcscspn, wcslen, wcsncat, wcsncmp, wcsncpy, wcsnlen, wcspbrk, wcsrchr, wcsspn, wcsstr,
};

// Filesystem operations take 32-bit mode/attribute fields, pointer-width
// search handles and explicitly sized stat/find records. The unsuffixed
// legacy records have their own bindings below.
// @exports _chdrive _fullpath _getdrive _getdrives _mkdir _putenv _rmdir _splitpath _unlink _wfullpath
// @exports _wmkdir _wremove _wrename _wrmdir _wsplitpath _wunlink remove rename
pub(crate) use crate::ucrt::env::{
    _chdrive, _fullpath, _getdrive, _getdrives, _mkdir, _putenv, _rmdir, _splitpath, _unlink,
    _wfullpath, _wmkdir, _wremove, _wrename, _wrmdir, _wsplitpath, _wunlink, remove, rename,
};

// The errno and DOS error slots, and the narrow and UTF-16 error text
// buffers are per thread and owned by the shared CRT errno backend.
// @exports __doserrno __wcserror _errno _get_doserrno _get_errno _set_doserrno _set_errno _strerror _wcserror
// @exports strerror
pub(crate) use crate::ucrt::errno::{
    __doserrno, __wcserror, _errno, _get_doserrno, _get_errno, _set_doserrno, _set_errno, _strerror,
    _wcserror, strerror,
};

// Use explicit 32/64 time widths. Calendar snapshots and pre-C99
// formatting are separate from these shared conversion entry points.
// @exports _Getdays _Getmonths __daylight __dstbias _time32 _time64 _tzset clock
pub(crate) use crate::ucrt::time::{
    _Getdays, _Getmonths, __daylight, __dstbias, _time32, _time64, _tzset, clock,
};

// The stream implementation provides the legacy 48-byte FILE data and
// 64-bit fpos_t. _open and _sopen consume the optional integer mode in
// the third and fourth Win64 register slots only for _O_CREAT.
// @exports _chsize _chsize_s _close _creat _dup _dup2 _eof _fcloseall _fdopen _fgetchar _fgetwchar
// @exports _filelength _filelengthi64 _fileno _flushall _fputchar _fputwchar _fseeki64 _ftelli64 _futime32
// @exports _futime64 _get_osfhandle _getw _lock_file _locking _lseek _lseeki64 _open _open_osfhandle _pipe
// @exports _popen _putw _read _sopen _tell _telli64 _umask _unlock_file _utime32 _utime64 _wcreat _wfdopen
// @exports _wopen _wpopen _write _wsopen _wutime32 _wutime64 clearerr clearerr_s feof ferror fgetc fgetpos
// @exports fgets fgetwc fgetws fread fseek fsetpos ftell fwrite getc getchar getwc getwchar perror putchar
// @exports putwchar rewind tmpfile ungetc ungetwc
pub(crate) use crate::ucrt::stdio::{
    _chsize, _chsize_s, _close, _creat, _dup, _dup2, _eof, _fcloseall, _fdopen, _fgetchar, _fgetwchar,
    _filelength, _filelengthi64, _fileno, _flushall, _fputchar, _fputwchar, _fseeki64, _ftelli64,
    _futime32, _futime64, _get_osfhandle, _getw, _lock_file, _locking, _lseek, _lseeki64, _open,
    _open_osfhandle, _pipe, _popen, _putw, _read, _sopen, _tell, _telli64, _umask, _unlock_file,
    _utime32, _utime64, _wcreat, _wfdopen, _wopen, _wpopen, _write, _wsopen, _wutime32, _wutime64,
    clearerr, clearerr_s, feof, ferror, fgetc, fgetpos, fgets, fgetwc, fgetws, fread, fseek, fsetpos,
    ftell, fwrite, getc, getchar, getwc, getwchar, perror, putchar, putwchar, rewind, tmpfile, ungetc,
    ungetwc,
};
// @exports _create_locale _get_current_locale
pub(crate) use crate::ucrt::locale::legacy_layout::msvcrt::{_create_locale, _get_current_locale};

// @exports div ldiv
pub(crate) use crate::ucrt::convert::{div, ldiv};
// @exports _isatty
pub(crate) use compat::_isatty;
// @exports _cgets abort
pub(crate) use startup::{_cgets, abort};

// Compatibility accessors for msvcr70, msvcr71, msvcrtd and msvcrt40.
// Wine builds those modules only on i386. Existing Win64 imports use
// pointer-width versions of the real data slots in this provider.
// @exports __p___argc __p___argv __p___wargv __p__acmdln __p__environ __p__pgmptr __p__wcmdln __p__wpgmptr
pub(crate) use crate::ucrt::runtime::{
    __p___argc, __p___argv, __p___wargv, __p__acmdln, __p__environ, __p__pgmptr, __p__wcmdln,
    __p__wpgmptr,
};
// @exports __p__commode __p__fmode
pub(crate) use crate::ucrt::stdio::{__p__commode, __p__fmode};
// @exports __p__daylight __p__dstbias __p__timezone __p__tzname
pub(crate) use crate::ucrt::time::{
    __daylight as __p__daylight, __dstbias as __p__dstbias, __timezone as __p__timezone,
    __tzname as __p__tzname,
};
// @exports __p__mbctype
pub(crate) use crate::ucrt::locale::__p__mbctype;
// @exports __p___initenv __p___winitenv __p__wenviron
pub(crate) use startup::{__p___initenv, __p___winitenv, __p__wenviron};
// @exports __p___mb_cur_max __p__pctype
pub(crate) use locale::{__p___mb_cur_max, __p__pctype};
// @exports __p__iob
pub(crate) use self::__iob_func as __p__iob;

pub unsafe extern "win64" fn __p__pwctype() -> *mut *const u16 {
    _pwctype.cast_mut().cast()
}

// @exports _heapchk _heapmin
pub(crate) use crate::ucrt::heap::{_heapchk, _heapmin};
// @exports _heapset
pub(crate) use crate::misc::crtdll::crt_heapset as _heapset;

// @exports _heapwalk
pub(crate) use utility::_heapwalk;

// @exports gets _getws _putws __wcserror_s _wcserror_s _fsopen _pclose _setmode _sopen_s _wfopen _wfopen_s
// @exports _wfreopen _wfreopen_s _wfsopen _wsopen_s fclose fopen fopen_s fputc fputs fputwc fputws freopen
// @exports freopen_s putc puts putwc setbuf setvbuf strerror_s
pub(crate) use validation::{
    gets, _getws, _putws, __wcserror_s, _wcserror_s, _fsopen, _pclose, _setmode, _sopen_s, _wfopen,
    _wfopen_s, _wfreopen, _wfreopen_s, _wfsopen, _wsopen_s, fclose, fopen, fopen_s, fputc, fputs,
    fputwc, fputws, freopen, freopen_s, putc, puts, putwc, setbuf, setvbuf, strerror_s,
};

// @exports _access _access_s _makepath _makepath_s _searchenv _searchenv_s _splitpath_s _waccess _waccess_s
// @exports _wmakepath _wmakepath_s _wsearchenv _wsearchenv_s _wsplitpath_s
pub(crate) use validation::{
    _access, _access_s, _makepath, _makepath_s, _searchenv, _searchenv_s, _splitpath_s, _waccess,
    _waccess_s, _wmakepath, _wmakepath_s, _wsearchenv, _wsearchenv_s, _wsplitpath_s,
};

// @exports _commit fflush
pub(crate) use validation::{_commit, fflush};

// MinGW-w64 internal.h declares int __cdecl __get_app_type(void).
// This getter reads the state set by the legacy __set_app_type export.
// @exports __get_app_type
pub(crate) use crate::ucrt::runtime::_query_app_type as __get_app_type;

// The VC7.1 compatibility alias historically exposes this Win64 setter.
// _purecall already reads the same process-wide VCRUNTIME handler.
// @exports _set_purecall_handler
pub(crate) use crate::misc::vcruntime140::_set_purecall_handler;

// @exports _mbsncoll _mbsnicoll _mbsstr
pub(crate) use crate::ucrt::mbcs::pre80::{_mbsncoll, _mbsnicoll, _mbsstr};

// @exports _setsystime
pub(crate) use crate::ucrt::time::_setsystime;

// @exports _beep
pub(crate) use crate::ucrt::runtime::_beep;

// @exports _chdir _wchdir
pub(crate) use crate::msvcrt::utility::{_chdir, _wchdir};

// @exports _memicmp _memicmp_l _strcmpi _stricmp _stricmp_l _strlwr _strlwr_l _strlwr_s _strlwr_s_l _strnicmp
// @exports _strnicmp_l _strnset_s _strupr _strupr_l _strupr_s _strupr_s_l _wcsicmp _wcsicmp_l _wcslwr
// @exports _wcslwr_l _wcslwr_s _wcslwr_s_l _wcsnicmp _wcsnicmp_l _wcsnset_s _wcsset_s _wcsupr _wcsupr_l
// @exports _wcsupr_s _wcsupr_s_l memcpy_s memmove_s strcat_s strcpy_s strncat_s strncpy_s strtok strtok_s
// @exports wcscat_s wcscpy_s wcsncat_s wcsncpy_s wcstok_s
pub(crate) use crate::msvcrt::secure::{
    _memicmp, _memicmp_l, _strcmpi, _stricmp, _stricmp_l, _strlwr, _strlwr_l, _strlwr_s, _strlwr_s_l,
    _strnicmp, _strnicmp_l, _strnset_s, _strupr, _strupr_l, _strupr_s, _strupr_s_l, _wcsicmp,
    _wcsicmp_l, _wcslwr, _wcslwr_l, _wcslwr_s, _wcslwr_s_l, _wcsnicmp, _wcsnicmp_l, _wcsnset_s,
    _wcsset_s, _wcsupr, _wcsupr_l, _wcsupr_s, _wcsupr_s_l, memcpy_s, memmove_s, strcat_s, strcpy_s,
    strncat_s, strncpy_s, strtok, strtok_s, wcscat_s, wcscpy_s, wcsncat_s, wcsncpy_s, wcstok_s,
};

// @exports _fstat64 _stat64 _wstat64
pub(crate) use crate::ucrt::env::legacy_stats::{_fstat64, _stat64, _wstat64};

// @exports _ftime32 _ftime32_s _ftime64 _ftime64_s _get_tzname _gmtime32 _gmtime32_s _gmtime64 _gmtime64_s
// @exports _localtime32 _localtime32_s _localtime64 _localtime64_s _strdate _strdate_s _strtime _strtime_s
// @exports _wstrdate _wstrdate_s _wstrtime _wstrtime_s
pub(crate) use crate::msvcrt::calendar::{
    _ftime32, _ftime32_s, _ftime64, _ftime64_s, _get_tzname, _gmtime32, _gmtime32_s, _gmtime64,
    _gmtime64_s, _localtime32, _localtime32_s, _localtime64, _localtime64_s, _strdate, _strdate_s,
    _strtime, _strtime_s, _wstrdate, _wstrdate_s, _wstrtime, _wstrtime_s,
};

// @exports _chmod _findclose _findfirst32 _findfirst64 _findfirst64i32 _findnext32 _findnext64 _findnext64i32
// @exports _getcwd _getdcwd _getdiskfree _wchmod _wfindfirst32 _wfindfirst64 _wfindfirst64i32 _wfindnext64
// @exports _wfindnext64i32 _wgetcwd _wgetdcwd
pub(crate) use crate::ucrt::env::legacy_stats::{
    _chmod, _findclose, _findfirst32, _findfirst64, _findfirst64i32, _findnext32, _findnext64,
    _findnext64i32, _getcwd, _getdcwd, _getdiskfree, _wchmod, _wfindfirst32, _wfindfirst64,
    _wfindfirst64i32, _wfindnext64, _wfindnext64i32, _wgetcwd, _wgetdcwd,
};

// @exports _atoi64 _atoi64_l _atoi_l _atol_l _i64toa _i64toa_s _i64tow _i64tow_s _itoa _itoa_s _itow _itow_s
// @exports _ltoa _ltoa_s _ltow _ltow_s _strtoi64 _strtoi64_l _strtol_l _strtoui64 _strtoui64_l _strtoul_l
// @exports _ui64toa _ui64toa_s _ui64tow _ui64tow_s _ultoa _ultoa_s _ultow _ultow_s _wcstoi64 _wcstoi64_l
// @exports _wcstol_l _wcstoui64 _wcstoui64_l _wcstoul_l _wtoi _wtoi64 _wtoi64_l _wtoi_l _wtol _wtol_l atoi
// @exports atol strtol strtoul wcstol wcstoul
pub(crate) use crate::msvcrt::integer::{
    _atoi64, _atoi64_l, _atoi_l, _atol_l, _i64toa, _i64toa_s, _i64tow, _i64tow_s, _itoa, _itoa_s, _itow,
    _itow_s, _ltoa, _ltoa_s, _ltow, _ltow_s, _strtoi64, _strtoi64_l, _strtol_l, _strtoui64,
    _strtoui64_l, _strtoul_l, _ui64toa, _ui64toa_s, _ui64tow, _ui64tow_s, _ultoa, _ultoa_s, _ultow,
    _ultow_s, _wcstoi64, _wcstoi64_l, _wcstol_l, _wcstoui64, _wcstoui64_l, _wcstoul_l, _wtoi, _wtoi64,
    _wtoi64_l, _wtoi_l, _wtol, _wtol_l, atoi, atol, strtol, strtoul, wcstol, wcstoul,
};

// @exports _mbstowcs_s_l _wcstombs_s_l _wctomb_s_l mbsrtowcs mbsrtowcs_s mbstowcs_s wcrtomb_s wcsrtombs
// @exports wcsrtombs_s wcstombs_s wctomb_s
pub(crate) use crate::msvcrt::multibyte::{
    _mbstowcs_s_l, _wcstombs_s_l, _wctomb_s_l, mbsrtowcs, mbsrtowcs_s, mbstowcs_s, wcrtomb_s, wcsrtombs,
    wcsrtombs_s, wcstombs_s, wctomb_s,
};

// @exports _stricoll _strncoll _strnicoll _wcsicoll _wcsncoll _wcsnicoll strcoll strxfrm wcscoll wcsxfrm
pub(crate) use crate::msvcrt::collate::{
    _stricoll, _strncoll, _strnicoll, _wcsicoll, _wcsncoll, _wcsnicoll, strcoll, strxfrm, wcscoll,
    wcsxfrm,
};

// @exports _ismbslead _ismbslead_l _ismbstrail _ismbstrail_l _mbsbtype _mbsbtype_l _mbscoll _mbscoll_l
// @exports _mbsicoll _mbsicoll_l _mbsnbcoll _mbsnbcoll_l _mbsnbicoll _mbsnbicoll_l _strcoll_l _stricoll_l
// @exports _strncoll_l _strnicoll_l _strxfrm_l _wcscoll_l _wcsicoll_l _wcsncoll_l _wcsnicoll_l _wcsxfrm_l
pub(crate) use crate::msvcrt::collate::{
    _ismbslead, _ismbslead_l, _ismbstrail, _ismbstrail_l, _mbsbtype, _mbsbtype_l, _mbscoll, _mbscoll_l,
    _mbsicoll, _mbsicoll_l, _mbsnbcoll, _mbsnbcoll_l, _mbsnbicoll, _mbsnbicoll_l, _strcoll_l,
    _stricoll_l, _strncoll_l, _strnicoll_l, _strxfrm_l, _wcscoll_l, _wcsicoll_l, _wcsncoll_l,
    _wcsnicoll_l, _wcsxfrm_l,
};

// @exports _difftime32 _difftime64 _mkgmtime32 _mkgmtime64 _mktime32 _mktime64
pub(crate) use crate::msvcrt::calendar::{
    _difftime32, _difftime64, _mkgmtime32, _mkgmtime64, _mktime32, _mktime64,
};

/// `FILE* __iob_func(void)`: the stdin/stdout/stderr array (48-byte stride).
pub unsafe extern "win64" fn __iob_func() -> *mut FILE {
    crate::ucrt::stdio::iob_base()
}

// Guest callbacks are nullable addresses of translated code.
pub unsafe extern "win64" fn _onexit(func: usize) -> usize {
    if func == 0 || atexit(func) != 0 { 0 } else { func }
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
pub use crate::ucrt::env::legacy_stats::{
    _fstat64 as _fstati64, _fstat64i32 as _fstat, _stat64 as _stati64, _stat64i32 as _stat,
    _wstat64 as _wstati64, _wstat64i32 as _wstat,
};
// @exports _findfirst _findnext _findfirsti64 _findnexti64 _wfindfirst _wfindnext _wfindfirsti64 _wfindnexti64
pub use crate::ucrt::env::legacy_stats::{
    _findfirst64 as _findfirsti64, _findfirst64i32 as _findfirst,
    _findnext64 as _findnexti64, _findnext64i32 as _findnext,
    _wfindfirst64 as _wfindfirsti64, _wfindfirst64i32 as _wfindfirst,
    _wfindnext64 as _wfindnexti64, _wfindnext64i32 as _wfindnext,
};
// @exports _utime _wutime _futime
pub use crate::ucrt::stdio::{_futime64 as _futime, _utime64 as _utime, _wutime64 as _wutime};
// @exports time
pub use crate::ucrt::time::_time64 as time;
// @exports _ftime difftime gmtime localtime mktime _mkgmtime
pub use calendar::{
    _difftime64 as difftime, _ftime64 as _ftime, _gmtime64 as gmtime,
    _localtime64 as localtime, _mkgmtime64 as _mkgmtime, _mktime64 as mktime,
};

// Wine 12.0-rc2 dlls/msvcrt/time.c uses a zero-padded day in the
// pre-UCRT family. The calendar validation and TLS storage live in UCRT.
pub unsafe extern "win64" fn asctime(tm: *const Tm) -> *mut u8 {
    crate::ucrt::time::asctime_narrow(tm, TimeCrt::Legacy)
}

pub unsafe extern "win64" fn _wasctime(tm: *const Tm) -> *mut u16 {
    crate::ucrt::time::asctime_wide(tm, TimeCrt::Legacy)
}

pub unsafe extern "win64" fn asctime_s(out: *mut u8, size: usize, tm: *const Tm) -> i32 {
    crate::ucrt::time::asctime_into(out, size, tm, TimeCrt::Legacy, true)
}

pub unsafe extern "win64" fn _wasctime_s(out: *mut u16, size: usize, tm: *const Tm) -> i32 {
    crate::ucrt::time::asctime_into(out, size, tm, TimeCrt::Legacy, true)
}

calendar_exports!(_ctime32, _ctime32_s, i32, u8, _localtime32, asctime, TimeCrt::Legacy);
calendar_exports!(_ctime64, _ctime64_s, i64, u8, _localtime64, asctime, TimeCrt::Legacy);
calendar_exports!(_wctime32, _wctime32_s, i32, u16, _localtime32, _wasctime, TimeCrt::Legacy);
calendar_exports!(_wctime64, _wctime64_s, i64, u16, _localtime64, _wasctime, TimeCrt::Legacy);
// @exports _ctime32 _ctime32_s _ctime64 _ctime64_s _wctime32 _wctime32_s _wctime64 _wctime64_s
// @exports ctime _wctime
pub use self::{_ctime64 as ctime, _wctime64 as _wctime};

// Preserve the legacy formatting flags, Win64 home-space handling and the
// unbounded two-argument form of swprintf used by these DLLs.
// @exports printf fprintf sprintf _snprintf wprintf fwprintf swprintf _snwprintf vprintf vfprintf vsprintf
// @exports _vsnprintf vwprintf vfwprintf vswprintf _vsnwprintf sprintf_s swprintf_s vsprintf_s vswprintf_s
// @exports vsnprintf _swprintf _vswprintf
pub use print::pre80::{
    printf, fprintf, sprintf, _snprintf, wprintf, fwprintf, swprintf, _snwprintf, vprintf, vfprintf,
    vsprintf, _vsnprintf, vwprintf, vfwprintf, vswprintf, _vsnwprintf, sprintf_s, swprintf_s,
    vsprintf_s, vswprintf_s, _vsnprintf as vsnprintf, swprintf as _swprintf, vswprintf as _vswprintf,
};
// @exports scanf fscanf sscanf swscanf scanf_s fscanf_s sscanf_s swscanf_s
pub use scan::pre80::{scanf, fscanf, sscanf, swscanf, scanf_s, fscanf_s, sscanf_s, swscanf_s};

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
    fn legacy_beep_preserves_win32_frequency_validation() {
        use crate::kernel32::process::{GetLastError, SetLastError};
        let beep: unsafe extern "win64" fn(u32, u32) = _beep;
        for dll in [
            "msvcrt.dll", "crtdll.dll", "msvcr80.dll", "msvcr90.dll",
            "msvcr100.dll", "msvcr110.dll", "msvcr120.dll",
        ] {
            assert_eq!(crate::lookup(dll, "_beep"), Some(beep as *const ()));
        }
        // These invalid frequencies are rejected before touching any audio device.
        unsafe {
            let saved = GetLastError();
            for frequency in [36, 32_768] {
                SetLastError(0);
                beep(frequency, 1);
                assert_eq!(GetLastError(), crate::types::err::ERROR_INVALID_PARAMETER);
            }
            SetLastError(saved);
        }
    }

    #[test]
    fn legacy_dlls_accept_ieee_software_filters_and_decline_unrelated_records() {
        type Filter = unsafe extern "win64" fn(u32, *const [usize; 2], usize) -> i32;
        for dll in [
            "msvcrt.dll", "crtdll.dll", "msvcr80.dll", "msvcr90.dll",
            "msvcr100.dll", "msvcr110.dll", "msvcr120.dll",
        ] {
            unsafe {
                let raw = crate::lookup(dll, "_fpieee_flt").unwrap();
                assert_eq!(raw, crate::ucrt::math::_fpieee_flt as *const ());
                let filter: Filter = std::mem::transmute(raw);
                assert_eq!(filter(0xc0000005, ptr::null(), 0), 0);
                assert_eq!(filter(0xc0000090, ptr::null(), 0), 0);
            }
        }
    }

    #[test]
    fn legacy_demangler_takes_the_low_word_of_the_seventh_argument() {
        type Undname = unsafe extern "win64" fn(
            *mut u8, *const u8, i32, usize, usize, *const c_void, u16,
        ) -> *mut u8;
        for dll in ["msvcrt.dll", "msvcr80.dll", "msvcr120.dll"] {
            unsafe {
                let demangle: Undname = std::mem::transmute(crate::lookup(dll, "__unDNameEx").unwrap());
                let mut bytes = [0xacu8; 20];
                let out = bytes.as_mut_ptr().add(1);
                let name = c"?read@Buf@@QEBAHXZ".as_ptr().cast();
                assert_eq!(demangle(out, name, 18, 0, 0, ptr::null(), 0x1000), out);
                assert_eq!(std::ffi::CStr::from_ptr(out.cast()), c"Buf::read");
                assert!(demangle(out, name, -1, 0, 0, ptr::null(), 0x1000).is_null());
                assert_eq!((bytes[0], bytes[19]), (0xac, 0xac));
            }
        }
    }

    #[test]
    fn vc71_compatibility_setter_updates_the_handler_seen_by_purecall() {
        type Set = unsafe extern "win64" fn(usize) -> usize;
        unsafe extern "win64" fn marker() {}
        unsafe {
            let name = "_set_purecall_handler";
            let entry = crate::lookup("msvcr71.dll", name).unwrap();
            let set: Set = std::mem::transmute(entry);
            let callback = marker as *const () as usize;
            let saved = set(callback);
            let seen = crate::ucrt::runtime::_get_purecall_handler();
            let prior = set(saved);
            assert_eq!((seen, prior), (callback, callback));
            assert_eq!(crate::lookup("msvcrt.dll", name), Some(entry));
            assert_eq!(crate::ucrt::runtime::_get_purecall_handler(), saved);
        }
    }

    #[test]
    fn legacy_app_type_queries_read_the_startup_setting() {
        type Get = unsafe extern "win64" fn() -> i32;
        type Set = unsafe extern "win64" fn(i32);
        unsafe {
            for dll in ["msvcrt.dll", "msvcr80.dll", "msvcr90.dll"] {
                let get: Get = std::mem::transmute(crate::lookup(dll, "__get_app_type").unwrap());
                let set: Set = std::mem::transmute(crate::lookup(dll, "__set_app_type").unwrap());
                let previous = get();
                set(1);
                let console = get();
                set(2);
                let gui = get();
                set(previous);
                assert_eq!((console, gui, get()), (1, 2, previous));
            }
        }
    }

    #[test]
    fn atexit_is_an_explicit_pe_export_and_uses_the_shared_exit_table() {
        type Register = unsafe extern "win64" fn(usize) -> i32;
        let register: Register = atexit;
        let direct = EXPORTS.iter().find(|entry| entry.name == "atexit").unwrap();
        assert_eq!(direct.ptr.0, register as *const ());
        assert_eq!(crate::lookup("msvcrt.dll", "atexit"), Some(direct.ptr.0));
        assert_eq!(crate::lookup("ucrtbase.dll", "atexit"), Some(direct.ptr.0));
        assert_eq!(crate::lookup("msvcrt.dll", "_cexit"), Some(_cexit as *const ()));
    }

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
        use crate::ucrt::env::{legacy_stats as old, vc_stats as later};
        type Narrow = unsafe extern "win64" fn(*const u8, *mut u8) -> i32;
        type Wide = unsafe extern "win64" fn(*const u16, *mut u8) -> i32;
        type File = unsafe extern "win64" fn(i32, *mut u8) -> i32;
        for (name, expected) in [
            ("_stat", old::_stat64i32 as Narrow as *const ()),
            ("_stati64", old::_stat64 as Narrow as *const ()),
            ("_wstat", old::_wstat64i32 as Wide as *const ()),
            ("_wstati64", old::_wstat64 as Wide as *const ()),
            ("_fstat", old::_fstat64i32 as File as *const ()),
            ("_fstati64", old::_fstat64 as File as *const ()),
        ] {
            assert_eq!(crate::lookup("msvcrt.dll", name), Some(expected), "{name}");
            if matches!(name, "_stat" | "_fstat") {
                assert_eq!(crate::lookup("crtdll.dll", name), Some(expected), "{name}");
            }
        }
        for dll in ["msvcr80.dll", "msvcr120.dll"] {
            for (name, expected) in [
                ("_stat32", later::_stat32 as Narrow as *const ()),
                ("_wstat32i64", later::_wstat32i64 as Wide as *const ()),
                ("_fstat64i32", later::_fstat64i32 as File as *const ()),
                ("_fstat64", later::_fstat64 as File as *const ()),
            ] {
                assert_eq!(crate::lookup(dll, name), Some(expected), "{dll}!{name}");
            }
        }
        let time64 = crate::lookup("ucrtbase.dll", "_time64").unwrap();
        assert_eq!(crate::lookup("msvcrt.dll", "time"), Some(time64));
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
        // The secure signature always accepts a context, with per-CRT
        // validation callbacks. Only plain wcstok has a two-argument alias.
        type Tokenize = unsafe extern "win64" fn(*mut u16, *const u16, *mut *mut u16) -> *mut u16;
        for (dll, entry) in [
            ("msvcrt.dll", secure::wcstok_s as Tokenize),
            ("msvcr120.dll", secure::vc120::wcstok_s as Tokenize),
            ("ucrtbase.dll", string::wcstok_s as Tokenize),
        ] {
            assert_eq!(crate::lookup(dll, "wcstok_s"), Some(entry as *const ()), "{dll}");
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
