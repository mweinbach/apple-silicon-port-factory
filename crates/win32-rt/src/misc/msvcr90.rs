//! Visual C++ 2008 CRT. Win64 entries specific to msvcr90.dll.
//!
//! Adapted from Wine 12.0-rc2 dlls/msvcrt/{data,exit,heap,locale,misc}.c.
//! Copyright 2000 Jon Griffiths, LGPL-2.1-or-later.
//! Only reviewed ABI-compatible names inherit their MSVCR120 implementations.
//! The pinned msvcr90.spec assigns no fixed ordinals.

use crate::msvcrt::startup;
use crate::{Export, Ptr};
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

pub static ORDINALS: &[(u16, &str)] = &[];

// @exports __create_locale __get_current_locale _create_locale _get_current_locale
pub(crate) use crate::ucrt::locale::legacy_layout::msvcr90::{
    _create_locale as __create_locale, _get_current_locale as __get_current_locale, _create_locale,
    _get_current_locale,
};


// The exit callback and heap compatibility word are writable per DLL.
// Win64 uses the process heap, with the small-block heap disabled.
static AEXIT_RTN: AtomicPtr<()> =
    AtomicPtr::new(crate::ucrt::runtime::_exit as *const () as *mut ());
static AMBLKSIZ: AtomicU32 = AtomicU32::new(16);

pub unsafe extern "win64" fn _amsg_exit(code: i32) {
    startup::legacy_runtime_error(code, &AEXIT_RTN);
}

pub unsafe extern "win64" fn _purecall() -> i32 {
    startup::run_purecall_handler();
    startup::legacy_runtime_error(25, &AEXIT_RTN) as i32
}

pub unsafe extern "win64" fn __p__amblksiz() -> *mut u32 {
    AMBLKSIZ.as_ptr()
}

// Unlike the unsigned int data import, the secure getter takes size_t*.
pub unsafe extern "win64" fn _get_amblksiz(out: *mut usize) -> i32 {
    if out.is_null() {
        crate::ucrt::errno::set(crate::ucrt::errno::EINVAL);
        crate::msvcrt::compat::msvcr120_invalid_parameter("_get_amblksiz");
        return crate::ucrt::errno::EINVAL;
    }
    out.write_unaligned(AMBLKSIZ.load(Ordering::Acquire) as usize);
    0
}

pub unsafe extern "win64" fn _set_amblksiz(size: usize) -> i32 {
    crate::msvcrt::alloc::set_amblksiz(&AMBLKSIZ, size)
}

pub unsafe extern "win64" fn _set_SSE2_enable(flag: i32) -> i32 {
    crate::msvcrt::math::set_sse2::<2>(flag)
}

pub static EXTRA_EXPORTS: &[Export] = &[
    Export { name: "__CxxCallUnwindDtor", ptr: Ptr(crate::msvcrt::handlers::unwind_dtor as *const ()) },
    Export { name: "__CxxCallUnwindDelDtor", ptr: Ptr(crate::msvcrt::handlers::unwind_dtor as *const ()) },
    Export { name: "__CxxCallUnwindStdDelDtor", ptr: Ptr(crate::msvcrt::handlers::unwind_dtor as *const ()) },
    Export { name: "__CxxCallUnwindVecDtor", ptr: Ptr(crate::msvcrt::handlers::unwind_vector as *const ()) },
    Export { name: "__set_flsgetvalue", ptr: Ptr(crate::msvcrt::ptd::bind_fls::<90> as *const ()) },
    Export { name: "_malloc_crt", ptr: Ptr(crate::msvcrt::alloc::malloc_crt::<1> as *const ()) },
    Export { name: "_calloc_crt", ptr: Ptr(crate::msvcrt::alloc::calloc_crt::<1> as *const ()) },
    Export { name: "_realloc_crt", ptr: Ptr(crate::msvcrt::alloc::realloc_crt::<1> as *const ()) },
    Export { name: "_recalloc_crt", ptr: Ptr(crate::msvcrt::alloc::recalloc_crt::<1> as *const ()) },
    Export { name: "_set_malloc_crt_max_wait", ptr: Ptr(crate::msvcrt::alloc::set_max_wait::<1> as *const ()) },
    Export { name: "_getptd", ptr: Ptr(crate::msvcrt::ptd::get::<90> as *const ()) },
    Export { name: "__get_flsindex", ptr: Ptr(crate::msvcrt::ptd::index::<90> as *const ()) },
    Export { name: "__get_tlsindex", ptr: Ptr(crate::msvcrt::ptd::index::<90> as *const ()) },
    Export { name: "_initptd", ptr: Ptr(crate::msvcrt::ptd::init::<90> as *const ()) },
    Export { name: "_freefls", ptr: Ptr(crate::msvcrt::ptd::free::<90> as *const ()) },
    Export { name: "___fls_getvalue@4", ptr: Ptr(crate::kernel32::threads::FlsGetValue as *const ()) },
    Export { name: "___fls_setvalue@8", ptr: Ptr(crate::kernel32::threads::FlsSetValue as *const ()) },
    // Wine 12.0-rc2 dlls/msvcrt/cpp.c exports both the global and
    // std::exception tables here. type_info::before still returns int.
    Export { name: "??_7exception@@6B@", ptr: Ptr(crate::msvcrt::cxx::Class::Exception.vtable(true).cast()) },
    Export { name: "?before@type_info@@QEBAHAEBV1@@Z", ptr: Ptr(crate::msvcrt::cxx::type_info_before as *const ()) },
    Export {
        name: "_aexit_rtn",
        ptr: Ptr(AEXIT_RTN.as_ptr().cast()),
    },
    Export {
        name: "__lc_codepage",
        ptr: Ptr(crate::msvcrt::locale::__lc_codepage),
    },
    Export {
        name: "__lc_collate_cp",
        ptr: Ptr(crate::msvcrt::locale::__lc_collate_cp),
    },
    Export {
        name: "__lc_handle",
        ptr: Ptr(crate::msvcrt::locale::__lc_handle),
    },
];

