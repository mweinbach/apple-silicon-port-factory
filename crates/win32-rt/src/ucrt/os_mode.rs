//! UCRT OS-mode aliases for the Win64 export directory.
//!
//! Wine 12.0-rc2 dlls/ucrtbase/ucrtbase.spec (Wine contributors,
//! LGPL-2.1-or-later, see THIRD_PARTY_NOTICES.md) supplies the spellings.
//! Each alias shares a registered Win64 entry, including positional
//! floating-point and variadic thunks. The `_o_` prefix alone does not
//! establish an ABI. Omit i386-only entries and unavailable targets.
//!
//! The three existing explicit wrappers stay in runtime and string.
//! In particular, `_o_mbsnbcmp_l` has no identically spelled base name.

// @exports _o__dnorm _o___stdio_common_vsprintf_p _o__timespec64_get
pub(crate) use super::math::_dnorm as _o__dnorm;
pub(crate) use super::printf::__stdio_common_vsprintf_p as _o___stdio_common_vsprintf_p;
// @exports _o__resetstkoflw
pub(crate) use super::runtime::_resetstkoflw as _o__resetstkoflw;
pub(crate) use super::time::_timespec64_get as _o__timespec64_get;

pub(crate) use super::conio::{
    _cgets as _o__cgets, _cgets_s as _o__cgets_s, _cgetws as _o__cgetws, _cgetws_s as _o__cgetws_s,
    _cputws as _o__cputws, _getch_nolock as _o__getch_nolock, _getche as _o__getche,
    _getche_nolock as _o__getche_nolock, _getwch as _o__getwch,
    _getwch_nolock as _o__getwch_nolock, _getwche as _o__getwche,
    _getwche_nolock as _o__getwche_nolock, _putch as _o__putch, _putch_nolock as _o__putch_nolock,
    _putwch as _o__putwch, _putwch_nolock as _o__putwch_nolock, _ungetch as _o__ungetch,
    _ungetch_nolock as _o__ungetch_nolock, _ungetwch as _o__ungetwch,
    _ungetwch_nolock as _o__ungetwch_nolock,
};
pub(crate) use super::convert::{
    _atodbl as _o__atodbl, _atodbl_l as _o__atodbl_l, _atof_l as _o__atof_l, _atoflt as _o__atoflt,
    _atoflt_l as _o__atoflt_l, _atoi64 as _o__atoi64, _atoi64_l as _o__atoi64_l,
    _atoi_l as _o__atoi_l, _atol_l as _o__atol_l, _atoll_l as _o__atoll_l, _i64toa as _o__i64toa,
    _i64toa_s as _o__i64toa_s, _i64tow as _o__i64tow, _i64tow_s as _o__i64tow_s, _itoa as _o__itoa,
    _itoa_s as _o__itoa_s, _itow as _o__itow, _itow_s as _o__itow_s, _lfind as _o__lfind,
    _lfind_s as _o__lfind_s, _lsearch as _o__lsearch, _lsearch_s as _o__lsearch_s,
    _ltoa as _o__ltoa, _ltoa_s as _o__ltoa_s, _ltow as _o__ltow, _ltow_s as _o__ltow_s,
    _mblen_l as _o__mblen_l, _mbstowcs_l as _o__mbstowcs_l, _mbstowcs_s_l as _o__mbstowcs_s_l,
    _mbtowc_l as _o__mbtowc_l, _strtod_l as _o__strtod_l, _strtof_l as _o__strtof_l,
    _strtoi64 as _o__strtoi64, _strtoi64_l as _o__strtoi64_l, _strtol_l as _o__strtol_l,
    _strtold_l as _o__strtold_l, _strtoll_l as _o__strtoll_l, _strtoui64 as _o__strtoui64,
    _strtoui64_l as _o__strtoui64_l, _strtoul_l as _o__strtoul_l, _strtoull_l as _o__strtoull_l,
    _ui64toa as _o__ui64toa, _ui64toa_s as _o__ui64toa_s, _ui64tow as _o__ui64tow,
    _ui64tow_s as _o__ui64tow_s, _ultoa as _o__ultoa, _ultoa_s as _o__ultoa_s, _ultow as _o__ultow,
    _ultow_s as _o__ultow_s, _wcstod_l as _o__wcstod_l, _wcstof_l as _o__wcstof_l,
    _wcstoi64 as _o__wcstoi64, _wcstoi64_l as _o__wcstoi64_l, _wcstol_l as _o__wcstol_l,
    _wcstold_l as _o__wcstold_l, _wcstoll_l as _o__wcstoll_l, _wcstombs_l as _o__wcstombs_l,
    _wcstombs_s_l as _o__wcstombs_s_l, _wcstoui64 as _o__wcstoui64,
    _wcstoui64_l as _o__wcstoui64_l, _wcstoul_l as _o__wcstoul_l, _wcstoull_l as _o__wcstoull_l,
    _wctomb_l as _o__wctomb_l, _wctomb_s_l as _o__wctomb_s_l, _wtof as _o__wtof,
    _wtof_l as _o__wtof_l, _wtoi as _o__wtoi, _wtoi64 as _o__wtoi64, _wtoi64_l as _o__wtoi64_l,
    _wtoi_l as _o__wtoi_l, _wtol as _o__wtol, _wtol_l as _o__wtol_l, _wtoll as _o__wtoll,
    _wtoll_l as _o__wtoll_l, atof as _o_atof, atoi as _o_atoi, atol as _o_atol, atoll as _o_atoll,
    bsearch as _o_bsearch, bsearch_s as _o_bsearch_s, btowc as _o_btowc, mblen as _o_mblen,
    mbrlen as _o_mbrlen, mbrtowc as _o_mbrtowc, mbsrtowcs as _o_mbsrtowcs,
    mbsrtowcs_s as _o_mbsrtowcs_s, mbstowcs as _o_mbstowcs, mbstowcs_s as _o_mbstowcs_s,
    mbtowc as _o_mbtowc, qsort as _o_qsort, qsort_s as _o_qsort_s, rand as _o_rand,
    rand_s as _o_rand_s, srand as _o_srand, strtod as _o_strtod, strtof as _o_strtof,
    strtol as _o_strtol, strtold as _o_strtold, strtoll as _o_strtoll, strtoul as _o_strtoul,
    strtoull as _o_strtoull, wcrtomb as _o_wcrtomb, wcrtomb_s as _o_wcrtomb_s,
    wcsrtombs as _o_wcsrtombs, wcsrtombs_s as _o_wcsrtombs_s, wcstod as _o_wcstod,
    wcstof as _o_wcstof, wcstol as _o_wcstol, wcstold as _o_wcstold, wcstoll as _o_wcstoll,
    wcstombs as _o_wcstombs, wcstombs_s as _o_wcstombs_s, wcstoul as _o_wcstoul,
    wcstoull as _o_wcstoull, wctob as _o_wctob, wctomb as _o_wctomb, wctomb_s as _o_wctomb_s,
};
pub(crate) use super::cvt::{
    _atoldbl as _o__atoldbl, _atoldbl_l as _o__atoldbl_l, _ecvt as _o__ecvt, _ecvt_s as _o__ecvt_s,
    _fcvt as _o__fcvt, _fcvt_s as _o__fcvt_s, _gcvt as _o__gcvt, _gcvt_s as _o__gcvt_s,
};
pub(crate) use super::cxx::{
    __std_exception_copy as _o___std_exception_copy,
    __std_exception_destroy as _o___std_exception_destroy,
    __std_type_info_name as _o___std_type_info_name,
};
pub(crate) use super::env::{
    _access as _o__access, _access_s as _o__access_s, _chdir as _o__chdir, _chdrive as _o__chdrive,
    _chmod as _o__chmod, _dupenv_s as _o__dupenv_s, _findclose as _o__findclose,
    _findfirst32 as _o__findfirst32, _findfirst32i64 as _o__findfirst32i64,
    _findfirst64 as _o__findfirst64, _findfirst64i32 as _o__findfirst64i32,
    _findnext32 as _o__findnext32, _findnext32i64 as _o__findnext32i64,
    _findnext64 as _o__findnext64, _findnext64i32 as _o__findnext64i32, _fstat32 as _o__fstat32,
    _fstat32i64 as _o__fstat32i64, _fstat64 as _o__fstat64, _fstat64i32 as _o__fstat64i32,
    _fullpath as _o__fullpath, _getcwd as _o__getcwd, _getdcwd as _o__getdcwd,
    _getdiskfree as _o__getdiskfree, _getdrive as _o__getdrive, _getdrives as _o__getdrives,
    _makepath as _o__makepath, _makepath_s as _o__makepath_s, _mkdir as _o__mkdir,
    _putenv as _o__putenv, _putenv_s as _o__putenv_s, _rmdir as _o__rmdir,
    _searchenv as _o__searchenv, _searchenv_s as _o__searchenv_s, _splitpath as _o__splitpath,
    _splitpath_s as _o__splitpath_s, _stat32 as _o__stat32, _stat32i64 as _o__stat32i64,
    _stat64 as _o__stat64, _stat64i32 as _o__stat64i32, _unlink as _o__unlink,
    _waccess as _o__waccess, _waccess_s as _o__waccess_s, _wchdir as _o__wchdir,
    _wchmod as _o__wchmod, _wdupenv_s as _o__wdupenv_s, _wfindfirst32 as _o__wfindfirst32,
    _wfindfirst32i64 as _o__wfindfirst32i64, _wfindfirst64 as _o__wfindfirst64,
    _wfindfirst64i32 as _o__wfindfirst64i32, _wfindnext32 as _o__wfindnext32,
    _wfindnext32i64 as _o__wfindnext32i64, _wfindnext64 as _o__wfindnext64,
    _wfindnext64i32 as _o__wfindnext64i32, _wfullpath as _o__wfullpath, _wgetcwd as _o__wgetcwd,
    _wgetdcwd as _o__wgetdcwd, _wgetenv as _o__wgetenv, _wgetenv_s as _o__wgetenv_s,
    _wmakepath as _o__wmakepath, _wmakepath_s as _o__wmakepath_s, _wmkdir as _o__wmkdir,
    _wputenv as _o__wputenv, _wputenv_s as _o__wputenv_s, _wremove as _o__wremove,
    _wrename as _o__wrename, _wrmdir as _o__wrmdir, _wsearchenv as _o__wsearchenv,
    _wsearchenv_s as _o__wsearchenv_s, _wsplitpath as _o__wsplitpath,
    _wsplitpath_s as _o__wsplitpath_s, _wstat32 as _o__wstat32, _wstat32i64 as _o__wstat32i64,
    _wstat64 as _o__wstat64, _wstat64i32 as _o__wstat64i32, _wunlink as _o__wunlink,
    getenv as _o_getenv, getenv_s as _o_getenv_s, remove as _o_remove, rename as _o_rename,
};
pub(crate) use super::errno::{
    __wcserror as _o___wcserror, _errno as _o__errno, _get_doserrno as _o__get_doserrno,
    _get_errno as _o__get_errno, _set_doserrno as _o__set_doserrno, _set_errno as _o__set_errno,
    _strerror as _o__strerror, _strerror_s as _o__strerror_s, _wcserror as _o__wcserror,
    _wcserror_s as _o__wcserror_s, strerror as _o_strerror, strerror_s as _o_strerror_s,
};
pub(crate) use super::heap::{
    _aligned_free as _o__aligned_free, _aligned_malloc as _o__aligned_malloc,
    _aligned_msize as _o__aligned_msize, _aligned_offset_malloc as _o__aligned_offset_malloc,
    _aligned_offset_realloc as _o__aligned_offset_realloc,
    _aligned_offset_recalloc as _o__aligned_offset_recalloc,
    _aligned_realloc as _o__aligned_realloc, _aligned_recalloc as _o__aligned_recalloc,
    _calloc_base as _o__calloc_base, _expand as _o__expand, _free_base as _o__free_base,
    _get_heap_handle as _o__get_heap_handle, _heapchk as _o__heapchk, _heapmin as _o__heapmin,
    _malloc_base as _o__malloc_base, _msize as _o__msize, _realloc_base as _o__realloc_base,
    _recalloc as _o__recalloc, calloc as _o_calloc, free as _o_free, malloc as _o_malloc,
    realloc as _o_realloc,
};
pub(crate) use super::locale::{
    ___lc_codepage_func as _o____lc_codepage_func,
    ___lc_collate_cp_func as _o____lc_collate_cp_func,
    ___lc_locale_name_func as _o____lc_locale_name_func,
    ___mb_cur_max_func as _o____mb_cur_max_func, __p__mbctype as _o___p__mbctype,
    _configthreadlocale as _o__configthreadlocale, _create_locale as _o__create_locale,
    _free_locale as _o__free_locale, _getmbcp as _o__getmbcp, _isleadbyte_l as _o__isleadbyte_l,
    _ismbbkana as _o__ismbbkana, _ismbbkana_l as _o__ismbbkana_l, _ismbblead as _o__ismbblead,
    _ismbblead_l as _o__ismbblead_l, _ismbbtrail as _o__ismbbtrail,
    _ismbbtrail_l as _o__ismbbtrail_l, _ismbcalnum as _o__ismbcalnum,
    _ismbcalnum_l as _o__ismbcalnum_l, _ismbcalpha as _o__ismbcalpha,
    _ismbcalpha_l as _o__ismbcalpha_l, _ismbcdigit as _o__ismbcdigit,
    _ismbcdigit_l as _o__ismbcdigit_l, _ismbcgraph as _o__ismbcgraph,
    _ismbcgraph_l as _o__ismbcgraph_l, _ismbchira as _o__ismbchira,
    _ismbchira_l as _o__ismbchira_l, _ismbckata as _o__ismbckata, _ismbckata_l as _o__ismbckata_l,
    _ismbcl0 as _o__ismbcl0, _ismbcl0_l as _o__ismbcl0_l, _ismbcl1 as _o__ismbcl1,
    _ismbcl1_l as _o__ismbcl1_l, _ismbcl2 as _o__ismbcl2, _ismbcl2_l as _o__ismbcl2_l,
    _ismbclegal as _o__ismbclegal, _ismbclegal_l as _o__ismbclegal_l,
    _ismbclower as _o__ismbclower, _ismbclower_l as _o__ismbclower_l,
    _ismbcprint as _o__ismbcprint, _ismbcprint_l as _o__ismbcprint_l,
    _ismbcpunct as _o__ismbcpunct, _ismbcpunct_l as _o__ismbcpunct_l,
    _ismbcspace as _o__ismbcspace, _ismbcspace_l as _o__ismbcspace_l,
    _ismbcsymbol as _o__ismbcsymbol, _ismbcsymbol_l as _o__ismbcsymbol_l,
    _ismbcupper as _o__ismbcupper, _ismbcupper_l as _o__ismbcupper_l, _ismbslead as _o__ismbslead,
    _ismbslead_l as _o__ismbslead_l, _ismbstrail as _o__ismbstrail,
    _ismbstrail_l as _o__ismbstrail_l, _mbbtombc as _o__mbbtombc, _mbbtombc_l as _o__mbbtombc_l,
    _mbbtype as _o__mbbtype, _mbbtype_l as _o__mbbtype_l, _mbcjistojms as _o__mbcjistojms,
    _mbcjistojms_l as _o__mbcjistojms_l, _mbcjmstojis as _o__mbcjmstojis,
    _mbcjmstojis_l as _o__mbcjmstojis_l, _mbctohira as _o__mbctohira,
    _mbctohira_l as _o__mbctohira_l, _mbctokata as _o__mbctokata, _mbctokata_l as _o__mbctokata_l,
    _mbctombb as _o__mbctombb, _mbctombb_l as _o__mbctombb_l, _mbsbtype as _o__mbsbtype,
    _mbsbtype_l as _o__mbsbtype_l, _mbscoll as _o__mbscoll, _mbscoll_l as _o__mbscoll_l,
    _mbsicoll as _o__mbsicoll, _mbsicoll_l as _o__mbsicoll_l, _mbsnbcoll as _o__mbsnbcoll,
    _mbsnbcoll_l as _o__mbsnbcoll_l, _mbsnbicoll as _o__mbsnbicoll,
    _mbsnbicoll_l as _o__mbsnbicoll_l, _setmbcp as _o__setmbcp, _strcoll_l as _o__strcoll_l,
    _stricoll_l as _o__stricoll_l, _strncoll_l as _o__strncoll_l, _strnicoll_l as _o__strnicoll_l,
    _strxfrm_l as _o__strxfrm_l, _wcreate_locale as _o__wcreate_locale,
    _wcscoll_l as _o__wcscoll_l, _wcsicoll_l as _o__wcsicoll_l, _wcsncoll_l as _o__wcsncoll_l,
    _wcsnicoll_l as _o__wcsnicoll_l, _wcsxfrm_l as _o__wcsxfrm_l, _wsetlocale as _o__wsetlocale,
    is_wctype as _o_is_wctype, isleadbyte as _o_isleadbyte, localeconv as _o_localeconv,
    setlocale as _o_setlocale,
};
pub(crate) use super::math::{
    _cabs as _o__cabs, _d_int as _o__d_int, _dclass as _o__dclass, _dlog as _o__dlog,
    _dpcomp as _o__dpcomp, _dpoly as _o__dpoly, _dscale as _o__dscale, _dsign as _o__dsign,
    _dsin as _o__dsin, _dtest as _o__dtest, _dunscale as _o__dunscale, _except1 as _o__except1,
    _fd_int as _o__fd_int, _fdclass as _o__fdclass, _fdexp as _o__fdexp, _fdlog as _o__fdlog,
    _fdpcomp as _o__fdpcomp, _fdpoly as _o__fdpoly, _fdscale as _o__fdscale, _fdsign as _o__fdsign,
    _fdsin as _o__fdsin, _fpclass as _o__fpclass, _fpclassf as _o__fpclassf, _hypot as _o__hypot,
    _hypotf as _o__hypotf, _j0 as _o__j0, _j1 as _o__j1, _jn as _o__jn, _ld_int as _o__ld_int,
    _ldclass as _o__ldclass, _ldexp as _o__ldexp, _ldlog as _o__ldlog, _ldpcomp as _o__ldpcomp,
    _ldpoly as _o__ldpoly, _ldscale as _o__ldscale, _ldsign as _o__ldsign, _ldsin as _o__ldsin,
    _ldtest as _o__ldtest, _ldunscale as _o__ldunscale, _logb as _o__logb, _logbf as _o__logbf,
    _nextafter as _o__nextafter, _nextafterf as _o__nextafterf, _scalb as _o__scalb,
    _scalbf as _o__scalbf, _y0 as _o__y0, _y1 as _o__y1, _yn as _o__yn, acos as _o_acos,
    acosf as _o_acosf, acosh as _o_acosh, acoshf as _o_acoshf, acoshl as _o_acoshl,
    asin as _o_asin, asinf as _o_asinf, asinh as _o_asinh, asinhf as _o_asinhf,
    asinhl as _o_asinhl, atan as _o_atan, atan2 as _o_atan2, atan2f as _o_atan2f,
    atanf as _o_atanf, atanh as _o_atanh, atanhf as _o_atanhf, atanhl as _o_atanhl,
    cbrt as _o_cbrt, cbrtf as _o_cbrtf, ceil as _o_ceil, ceilf as _o_ceilf, cos as _o_cos,
    cosf as _o_cosf, cosh as _o_cosh, coshf as _o_coshf, erf as _o_erf, erfc as _o_erfc,
    erfcf as _o_erfcf, erfcl as _o_erfcl, erff as _o_erff, erfl as _o_erfl, exp as _o_exp,
    exp2 as _o_exp2, exp2f as _o_exp2f, exp2l as _o_exp2l, expf as _o_expf, fabs as _o_fabs,
    floor as _o_floor, floorf as _o_floorf, fma as _o_fma, fmaf as _o_fmaf, fmal as _o_fmal,
    fmod as _o_fmod, fmodf as _o_fmodf, frexp as _o_frexp, hypot as _o_hypot, ldexp as _o_ldexp,
    lgamma as _o_lgamma, lgammaf as _o_lgammaf, lgammal as _o_lgammal, llrint as _o_llrint,
    llrintf as _o_llrintf, llrintl as _o_llrintl, llround as _o_llround, llroundf as _o_llroundf,
    llroundl as _o_llroundl, log as _o_log, log10 as _o_log10, log10f as _o_log10f,
    log1p as _o_log1p, log1pf as _o_log1pf, log1pl as _o_log1pl, log2 as _o_log2,
    log2f as _o_log2f, log2l as _o_log2l, logb as _o_logb, logbf as _o_logbf, logbl as _o_logbl,
    logf as _o_logf, lrint as _o_lrint, lrintf as _o_lrintf, lrintl as _o_lrintl,
    lround as _o_lround, lroundf as _o_lroundf, lroundl as _o_lroundl, modf as _o_modf,
    modff as _o_modff, nan as _o_nan, nanf as _o_nanf, nanl as _o_nanl, nearbyint as _o_nearbyint,
    nearbyintf as _o_nearbyintf, nearbyintl as _o_nearbyintl, nextafter as _o_nextafter,
    nextafterf as _o_nextafterf, nextafterl as _o_nextafterl, nexttoward as _o_nexttoward,
    nexttowardf as _o_nexttowardf, nexttowardl as _o_nexttowardl, pow as _o_pow, powf as _o_powf,
    remainder as _o_remainder, remainderf as _o_remainderf, remainderl as _o_remainderl,
    remquo as _o_remquo, remquof as _o_remquof, remquol as _o_remquol, rint as _o_rint,
    rintf as _o_rintf, rintl as _o_rintl, round as _o_round, roundf as _o_roundf,
    roundl as _o_roundl, scalbln as _o_scalbln, scalblnf as _o_scalblnf, scalblnl as _o_scalblnl,
    scalbn as _o_scalbn, scalbnf as _o_scalbnf, scalbnl as _o_scalbnl, sin as _o_sin,
    sinf as _o_sinf, sinh as _o_sinh, sinhf as _o_sinhf, sqrt as _o_sqrt, sqrtf as _o_sqrtf,
    tan as _o_tan, tanf as _o_tanf, tanh as _o_tanh, tanhf as _o_tanhf, tgamma as _o_tgamma,
    tgammaf as _o_tgammaf, tgammal as _o_tgammal,
};
pub(crate) use super::mbcs::{
    __p__mbcasemap as _o___p__mbcasemap, _ismbbalnum as _o__ismbbalnum,
    _ismbbalnum_l as _o__ismbbalnum_l, _ismbbalpha as _o__ismbbalpha,
    _ismbbalpha_l as _o__ismbbalpha_l, _ismbbblank as _o__ismbbblank,
    _ismbbblank_l as _o__ismbbblank_l, _ismbbgraph as _o__ismbbgraph,
    _ismbbgraph_l as _o__ismbbgraph_l, _ismbbkalnum as _o__ismbbkalnum,
    _ismbbkalnum_l as _o__ismbbkalnum_l, _ismbbkprint as _o__ismbbkprint,
    _ismbbkprint_l as _o__ismbbkprint_l, _ismbbkpunct as _o__ismbbkpunct,
    _ismbbkpunct_l as _o__ismbbkpunct_l, _ismbbprint as _o__ismbbprint,
    _ismbbprint_l as _o__ismbbprint_l, _ismbbpunct as _o__ismbbpunct,
    _ismbbpunct_l as _o__ismbbpunct_l, _ismbcblank as _o__ismbcblank,
    _ismbcblank_l as _o__ismbcblank_l, _mbsnbset_s as _o__mbsnbset_s,
    _mbsnbset_s_l as _o__mbsnbset_s_l, _mbsncat_s as _o__mbsncat_s,
    _mbsncat_s_l as _o__mbsncat_s_l, _mbsncoll as _o__mbsncoll, _mbsncoll_l as _o__mbsncoll_l,
    _mbsnicoll as _o__mbsnicoll, _mbsnicoll_l as _o__mbsnicoll_l, _mbsninc_l as _o__mbsninc_l,
    _mbsnset_s as _o__mbsnset_s, _mbsnset_s_l as _o__mbsnset_s_l, _mbsset_s as _o__mbsset_s,
    _mbsset_s_l as _o__mbsset_s_l, _mbsstr_l as _o__mbsstr_l, _mbstrnlen as _o__mbstrnlen,
    _mbstrnlen_l as _o__mbstrnlen_l,
};
pub(crate) use super::printf::{
    __conio_common_vcprintf as _o___conio_common_vcprintf,
    __conio_common_vcprintf_p as _o___conio_common_vcprintf_p,
    __conio_common_vcprintf_s as _o___conio_common_vcprintf_s,
    __conio_common_vcwprintf as _o___conio_common_vcwprintf,
    __conio_common_vcwprintf_p as _o___conio_common_vcwprintf_p,
    __conio_common_vcwprintf_s as _o___conio_common_vcwprintf_s,
    __stdio_common_vfprintf as _o___stdio_common_vfprintf,
    __stdio_common_vfprintf_p as _o___stdio_common_vfprintf_p,
    __stdio_common_vfprintf_s as _o___stdio_common_vfprintf_s,
    __stdio_common_vfwprintf as _o___stdio_common_vfwprintf,
    __stdio_common_vfwprintf_p as _o___stdio_common_vfwprintf_p,
    __stdio_common_vfwprintf_s as _o___stdio_common_vfwprintf_s,
    __stdio_common_vsnprintf_s as _o___stdio_common_vsnprintf_s,
    __stdio_common_vsnwprintf_s as _o___stdio_common_vsnwprintf_s,
    __stdio_common_vsprintf as _o___stdio_common_vsprintf,
    __stdio_common_vsprintf_s as _o___stdio_common_vsprintf_s,
    __stdio_common_vswprintf as _o___stdio_common_vswprintf,
    __stdio_common_vswprintf_p as _o___stdio_common_vswprintf_p,
    __stdio_common_vswprintf_s as _o___stdio_common_vswprintf_s,
};
pub(crate) use super::process::{
    _cwait as _o__cwait, _execv as _o__execv, _execve as _o__execve, _execvp as _o__execvp,
    _execvpe as _o__execvpe, _getdllprocaddr as _o__getdllprocaddr, _loaddll as _o__loaddll,
    _seterrormode as _o__seterrormode, _sleep as _o__sleep, _spawnv as _o__spawnv,
    _spawnve as _o__spawnve, _spawnvp as _o__spawnvp, _spawnvpe as _o__spawnvpe,
    _unloaddll as _o__unloaddll, _wexecv as _o__wexecv, _wexecve as _o__wexecve,
    _wexecvp as _o__wexecvp, _wexecvpe as _o__wexecvpe, _wspawnv as _o__wspawnv,
    _wspawnve as _o__wspawnve, _wspawnvp as _o__wspawnvp, _wspawnvpe as _o__wspawnvpe,
    _wsystem as _o__wsystem,
};
pub(crate) use super::runtime::{
    __fpe_flt_rounds as _o___fpe_flt_rounds, __p___argc as _o___p___argc,
    __p___argv as _o___p___argv, __p___wargv as _o___p___wargv, __p__acmdln as _o___p__acmdln,
    __p__environ as _o___p__environ, __p__pgmptr as _o___p__pgmptr, __p__wcmdln as _o___p__wcmdln,
    __p__wenviron as _o___p__wenviron, __p__wpgmptr as _o___p__wpgmptr, _beep as _o__beep,
    _beginthread as _o__beginthread, _beginthreadex as _o__beginthreadex,
    _callnewh as _o__callnewh, _cexit as _o__cexit,
    _configure_narrow_argv as _o__configure_narrow_argv,
    _configure_wide_argv as _o__configure_wide_argv, _controlfp_s as _o__controlfp_s,
    _cputs as _o__cputs, _crt_atexit as _o__crt_atexit, _endthread as _o__endthread,
    _endthreadex as _o__endthreadex, _execute_onexit_table as _o__execute_onexit_table,
    _exit as _o__exit, _get_initial_narrow_environment as _o__get_initial_narrow_environment,
    _get_initial_wide_environment as _o__get_initial_wide_environment,
    _get_invalid_parameter_handler as _o__get_invalid_parameter_handler,
    _get_narrow_winmain_command_line as _o__get_narrow_winmain_command_line,
    _get_pgmptr as _o__get_pgmptr, _get_terminate as _o__get_terminate,
    _get_thread_local_invalid_parameter_handler as _o__get_thread_local_invalid_parameter_handler,
    _get_wide_winmain_command_line as _o__get_wide_winmain_command_line,
    _get_wpgmptr as _o__get_wpgmptr, _getch as _o__getch,
    _initialize_narrow_environment as _o__initialize_narrow_environment,
    _initialize_onexit_table as _o__initialize_onexit_table,
    _initialize_wide_environment as _o__initialize_wide_environment,
    _invalid_parameter_noinfo as _o__invalid_parameter_noinfo,
    _invalid_parameter_noinfo_noreturn as _o__invalid_parameter_noinfo_noreturn,
    _kbhit as _o__kbhit, _register_onexit_function as _o__register_onexit_function,
    _seh_filter_dll as _o__seh_filter_dll, _seh_filter_exe as _o__seh_filter_exe,
    _set_abort_behavior as _o__set_abort_behavior, _set_app_type as _o__set_app_type,
    _set_invalid_parameter_handler as _o__set_invalid_parameter_handler,
    _set_new_handler as _o__set_new_handler, _set_new_mode as _o__set_new_mode,
    _set_thread_local_invalid_parameter_handler as _o__set_thread_local_invalid_parameter_handler,
    abort as _o_abort, exit as _o_exit, raise as _o_raise, set_terminate as _o_set_terminate,
    system as _o_system, terminate as _o_terminate,
};
pub(crate) use super::scanf::{
    __conio_common_vcscanf as _o___conio_common_vcscanf,
    __conio_common_vcwscanf as _o___conio_common_vcwscanf,
    __stdio_common_vfscanf as _o___stdio_common_vfscanf,
    __stdio_common_vfwscanf as _o___stdio_common_vfwscanf,
    __stdio_common_vsscanf as _o___stdio_common_vsscanf,
    __stdio_common_vswscanf as _o___stdio_common_vswscanf,
};
pub(crate) use super::stdio::{
    __acrt_iob_func as _o___acrt_iob_func, __p__commode as _o___p__commode,
    __p__fmode as _o___p__fmode, _chsize as _o__chsize, _chsize_s as _o__chsize_s,
    _close as _o__close, _commit as _o__commit, _creat as _o__creat, _dup as _o__dup,
    _dup2 as _o__dup2, _eof as _o__eof, _fclose_nolock as _o__fclose_nolock,
    _fcloseall as _o__fcloseall, _fdopen as _o__fdopen, _fflush_nolock as _o__fflush_nolock,
    _fgetc_nolock as _o__fgetc_nolock, _fgetchar as _o__fgetchar,
    _fgetwc_nolock as _o__fgetwc_nolock, _fgetwchar as _o__fgetwchar,
    _filelength as _o__filelength, _filelengthi64 as _o__filelengthi64, _fileno as _o__fileno,
    _flushall as _o__flushall, _fputc_nolock as _o__fputc_nolock, _fputchar as _o__fputchar,
    _fputwc_nolock as _o__fputwc_nolock, _fputwchar as _o__fputwchar,
    _fread_nolock as _o__fread_nolock, _fread_nolock_s as _o__fread_nolock_s,
    _fseek_nolock as _o__fseek_nolock, _fseeki64 as _o__fseeki64,
    _fseeki64_nolock as _o__fseeki64_nolock, _fsopen as _o__fsopen,
    _ftell_nolock as _o__ftell_nolock, _ftelli64 as _o__ftelli64,
    _ftelli64_nolock as _o__ftelli64_nolock, _futime32 as _o__futime32, _futime64 as _o__futime64,
    _fwrite_nolock as _o__fwrite_nolock, _get_fmode as _o__get_fmode,
    _get_osfhandle as _o__get_osfhandle,
    _get_stream_buffer_pointers as _o__get_stream_buffer_pointers, _getc_nolock as _o__getc_nolock,
    _getw as _o__getw, _getwc_nolock as _o__getwc_nolock, _getws as _o__getws,
    _getws_s as _o__getws_s, _isatty as _o__isatty, _lock_file as _o__lock_file,
    _locking as _o__locking, _lseek as _o__lseek, _lseeki64 as _o__lseeki64,
    _open_osfhandle as _o__open_osfhandle, _pclose as _o__pclose, _pipe as _o__pipe,
    _popen as _o__popen, _putc_nolock as _o__putc_nolock, _putw as _o__putw,
    _putwc_nolock as _o__putwc_nolock, _putws as _o__putws, _read as _o__read,
    _set_fmode as _o__set_fmode, _setmode as _o__setmode, _sopen as _o__sopen,
    _sopen_dispatch as _o__sopen_dispatch, _sopen_s as _o__sopen_s, _tell as _o__tell,
    _telli64 as _o__telli64, _umask as _o__umask, _umask_s as _o__umask_s,
    _ungetc_nolock as _o__ungetc_nolock, _ungetwc_nolock as _o__ungetwc_nolock,
    _unlock_file as _o__unlock_file, _utime32 as _o__utime32, _utime64 as _o__utime64,
    _wcreat as _o__wcreat, _wfdopen as _o__wfdopen, _wfopen as _o__wfopen,
    _wfopen_s as _o__wfopen_s, _wfreopen as _o__wfreopen, _wfreopen_s as _o__wfreopen_s,
    _wfsopen as _o__wfsopen, _wperror as _o__wperror, _wpopen as _o__wpopen, _write as _o__write,
    _wsopen_dispatch as _o__wsopen_dispatch, _wsopen_s as _o__wsopen_s, _wutime32 as _o__wutime32,
    _wutime64 as _o__wutime64, clearerr as _o_clearerr, clearerr_s as _o_clearerr_s,
    fclose as _o_fclose, feof as _o_feof, ferror as _o_ferror, fflush as _o_fflush,
    fgetc as _o_fgetc, fgetpos as _o_fgetpos, fgets as _o_fgets, fgetwc as _o_fgetwc,
    fgetws as _o_fgetws, fopen as _o_fopen, fopen_s as _o_fopen_s, fputc as _o_fputc,
    fputs as _o_fputs, fputwc as _o_fputwc, fputws as _o_fputws, fread as _o_fread,
    fread_s as _o_fread_s, freopen as _o_freopen, freopen_s as _o_freopen_s, fseek as _o_fseek,
    fsetpos as _o_fsetpos, ftell as _o_ftell, fwrite as _o_fwrite, getc as _o_getc,
    getchar as _o_getchar, gets as _o_gets, gets_s as _o_gets_s, getwc as _o_getwc,
    getwchar as _o_getwchar, putc as _o_putc, putchar as _o_putchar, puts as _o_puts,
    putwc as _o_putwc, putwchar as _o_putwchar, rewind as _o_rewind, setbuf as _o_setbuf,
    setvbuf as _o_setvbuf, tmpfile_s as _o_tmpfile_s, ungetc as _o_ungetc, ungetwc as _o_ungetwc,
};
pub(crate) use super::string::{
    __pctype_func as _o___pctype_func, __pwctype_func as _o___pwctype_func,
    _isctype as _o__isctype, _isctype_l as _o__isctype_l, _iswctype_l as _o__iswctype_l,
    _mbccpy as _o__mbccpy, _mbccpy_l as _o__mbccpy_l, _mbccpy_s as _o__mbccpy_s,
    _mbccpy_s_l as _o__mbccpy_s_l, _mbclen as _o__mbclen, _mbclen_l as _o__mbclen_l,
    _mbctolower as _o__mbctolower, _mbctolower_l as _o__mbctolower_l,
    _mbctoupper as _o__mbctoupper, _mbctoupper_l as _o__mbctoupper_l, _mbscat_s as _o__mbscat_s,
    _mbscat_s_l as _o__mbscat_s_l, _mbschr as _o__mbschr, _mbschr_l as _o__mbschr_l,
    _mbscmp as _o__mbscmp, _mbscmp_l as _o__mbscmp_l, _mbscpy_s as _o__mbscpy_s,
    _mbscpy_s_l as _o__mbscpy_s_l, _mbscspn as _o__mbscspn, _mbscspn_l as _o__mbscspn_l,
    _mbsdec as _o__mbsdec, _mbsdec_l as _o__mbsdec_l, _mbsicmp as _o__mbsicmp,
    _mbsicmp_l as _o__mbsicmp_l, _mbsinc as _o__mbsinc, _mbsinc_l as _o__mbsinc_l,
    _mbslen as _o__mbslen, _mbslen_l as _o__mbslen_l, _mbslwr as _o__mbslwr,
    _mbslwr_l as _o__mbslwr_l, _mbslwr_s as _o__mbslwr_s, _mbslwr_s_l as _o__mbslwr_s_l,
    _mbsnbcat as _o__mbsnbcat, _mbsnbcat_l as _o__mbsnbcat_l, _mbsnbcat_s as _o__mbsnbcat_s,
    _mbsnbcat_s_l as _o__mbsnbcat_s_l, _mbsnbcmp as _o__mbsnbcmp, _mbsnbcnt as _o__mbsnbcnt,
    _mbsnbcnt_l as _o__mbsnbcnt_l, _mbsnbcpy as _o__mbsnbcpy, _mbsnbcpy_l as _o__mbsnbcpy_l,
    _mbsnbcpy_s as _o__mbsnbcpy_s, _mbsnbcpy_s_l as _o__mbsnbcpy_s_l, _mbsnbicmp as _o__mbsnbicmp,
    _mbsnbicmp_l as _o__mbsnbicmp_l, _mbsnbset as _o__mbsnbset, _mbsnbset_l as _o__mbsnbset_l,
    _mbsncat as _o__mbsncat, _mbsncat_l as _o__mbsncat_l, _mbsnccnt as _o__mbsnccnt,
    _mbsnccnt_l as _o__mbsnccnt_l, _mbsncmp as _o__mbsncmp, _mbsncmp_l as _o__mbsncmp_l,
    _mbsncpy as _o__mbsncpy, _mbsncpy_l as _o__mbsncpy_l, _mbsncpy_s as _o__mbsncpy_s,
    _mbsncpy_s_l as _o__mbsncpy_s_l, _mbsnextc as _o__mbsnextc, _mbsnextc_l as _o__mbsnextc_l,
    _mbsnicmp as _o__mbsnicmp, _mbsnicmp_l as _o__mbsnicmp_l, _mbsninc as _o__mbsninc,
    _mbsnlen as _o__mbsnlen, _mbsnlen_l as _o__mbsnlen_l, _mbsnset as _o__mbsnset,
    _mbsnset_l as _o__mbsnset_l, _mbspbrk as _o__mbspbrk, _mbspbrk_l as _o__mbspbrk_l,
    _mbsrchr as _o__mbsrchr, _mbsrchr_l as _o__mbsrchr_l, _mbsrev as _o__mbsrev,
    _mbsrev_l as _o__mbsrev_l, _mbsset as _o__mbsset, _mbsset_l as _o__mbsset_l,
    _mbsspn as _o__mbsspn, _mbsspn_l as _o__mbsspn_l, _mbsspnp as _o__mbsspnp,
    _mbsspnp_l as _o__mbsspnp_l, _mbsstr as _o__mbsstr, _mbstok as _o__mbstok,
    _mbstok_l as _o__mbstok_l, _mbstok_s as _o__mbstok_s, _mbstok_s_l as _o__mbstok_s_l,
    _mbstrlen as _o__mbstrlen, _mbstrlen_l as _o__mbstrlen_l, _mbsupr as _o__mbsupr,
    _mbsupr_l as _o__mbsupr_l, _mbsupr_s as _o__mbsupr_s, _mbsupr_s_l as _o__mbsupr_s_l,
    _memicmp as _o__memicmp, _memicmp_l as _o__memicmp_l, _strdup as _o__strdup,
    _stricmp as _o__stricmp, _stricmp_l as _o__stricmp_l, _stricoll as _o__stricoll,
    _strlwr as _o__strlwr, _strlwr_l as _o__strlwr_l, _strlwr_s as _o__strlwr_s,
    _strlwr_s_l as _o__strlwr_s_l, _strncoll as _o__strncoll, _strnicmp as _o__strnicmp,
    _strnicmp_l as _o__strnicmp_l, _strnicoll as _o__strnicoll, _strnset_s as _o__strnset_s,
    _strset_s as _o__strset_s, _strupr as _o__strupr, _strupr_l as _o__strupr_l,
    _strupr_s as _o__strupr_s, _strupr_s_l as _o__strupr_s_l, _swab as _o__swab,
    _tolower as _o__tolower, _tolower_l as _o__tolower_l, _toupper as _o__toupper,
    _toupper_l as _o__toupper_l, _towlower_l as _o__towlower_l, _towupper_l as _o__towupper_l,
    _wcsdup as _o__wcsdup, _wcsicmp as _o__wcsicmp, _wcsicmp_l as _o__wcsicmp_l,
    _wcsicoll as _o__wcsicoll, _wcslwr as _o__wcslwr, _wcslwr_l as _o__wcslwr_l,
    _wcslwr_s as _o__wcslwr_s, _wcslwr_s_l as _o__wcslwr_s_l, _wcsncoll as _o__wcsncoll,
    _wcsnicmp as _o__wcsnicmp, _wcsnicmp_l as _o__wcsnicmp_l, _wcsnicoll as _o__wcsnicoll,
    _wcsnset as _o__wcsnset, _wcsnset_s as _o__wcsnset_s, _wcsset as _o__wcsset,
    _wcsset_s as _o__wcsset_s, _wcsupr as _o__wcsupr, _wcsupr_l as _o__wcsupr_l,
    _wcsupr_s as _o__wcsupr_s, _wcsupr_s_l as _o__wcsupr_s_l, isalnum as _o_isalnum,
    isalpha as _o_isalpha, isblank as _o_isblank, iscntrl as _o_iscntrl, isdigit as _o_isdigit,
    isgraph as _o_isgraph, islower as _o_islower, isprint as _o_isprint, ispunct as _o_ispunct,
    isspace as _o_isspace, isupper as _o_isupper, iswalnum as _o_iswalnum, iswalpha as _o_iswalpha,
    iswascii as _o_iswascii, iswblank as _o_iswblank, iswcntrl as _o_iswcntrl,
    iswctype as _o_iswctype, iswdigit as _o_iswdigit, iswgraph as _o_iswgraph,
    iswlower as _o_iswlower, iswprint as _o_iswprint, iswpunct as _o_iswpunct,
    iswspace as _o_iswspace, iswupper as _o_iswupper, iswxdigit as _o_iswxdigit,
    isxdigit as _o_isxdigit, memcpy_s as _o_memcpy_s, memset as _o_memset, strcat_s as _o_strcat_s,
    strcoll as _o_strcoll, strcpy_s as _o_strcpy_s, strncat_s as _o_strncat_s,
    strncpy_s as _o_strncpy_s, strtok as _o_strtok, strtok_s as _o_strtok_s, tolower as _o_tolower,
    toupper as _o_toupper, towlower as _o_towlower, towupper as _o_towupper,
    wcscat_s as _o_wcscat_s, wcscoll as _o_wcscoll, wcscpy as _o_wcscpy, wcscpy_s as _o_wcscpy_s,
    wcsncat_s as _o_wcsncat_s, wcsncpy_s as _o_wcsncpy_s, wcstok as _o_wcstok,
    wcstok_s as _o_wcstok_s, wmemcpy_s as _o_wmemcpy_s, wmemmove_s as _o_wmemmove_s,
};
pub(crate) use super::temp::{
    _mktemp as _o__mktemp, _mktemp_s as _o__mktemp_s, _rmtmp as _o__rmtmp, _wmktemp as _o__wmktemp,
    _wmktemp_s as _o__wmktemp_s, _wtmpnam_s as _o__wtmpnam_s, tmpnam_s as _o_tmpnam_s,
};
pub(crate) use super::time::{
    _Getdays as _o__Getdays, _Getmonths as _o__Getmonths, _Gettnames as _o__Gettnames,
    _Strftime as _o__Strftime, _W_Getdays as _o__W_Getdays, _W_Getmonths as _o__W_Getmonths,
    _W_Gettnames as _o__W_Gettnames, _Wcsftime as _o__Wcsftime, __daylight as _o___daylight,
    __dstbias as _o___dstbias, __timezone as _o___timezone, __tzname as _o___tzname,
    _ctime32_s as _o__ctime32_s, _ctime64_s as _o__ctime64_s, _difftime32 as _o__difftime32,
    _difftime64 as _o__difftime64, _ftime32 as _o__ftime32, _ftime32_s as _o__ftime32_s,
    _ftime64 as _o__ftime64, _ftime64_s as _o__ftime64_s, _get_daylight as _o__get_daylight,
    _get_dstbias as _o__get_dstbias, _get_timezone as _o__get_timezone,
    _get_tzname as _o__get_tzname, _getsystime as _o__getsystime, _gmtime32 as _o__gmtime32,
    _gmtime32_s as _o__gmtime32_s, _gmtime64 as _o__gmtime64, _gmtime64_s as _o__gmtime64_s,
    _localtime32 as _o__localtime32, _localtime32_s as _o__localtime32_s,
    _localtime64 as _o__localtime64, _localtime64_s as _o__localtime64_s,
    _mkgmtime32 as _o__mkgmtime32, _mkgmtime64 as _o__mkgmtime64, _mktime32 as _o__mktime32,
    _mktime64 as _o__mktime64, _setsystime as _o__setsystime, _strdate as _o__strdate,
    _strdate_s as _o__strdate_s, _strftime_l as _o__strftime_l, _strtime as _o__strtime,
    _strtime_s as _o__strtime_s, _timespec32_get as _o__timespec32_get, _tzset as _o__tzset,
    _wasctime as _o__wasctime, _wasctime_s as _o__wasctime_s, _wcsftime_l as _o__wcsftime_l,
    _wctime32 as _o__wctime32, _wctime32_s as _o__wctime32_s, _wctime64 as _o__wctime64,
    _wctime64_s as _o__wctime64_s, _wstrdate as _o__wstrdate, _wstrdate_s as _o__wstrdate_s,
    _wstrtime as _o__wstrtime, _wstrtime_s as _o__wstrtime_s, asctime as _o_asctime,
    asctime_s as _o_asctime_s, strftime as _o_strftime, wcsftime as _o_wcsftime,
};
pub(crate) use super::uchar::{mbrtoc16 as _o_mbrtoc16, mbrtoc32 as _o_mbrtoc32};