// @exports ___lc_handle_func __crtGetLocaleInfoW __crtGetStringTypeW _get_sbh_threshold
pub(crate) use crate::msvcrt::{
    ___lc_handle_func, __crtGetLocaleInfoW, __crtGetStringTypeW, _get_sbh_threshold,
};
// @exports _set_sbh_threshold
pub(crate) use crate::ucrt::heap::_set_sbh_threshold;
// @exports __get_app_type
pub(crate) use crate::ucrt::runtime::_query_app_type as __get_app_type;
// @exports _encode_pointer _decode_pointer
pub(crate) use crate::kernel32::process::{
    DecodePointer as _decode_pointer, EncodePointer as _encode_pointer,
};

// The directory routines take no CRT directory lock. They share the drive
// resolution, caller-buffer checks and allocation paths of _getdcwd.
// @exports _getdcwd_nolock _wgetdcwd_nolock
pub(crate) use crate::ucrt::env::vc_stats::{_getdcwd as _getdcwd_nolock, _wgetdcwd as _wgetdcwd_nolock};

// @exports _encoded_null
pub(crate) use super::msvcr100::_encoded_null;

// @exports _Gettnames _Strftime strftime wcsftime _wcsftime_l _strftime_l
pub(crate) use crate::msvcrt::lctime::vc80::{
    _Gettnames, _Strftime, strftime, wcsftime, _wcsftime_l, _strftime_l,
};
// @exports _assert _wassert abort _set_abort_behavior
pub(crate) use crate::msvcrt::startup::vc90::{_assert, _wassert, abort, _set_abort_behavior};
// @exports __setusermatherr _j0 _j1 _jn _logb _scalb _scalbf _y0 _y1 _yn exp expf tanh tanhf
pub(crate) use crate::msvcrt::math::vc90::{
    __setusermatherr, _j0, _j1, _jn, _logb, _scalb, _scalbf, _y0, _y1, _yn, exp, expf, tanh, tanhf,
};
// @exports __iswcsym __iswcsymf __p__pwctype __pwctype_func _iswalnum_l _iswalpha_l _iswcntrl_l _iswcsym_l
// @exports _iswcsymf_l _iswctype_l _iswdigit_l _iswgraph_l _iswlower_l _iswprint_l _iswpunct_l _iswspace_l
// @exports _iswupper_l _iswxdigit_l _pwctype _wctype is_wctype iswalnum iswalpha iswcntrl iswctype iswdigit
// @exports iswgraph iswlower iswprint iswpunct iswspace iswupper iswxdigit
pub(crate) use crate::msvcrt::legacy_wctype::msvcr90::{
    __iswcsym, __iswcsymf, __p__pwctype, __pwctype_func, _iswalnum_l, _iswalpha_l, _iswcntrl_l,
    _iswcsym_l, _iswcsymf_l, _iswctype_l, _iswdigit_l, _iswgraph_l, _iswlower_l, _iswprint_l,
    _iswpunct_l, _iswspace_l, _iswupper_l, _iswxdigit_l, _pwctype, _wctype, is_wctype, iswalnum,
    iswalpha, iswcntrl, iswctype, iswdigit, iswgraph, iswlower, iswprint, iswpunct, iswspace, iswupper,
    iswxdigit,
};

#[cfg(test)]
mod tests {
    #[test]
    fn older_crts_expose_their_own_exit_and_heap_slots() {
        unsafe {
            let mut previous = std::ptr::null();
            for dll in ["msvcr80.dll", "msvcr90.dll"] {
                let exit = crate::lookup(dll, "_aexit_rtn").unwrap();
                assert_ne!(exit, previous);
                previous = exit;
                assert_eq!(
                    exit.cast::<*const ()>().read_unaligned(),
                    crate::lookup(dll, "_exit").unwrap()
                );
                let get_ptr: unsafe extern "win64" fn() -> *mut u32 =
                    std::mem::transmute(crate::lookup(dll, "__p__amblksiz").unwrap());
                let read: unsafe extern "win64" fn(*mut usize) -> i32 =
                    std::mem::transmute(crate::lookup(dll, "_get_amblksiz").unwrap());
                let mut data = [0xa5u8; 10];
                let out = data.as_mut_ptr().add(1).cast::<usize>();
                assert_eq!(read(out), 0);
                assert_eq!(out.read_unaligned(), get_ptr().read_unaligned() as usize);
                assert_eq!((data[0], data[9]), (0xa5, 0xa5));
                assert_ne!(
                    crate::lookup(dll, "_amsg_exit"),
                    crate::lookup("msvcr120.dll", "_amsg_exit")
                );
            }
        }
    }
}