// @exports _o__Getdays _o__Getmonths _o__Gettnames _o__Strftime _o__W_Getdays _o__W_Getmonths
// @exports _o__W_Gettnames _o__Wcsftime _o____lc_codepage_func _o____lc_collate_cp_func
// @exports _o____lc_locale_name_func _o____mb_cur_max_func _o___acrt_iob_func _o___conio_common_vcprintf
// @exports _o___conio_common_vcprintf_p _o___conio_common_vcprintf_s _o___conio_common_vcscanf
// @exports _o___conio_common_vcwprintf _o___conio_common_vcwprintf_p _o___conio_common_vcwprintf_s
// @exports _o___conio_common_vcwscanf _o___daylight _o___dstbias _o___fpe_flt_rounds _o___p___argc
// @exports _o___p___argv _o___p___wargv _o___p__acmdln _o___p__commode _o___p__environ _o___p__fmode
// @exports _o___p__mbcasemap _o___p__mbctype _o___p__pgmptr _o___p__wcmdln _o___p__wenviron
// @exports _o___p__wpgmptr _o___pctype_func _o___pwctype_func _o___std_exception_copy
// @exports _o___std_exception_destroy _o___std_type_info_name _o___stdio_common_vfprintf
// @exports _o___stdio_common_vfprintf_p _o___stdio_common_vfprintf_s _o___stdio_common_vfscanf
// @exports _o___stdio_common_vfwprintf _o___stdio_common_vfwprintf_p _o___stdio_common_vfwprintf_s
// @exports _o___stdio_common_vfwscanf _o___stdio_common_vsnprintf_s _o___stdio_common_vsnwprintf_s
// @exports _o___stdio_common_vsprintf _o___stdio_common_vsprintf_s _o___stdio_common_vsscanf
// @exports _o___stdio_common_vswprintf _o___stdio_common_vswprintf_p _o___stdio_common_vswprintf_s
// @exports _o___stdio_common_vswscanf _o___timezone _o___tzname _o___wcserror _o__access _o__access_s
// @exports _o__aligned_free _o__aligned_malloc _o__aligned_msize _o__aligned_offset_malloc
// @exports _o__aligned_offset_realloc _o__aligned_offset_recalloc _o__aligned_realloc
// @exports _o__aligned_recalloc _o__atodbl _o__atodbl_l _o__atof_l _o__atoflt _o__atoflt_l _o__atoi64
// @exports _o__atoi64_l _o__atoi_l _o__atol_l _o__atoldbl _o__atoldbl_l _o__atoll_l _o__beep
// @exports _o__beginthread _o__beginthreadex _o__cabs _o__callnewh _o__calloc_base _o__cexit _o__cgets
// @exports _o__cgets_s _o__cgetws _o__cgetws_s _o__chdir _o__chdrive _o__chmod _o__chsize _o__chsize_s
// @exports _o__close _o__commit _o__configthreadlocale _o__configure_narrow_argv _o__configure_wide_argv
// @exports _o__controlfp_s _o__cputs _o__cputws _o__creat _o__create_locale _o__crt_atexit _o__ctime32_s
// @exports _o__ctime64_s _o__cwait _o__d_int _o__dclass _o__difftime32 _o__difftime64 _o__dlog _o__dpcomp
// @exports _o__dpoly _o__dscale _o__dsign _o__dsin _o__dtest _o__dunscale _o__dup _o__dup2 _o__dupenv_s
// @exports _o__ecvt _o__ecvt_s _o__endthread _o__endthreadex _o__eof _o__errno _o__except1
// @exports _o__execute_onexit_table _o__execv _o__execve _o__execvp _o__execvpe _o__exit _o__expand
// @exports _o__fclose_nolock _o__fcloseall _o__fcvt _o__fcvt_s _o__fd_int _o__fdclass _o__fdexp _o__fdlog
// @exports _o__fdopen _o__fdpcomp _o__fdpoly _o__fdscale _o__fdsign _o__fdsin _o__fflush_nolock
// @exports _o__fgetc_nolock _o__fgetchar _o__fgetwc_nolock _o__fgetwchar _o__filelength _o__filelengthi64
// @exports _o__fileno _o__findclose _o__findfirst32 _o__findfirst32i64 _o__findfirst64 _o__findfirst64i32
// @exports _o__findnext32 _o__findnext32i64 _o__findnext64 _o__findnext64i32 _o__flushall _o__fpclass
// @exports _o__fpclassf _o__fputc_nolock _o__fputchar _o__fputwc_nolock _o__fputwchar _o__fread_nolock
// @exports _o__fread_nolock_s _o__free_base _o__free_locale _o__fseek_nolock _o__fseeki64
// @exports _o__fseeki64_nolock _o__fsopen _o__fstat32 _o__fstat32i64 _o__fstat64 _o__fstat64i32
// @exports _o__ftell_nolock _o__ftelli64 _o__ftelli64_nolock _o__ftime32 _o__ftime32_s _o__ftime64
// @exports _o__ftime64_s _o__fullpath _o__futime32 _o__futime64 _o__fwrite_nolock _o__gcvt _o__gcvt_s
// @exports _o__get_daylight _o__get_doserrno _o__get_dstbias _o__get_errno _o__get_fmode
// @exports _o__get_heap_handle _o__get_initial_narrow_environment _o__get_initial_wide_environment
// @exports _o__get_invalid_parameter_handler _o__get_narrow_winmain_command_line _o__get_osfhandle
// @exports _o__get_pgmptr _o__get_stream_buffer_pointers _o__get_terminate
// @exports _o__get_thread_local_invalid_parameter_handler _o__get_timezone _o__get_tzname
// @exports _o__get_wide_winmain_command_line _o__get_wpgmptr _o__getc_nolock _o__getch _o__getch_nolock
// @exports _o__getche _o__getche_nolock _o__getcwd _o__getdcwd _o__getdiskfree _o__getdllprocaddr
// @exports _o__getdrive _o__getdrives _o__getmbcp _o__getsystime _o__getw _o__getwc_nolock _o__getwch
// @exports _o__getwch_nolock _o__getwche _o__getwche_nolock _o__getws _o__getws_s _o__gmtime32
// @exports _o__gmtime32_s _o__gmtime64 _o__gmtime64_s _o__heapchk _o__heapmin _o__hypot _o__hypotf
// @exports _o__i64toa _o__i64toa_s _o__i64tow _o__i64tow_s _o__initialize_narrow_environment
// @exports _o__initialize_onexit_table _o__initialize_wide_environment _o__invalid_parameter_noinfo
// @exports _o__invalid_parameter_noinfo_noreturn _o__isatty _o__isctype _o__isctype_l _o__isleadbyte_l
// @exports _o__ismbbalnum _o__ismbbalnum_l _o__ismbbalpha _o__ismbbalpha_l _o__ismbbblank
// @exports _o__ismbbblank_l _o__ismbbgraph _o__ismbbgraph_l _o__ismbbkalnum _o__ismbbkalnum_l
// @exports _o__ismbbkana _o__ismbbkana_l _o__ismbbkprint _o__ismbbkprint_l _o__ismbbkpunct
// @exports _o__ismbbkpunct_l _o__ismbblead _o__ismbblead_l _o__ismbbprint _o__ismbbprint_l _o__ismbbpunct
// @exports _o__ismbbpunct_l _o__ismbbtrail _o__ismbbtrail_l _o__ismbcalnum _o__ismbcalnum_l
// @exports _o__ismbcalpha _o__ismbcalpha_l _o__ismbcblank _o__ismbcblank_l _o__ismbcdigit
// @exports _o__ismbcdigit_l _o__ismbcgraph _o__ismbcgraph_l _o__ismbchira _o__ismbchira_l _o__ismbckata
// @exports _o__ismbckata_l _o__ismbcl0 _o__ismbcl0_l _o__ismbcl1 _o__ismbcl1_l _o__ismbcl2 _o__ismbcl2_l
// @exports _o__ismbclegal _o__ismbclegal_l _o__ismbclower _o__ismbclower_l _o__ismbcprint
// @exports _o__ismbcprint_l _o__ismbcpunct _o__ismbcpunct_l _o__ismbcspace _o__ismbcspace_l
// @exports _o__ismbcsymbol _o__ismbcsymbol_l _o__ismbcupper _o__ismbcupper_l _o__ismbslead
// @exports _o__ismbslead_l _o__ismbstrail _o__ismbstrail_l _o__iswctype_l _o__itoa _o__itoa_s _o__itow
// @exports _o__itow_s _o__j0 _o__j1 _o__jn _o__kbhit _o__ld_int _o__ldclass _o__ldexp _o__ldlog
// @exports _o__ldpcomp _o__ldpoly _o__ldscale _o__ldsign _o__ldsin _o__ldtest _o__ldunscale _o__lfind
// @exports _o__lfind_s _o__loaddll _o__localtime32 _o__localtime32_s _o__localtime64 _o__localtime64_s
// @exports _o__lock_file _o__locking _o__logb _o__logbf _o__lsearch _o__lsearch_s _o__lseek _o__lseeki64
// @exports _o__ltoa _o__ltoa_s _o__ltow _o__ltow_s _o__makepath _o__makepath_s _o__malloc_base
// @exports _o__mbbtombc _o__mbbtombc_l _o__mbbtype _o__mbbtype_l _o__mbccpy _o__mbccpy_l _o__mbccpy_s
// @exports _o__mbccpy_s_l _o__mbcjistojms _o__mbcjistojms_l _o__mbcjmstojis _o__mbcjmstojis_l _o__mbclen
// @exports _o__mbclen_l _o__mbctohira _o__mbctohira_l _o__mbctokata _o__mbctokata_l _o__mbctolower
// @exports _o__mbctolower_l _o__mbctombb _o__mbctombb_l _o__mbctoupper _o__mbctoupper_l _o__mblen_l
// @exports _o__mbsbtype _o__mbsbtype_l _o__mbscat_s _o__mbscat_s_l _o__mbschr _o__mbschr_l _o__mbscmp
// @exports _o__mbscmp_l _o__mbscoll _o__mbscoll_l _o__mbscpy_s _o__mbscpy_s_l _o__mbscspn _o__mbscspn_l
// @exports _o__mbsdec _o__mbsdec_l _o__mbsicmp _o__mbsicmp_l _o__mbsicoll _o__mbsicoll_l _o__mbsinc
// @exports _o__mbsinc_l _o__mbslen _o__mbslen_l _o__mbslwr _o__mbslwr_l _o__mbslwr_s _o__mbslwr_s_l
// @exports _o__mbsnbcat _o__mbsnbcat_l _o__mbsnbcat_s _o__mbsnbcat_s_l _o__mbsnbcmp _o__mbsnbcnt
// @exports _o__mbsnbcnt_l _o__mbsnbcoll _o__mbsnbcoll_l _o__mbsnbcpy _o__mbsnbcpy_l _o__mbsnbcpy_s
// @exports _o__mbsnbcpy_s_l _o__mbsnbicmp _o__mbsnbicmp_l _o__mbsnbicoll _o__mbsnbicoll_l _o__mbsnbset
// @exports _o__mbsnbset_l _o__mbsnbset_s _o__mbsnbset_s_l _o__mbsncat _o__mbsncat_l _o__mbsncat_s
// @exports _o__mbsncat_s_l _o__mbsnccnt _o__mbsnccnt_l _o__mbsncmp _o__mbsncmp_l _o__mbsncoll
// @exports _o__mbsncoll_l _o__mbsncpy _o__mbsncpy_l _o__mbsncpy_s _o__mbsncpy_s_l _o__mbsnextc
// @exports _o__mbsnextc_l _o__mbsnicmp _o__mbsnicmp_l _o__mbsnicoll _o__mbsnicoll_l _o__mbsninc
// @exports _o__mbsninc_l _o__mbsnlen _o__mbsnlen_l _o__mbsnset _o__mbsnset_l _o__mbsnset_s
// @exports _o__mbsnset_s_l _o__mbspbrk _o__mbspbrk_l _o__mbsrchr _o__mbsrchr_l _o__mbsrev _o__mbsrev_l
// @exports _o__mbsset _o__mbsset_l _o__mbsset_s _o__mbsset_s_l _o__mbsspn _o__mbsspn_l _o__mbsspnp
// @exports _o__mbsspnp_l _o__mbsstr _o__mbsstr_l _o__mbstok _o__mbstok_l _o__mbstok_s _o__mbstok_s_l
// @exports _o__mbstowcs_l _o__mbstowcs_s_l _o__mbstrlen _o__mbstrlen_l _o__mbstrnlen _o__mbstrnlen_l
// @exports _o__mbsupr _o__mbsupr_l _o__mbsupr_s _o__mbsupr_s_l _o__mbtowc_l _o__memicmp _o__memicmp_l
// @exports _o__mkdir _o__mkgmtime32 _o__mkgmtime64 _o__mktemp _o__mktemp_s _o__mktime32 _o__mktime64
// @exports _o__msize _o__nextafter _o__nextafterf _o__open_osfhandle _o__pclose _o__pipe _o__popen
// @exports _o__putc_nolock _o__putch _o__putch_nolock _o__putenv _o__putenv_s _o__putw _o__putwc_nolock
// @exports _o__putwch _o__putwch_nolock _o__putws _o__read _o__realloc_base _o__recalloc
// @exports _o__register_onexit_function _o__rmdir _o__rmtmp _o__scalb _o__scalbf _o__searchenv
// @exports _o__searchenv_s _o__seh_filter_dll _o__seh_filter_exe _o__set_abort_behavior _o__set_app_type
// @exports _o__set_doserrno _o__set_errno _o__set_fmode _o__set_invalid_parameter_handler
// @exports _o__set_new_handler _o__set_new_mode _o__set_thread_local_invalid_parameter_handler
// @exports _o__seterrormode _o__setmbcp _o__setmode _o__setsystime _o__sleep _o__sopen _o__sopen_dispatch
// @exports _o__sopen_s _o__spawnv _o__spawnve _o__spawnvp _o__spawnvpe _o__splitpath _o__splitpath_s
// @exports _o__stat32 _o__stat32i64 _o__stat64 _o__stat64i32 _o__strcoll_l _o__strdate _o__strdate_s
// @exports _o__strdup _o__strerror _o__strerror_s _o__strftime_l _o__stricmp _o__stricmp_l _o__stricoll
// @exports _o__stricoll_l _o__strlwr _o__strlwr_l _o__strlwr_s _o__strlwr_s_l _o__strncoll _o__strncoll_l
// @exports _o__strnicmp _o__strnicmp_l _o__strnicoll _o__strnicoll_l _o__strnset_s _o__strset_s
// @exports _o__strtime _o__strtime_s _o__strtod_l _o__strtof_l _o__strtoi64 _o__strtoi64_l _o__strtol_l
// @exports _o__strtold_l _o__strtoll_l _o__strtoui64 _o__strtoui64_l _o__strtoul_l _o__strtoull_l
// @exports _o__strupr _o__strupr_l _o__strupr_s _o__strupr_s_l _o__strxfrm_l _o__swab _o__tell
// @exports _o__telli64 _o__timespec32_get _o__tolower _o__tolower_l _o__toupper _o__toupper_l
// @exports _o__towlower_l _o__towupper_l _o__tzset _o__ui64toa _o__ui64toa_s _o__ui64tow _o__ui64tow_s
// @exports _o__ultoa _o__ultoa_s _o__ultow _o__ultow_s _o__umask _o__umask_s _o__ungetc_nolock
// @exports _o__ungetch _o__ungetch_nolock _o__ungetwc_nolock _o__ungetwch _o__ungetwch_nolock _o__unlink
// @exports _o__unloaddll _o__unlock_file _o__utime32 _o__utime64 _o__waccess _o__waccess_s _o__wasctime
// @exports _o__wasctime_s _o__wchdir _o__wchmod _o__wcreat _o__wcreate_locale _o__wcscoll_l _o__wcsdup
// @exports _o__wcserror _o__wcserror_s _o__wcsftime_l _o__wcsicmp _o__wcsicmp_l _o__wcsicoll
// @exports _o__wcsicoll_l _o__wcslwr _o__wcslwr_l _o__wcslwr_s _o__wcslwr_s_l _o__wcsncoll _o__wcsncoll_l
// @exports _o__wcsnicmp _o__wcsnicmp_l _o__wcsnicoll _o__wcsnicoll_l _o__wcsnset _o__wcsnset_s _o__wcsset
// @exports _o__wcsset_s _o__wcstod_l _o__wcstof_l _o__wcstoi64 _o__wcstoi64_l _o__wcstol_l _o__wcstold_l
// @exports _o__wcstoll_l _o__wcstombs_l _o__wcstombs_s_l _o__wcstoui64 _o__wcstoui64_l _o__wcstoul_l
// @exports _o__wcstoull_l _o__wcsupr _o__wcsupr_l _o__wcsupr_s _o__wcsupr_s_l _o__wcsxfrm_l _o__wctime32
// @exports _o__wctime32_s _o__wctime64 _o__wctime64_s _o__wctomb_l _o__wctomb_s_l _o__wdupenv_s
// @exports _o__wexecv _o__wexecve _o__wexecvp _o__wexecvpe _o__wfdopen _o__wfindfirst32
// @exports _o__wfindfirst32i64 _o__wfindfirst64 _o__wfindfirst64i32 _o__wfindnext32 _o__wfindnext32i64
// @exports _o__wfindnext64 _o__wfindnext64i32 _o__wfopen _o__wfopen_s _o__wfreopen _o__wfreopen_s
// @exports _o__wfsopen _o__wfullpath _o__wgetcwd _o__wgetdcwd _o__wgetenv _o__wgetenv_s _o__wmakepath
// @exports _o__wmakepath_s _o__wmkdir _o__wmktemp _o__wmktemp_s _o__wperror _o__wpopen _o__wputenv
// @exports _o__wputenv_s _o__wremove _o__wrename _o__write _o__wrmdir _o__wsearchenv _o__wsearchenv_s
// @exports _o__wsetlocale _o__wsopen_dispatch _o__wsopen_s _o__wspawnv _o__wspawnve _o__wspawnvp
// @exports _o__wspawnvpe _o__wsplitpath _o__wsplitpath_s _o__wstat32 _o__wstat32i64 _o__wstat64
// @exports _o__wstat64i32 _o__wstrdate _o__wstrdate_s _o__wstrtime _o__wstrtime_s _o__wsystem
// @exports _o__wtmpnam_s _o__wtof _o__wtof_l _o__wtoi _o__wtoi64 _o__wtoi64_l _o__wtoi_l _o__wtol
// @exports _o__wtol_l _o__wtoll _o__wtoll_l _o__wunlink _o__wutime32 _o__wutime64 _o__y0 _o__y1 _o__yn
// @exports _o_abort _o_acos _o_acosf _o_acosh _o_acoshf _o_acoshl _o_asctime _o_asctime_s _o_asin
// @exports _o_asinf _o_asinh _o_asinhf _o_asinhl _o_atan _o_atan2 _o_atan2f _o_atanf _o_atanh _o_atanhf
// @exports _o_atanhl _o_atof _o_atoi _o_atol _o_atoll _o_bsearch _o_bsearch_s _o_btowc _o_calloc _o_cbrt
// @exports _o_cbrtf _o_ceil _o_ceilf _o_clearerr _o_clearerr_s _o_cos _o_cosf _o_cosh _o_coshf _o_erf
// @exports _o_erfc _o_erfcf _o_erfcl _o_erff _o_erfl _o_exit _o_exp _o_exp2 _o_exp2f _o_exp2l _o_expf
// @exports _o_fabs _o_fclose _o_feof _o_ferror _o_fflush _o_fgetc _o_fgetpos _o_fgets _o_fgetwc _o_fgetws
// @exports _o_floor _o_floorf _o_fma _o_fmaf _o_fmal _o_fmod _o_fmodf _o_fopen _o_fopen_s _o_fputc
// @exports _o_fputs _o_fputwc _o_fputws _o_fread _o_fread_s _o_free _o_freopen _o_freopen_s _o_frexp
// @exports _o_fseek _o_fsetpos _o_ftell _o_fwrite _o_getc _o_getchar _o_getenv _o_getenv_s _o_gets
// @exports _o_gets_s _o_getwc _o_getwchar _o_hypot _o_is_wctype _o_isalnum _o_isalpha _o_isblank
// @exports _o_iscntrl _o_isdigit _o_isgraph _o_isleadbyte _o_islower _o_isprint _o_ispunct _o_isspace
// @exports _o_isupper _o_iswalnum _o_iswalpha _o_iswascii _o_iswblank _o_iswcntrl _o_iswctype _o_iswdigit
// @exports _o_iswgraph _o_iswlower _o_iswprint _o_iswpunct _o_iswspace _o_iswupper _o_iswxdigit
// @exports _o_isxdigit _o_ldexp _o_lgamma _o_lgammaf _o_lgammal _o_llrint _o_llrintf _o_llrintl
// @exports _o_llround _o_llroundf _o_llroundl _o_localeconv _o_log _o_log10 _o_log10f _o_log1p _o_log1pf
// @exports _o_log1pl _o_log2 _o_log2f _o_log2l _o_logb _o_logbf _o_logbl _o_logf _o_lrint _o_lrintf
// @exports _o_lrintl _o_lround _o_lroundf _o_lroundl _o_malloc _o_mblen _o_mbrlen _o_mbrtoc16 _o_mbrtoc32
// @exports _o_mbrtowc _o_mbsrtowcs _o_mbsrtowcs_s _o_mbstowcs _o_mbstowcs_s _o_mbtowc _o_memcpy_s
// @exports _o_memset _o_modf _o_modff _o_nan _o_nanf _o_nanl _o_nearbyint _o_nearbyintf _o_nearbyintl
// @exports _o_nextafter _o_nextafterf _o_nextafterl _o_nexttoward _o_nexttowardf _o_nexttowardl _o_pow
// @exports _o_powf _o_putc _o_putchar _o_puts _o_putwc _o_putwchar _o_qsort _o_qsort_s _o_raise _o_rand
// @exports _o_rand_s _o_realloc _o_remainder _o_remainderf _o_remainderl _o_remove _o_remquo _o_remquof
// @exports _o_remquol _o_rename _o_rewind _o_rint _o_rintf _o_rintl _o_round _o_roundf _o_roundl
// @exports _o_scalbln _o_scalblnf _o_scalblnl _o_scalbn _o_scalbnf _o_scalbnl _o_set_terminate _o_setbuf
// @exports _o_setlocale _o_setvbuf _o_sin _o_sinf _o_sinh _o_sinhf _o_sqrt _o_sqrtf _o_srand _o_strcat_s
// @exports _o_strcoll _o_strcpy_s _o_strerror _o_strerror_s _o_strftime _o_strncat_s _o_strncpy_s
// @exports _o_strtod _o_strtof _o_strtok _o_strtok_s _o_strtol _o_strtold _o_strtoll _o_strtoul
// @exports _o_strtoull _o_system _o_tan _o_tanf _o_tanh _o_tanhf _o_terminate _o_tgamma _o_tgammaf
// @exports _o_tgammal _o_tmpfile_s _o_tmpnam_s _o_tolower _o_toupper _o_towlower _o_towupper _o_ungetc
// @exports _o_ungetwc _o_wcrtomb _o_wcrtomb_s _o_wcscat_s _o_wcscoll _o_wcscpy _o_wcscpy_s _o_wcsftime
// @exports _o_wcsncat_s _o_wcsncpy_s _o_wcsrtombs _o_wcsrtombs_s _o_wcstod _o_wcstof _o_wcstok
// @exports _o_wcstok_s _o_wcstol _o_wcstold _o_wcstoll _o_wcstombs _o_wcstombs_s _o_wcstoul _o_wcstoull
// @exports _o_wctob _o_wctomb _o_wctomb_s _o_wmemcpy_s _o_wmemmove_s
