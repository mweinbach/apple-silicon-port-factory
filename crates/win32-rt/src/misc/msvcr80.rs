//! Visual C++ 2005 CRT. Win64 entries specific to msvcr80.dll.
//!
//! Adapted from Wine 12.0-rc2 dlls/msvcrt/{data,exit,heap,locale,misc}.c.
//! Copyright 2000 Jon Griffiths, LGPL-2.1-or-later.
//! Only reviewed ABI-compatible names inherit their MSVCR120 implementations.
//! The pinned msvcr80.spec assigns no fixed ordinals.

use crate::msvcrt::startup;
use crate::{Export, Ptr};
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

pub static ORDINALS: &[(u16, &str)] = &[];

// @exports __create_locale __get_current_locale _create_locale _get_current_locale
pub(crate) use crate::ucrt::locale::legacy_layout::msvcr80::{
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
    crate::msvcrt::math::set_sse2::<1>(flag)
}

pub static EXTRA_EXPORTS: &[Export] = &[
    Export { name: "__CxxCallUnwindDtor", ptr: Ptr(crate::msvcrt::handlers::unwind_dtor as *const ()) },
    Export { name: "__CxxCallUnwindDelDtor", ptr: Ptr(crate::msvcrt::handlers::unwind_dtor as *const ()) },
    Export { name: "__CxxCallUnwindStdDelDtor", ptr: Ptr(crate::msvcrt::handlers::unwind_dtor as *const ()) },
    Export { name: "__CxxCallUnwindVecDtor", ptr: Ptr(crate::msvcrt::handlers::unwind_vector as *const ()) },
    Export { name: "__set_flsgetvalue", ptr: Ptr(crate::msvcrt::ptd::bind_fls::<80> as *const ()) },
    Export { name: "_malloc_crt", ptr: Ptr(crate::msvcrt::alloc::malloc_crt::<0> as *const ()) },
    Export { name: "_calloc_crt", ptr: Ptr(crate::msvcrt::alloc::calloc_crt::<0> as *const ()) },
    Export { name: "_realloc_crt", ptr: Ptr(crate::msvcrt::alloc::realloc_crt::<0> as *const ()) },
    Export { name: "_recalloc_crt", ptr: Ptr(crate::msvcrt::alloc::recalloc_crt::<0> as *const ()) },
    Export { name: "_set_malloc_crt_max_wait", ptr: Ptr(crate::msvcrt::alloc::set_max_wait::<0> as *const ()) },
    Export { name: "_getptd", ptr: Ptr(crate::msvcrt::ptd::get::<80> as *const ()) },
    Export { name: "__get_flsindex", ptr: Ptr(crate::msvcrt::ptd::index::<80> as *const ()) },
    Export { name: "__get_tlsindex", ptr: Ptr(crate::msvcrt::ptd::index::<80> as *const ()) },
    Export { name: "_initptd", ptr: Ptr(crate::msvcrt::ptd::init::<80> as *const ()) },
    Export { name: "_freefls", ptr: Ptr(crate::msvcrt::ptd::free::<80> as *const ()) },
    Export { name: "__fls_getvalue", ptr: Ptr(crate::kernel32::threads::FlsGetValue as *const ()) },
    Export { name: "__fls_setvalue", ptr: Ptr(crate::kernel32::threads::FlsSetValue as *const ()) },
    // VC8 also exposes the fastcall-decorated allocation spellings.
    // Their Win64 arguments use the same register slots as _*_crt.
    Export { name: "@_malloc_crt@4", ptr: Ptr(crate::ucrt::heap::malloc as *const ()) },
    Export { name: "@_calloc_crt@8", ptr: Ptr(crate::ucrt::heap::calloc as *const ()) },
    Export { name: "@_realloc_crt@8", ptr: Ptr(crate::ucrt::heap::realloc as *const ()) },
    // Wine 12.0-rc2 dlls/msvcrt/cpp.c exports both the global and
    // std::exception tables here. type_info::before still returns int.
    Export { name: "??_7exception@@6B@", ptr: Ptr(crate::msvcrt::cxx::Class::Exception.vtable(true).cast()) },
    Export { name: "?before@type_info@@QEBAHAEBV1@@Z", ptr: Ptr(crate::msvcrt::cxx::type_info_before as *const ()) },
    Export {
        name: "_aexit_rtn",
        ptr: Ptr(AEXIT_RTN.as_ptr().cast()),
    },
    Export {
        name: "_osplatform",
        ptr: Ptr(OSPLATFORM.as_ptr().cast()),
    },
    Export {
        name: "_osver",
        ptr: Ptr(OSVER.as_ptr().cast()),
    },
    Export {
        name: "_winmajor",
        ptr: Ptr(WINMAJOR.as_ptr().cast()),
    },
    Export {
        name: "_winminor",
        ptr: Ptr(WINMINOR.as_ptr().cast()),
    },
    Export {
        name: "_winver",
        ptr: Ptr(WINVER.as_ptr().cast()),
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

// VC8 snapshots these independently at CRT initialization. Writes through
// __p__* must be visible to the matching getter, without changing the PEB.
use crate::teb::{OS_BUILD, OS_MAJOR, OS_MINOR};

static OSPLATFORM: AtomicU32 = AtomicU32::new(2);
static OSVER: AtomicU32 = AtomicU32::new(OS_BUILD);
static WINMAJOR: AtomicU32 = AtomicU32::new(OS_MAJOR);
static WINMINOR: AtomicU32 = AtomicU32::new(OS_MINOR);
static WINVER: AtomicU32 = AtomicU32::new((OS_MAJOR << 8) | OS_MINOR);

unsafe fn version(slot: &AtomicU32, out: *mut u32, name: &str) -> i32 {
    if out.is_null() {
        crate::ucrt::errno::set(crate::ucrt::errno::EINVAL);
        crate::msvcrt::compat::msvcr120_invalid_parameter(name);
        return crate::ucrt::errno::EINVAL;
    }
    out.write_unaligned(slot.load(Ordering::Acquire));
    0
}

pub unsafe extern "win64" fn __p__osplatform() -> *mut u32 {
    OSPLATFORM.as_ptr()
}

pub unsafe extern "win64" fn _get_osplatform(out: *mut u32) -> i32 {
    version(&OSPLATFORM, out, "_get_osplatform")
}

pub unsafe extern "win64" fn __p__osver() -> *mut u32 {
    OSVER.as_ptr()
}

pub unsafe extern "win64" fn _get_osver(out: *mut u32) -> i32 {
    version(&OSVER, out, "_get_osver")
}

pub unsafe extern "win64" fn __p__winmajor() -> *mut u32 {
    WINMAJOR.as_ptr()
}

pub unsafe extern "win64" fn _get_winmajor(out: *mut u32) -> i32 {
    version(&WINMAJOR, out, "_get_winmajor")
}

pub unsafe extern "win64" fn __p__winminor() -> *mut u32 {
    WINMINOR.as_ptr()
}

pub unsafe extern "win64" fn _get_winminor(out: *mut u32) -> i32 {
    version(&WINMINOR, out, "_get_winminor")
}

pub unsafe extern "win64" fn __p__winver() -> *mut u32 {
    WINVER.as_ptr()
}

pub unsafe extern "win64" fn _get_winver(out: *mut u32) -> i32 {
    version(&WINVER, out, "_get_winver")
}

// @exports _Gettnames _Strftime strftime wcsftime _wcsftime_l _strftime_l
pub(crate) use crate::msvcrt::lctime::vc80::{
    _Gettnames, _Strftime, strftime, wcsftime, _wcsftime_l, _strftime_l,
};
// @exports _assert _wassert abort _set_abort_behavior
pub(crate) use crate::msvcrt::startup::vc80::{_assert, _wassert, abort, _set_abort_behavior};
// @exports __setusermatherr _j0 _j1 _jn _logb _scalb _scalbf _y0 _y1 _yn exp expf tanh tanhf
pub(crate) use crate::msvcrt::math::vc80::{
    __setusermatherr, _j0, _j1, _jn, _logb, _scalb, _scalbf, _y0, _y1, _yn, exp, expf, tanh, tanhf,
};
// @exports __iswcsym __iswcsymf __p__pwctype __pwctype_func _iswalnum_l _iswalpha_l _iswcntrl_l _iswcsym_l
// @exports _iswcsymf_l _iswctype_l _iswdigit_l _iswgraph_l _iswlower_l _iswprint_l _iswpunct_l _iswspace_l
// @exports _iswupper_l _iswxdigit_l _pwctype _wctype is_wctype iswalnum iswalpha iswcntrl iswctype iswdigit
// @exports iswgraph iswlower iswprint iswpunct iswspace iswupper iswxdigit
pub(crate) use crate::msvcrt::legacy_wctype::msvcr80::{
    __iswcsym, __iswcsymf, __p__pwctype, __pwctype_func, _iswalnum_l, _iswalpha_l, _iswcntrl_l,
    _iswcsym_l, _iswcsymf_l, _iswctype_l, _iswdigit_l, _iswgraph_l, _iswlower_l, _iswprint_l,
    _iswpunct_l, _iswspace_l, _iswupper_l, _iswxdigit_l, _pwctype, _wctype, is_wctype, iswalnum,
    iswalpha, iswcntrl, iswctype, iswdigit, iswgraph, iswlower, iswprint, iswpunct, iswspace, iswupper,
    iswxdigit,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve(name: &str) -> *const () {
        crate::lookup("msvcr80.dll", name).unwrap_or_else(|| panic!("missing VC8 {name}"))
    }

    #[test]
    fn decorated_crt_allocators_use_the_vc8_heap() {
        for (alias, name) in [
            ("@_malloc_crt@4", "malloc"),
            ("@_calloc_crt@8", "calloc"),
            ("@_realloc_crt@8", "realloc"),
        ] {
            assert_eq!(resolve(alias), resolve(name));
            assert!(crate::lookup("msvcr90.dll", alias).is_none());
        }
        unsafe {
            let calloc: unsafe extern "win64" fn(usize, usize) -> *mut u8 =
                std::mem::transmute(resolve("@_calloc_crt@8"));
            let realloc: unsafe extern "win64" fn(*mut u8, usize) -> *mut u8 =
                std::mem::transmute(resolve("@_realloc_crt@8"));
            let saved = crate::ucrt::errno::get();
            assert!(calloc(usize::MAX, 2).is_null());
            assert_eq!(crate::ucrt::errno::get(), crate::ucrt::errno::ENOMEM);
            let p = calloc(3, 19);
            assert!(!p.is_null());
            assert_eq!(p.cast::<[u8; 57]>().read_unaligned(), [0; 57]);
            p.add(56).write(91);
            let q = realloc(p, 91);
            assert!(!q.is_null());
            assert_eq!(q.add(56).read(), 91);
            crate::ucrt::heap::free(q.cast());
            crate::ucrt::errno::set(saved);
        }
    }

    #[test]
    fn version_slots_share_only_their_own_getters() {
        unsafe {
            for (suffix, initial) in [
                ("osplatform", 2),
                ("osver", OS_BUILD),
                ("winmajor", OS_MAJOR),
                ("winminor", OS_MINOR),
                ("winver", (OS_MAJOR << 8) | OS_MINOR),
            ] {
                let accessor: unsafe extern "win64" fn() -> *mut u32 =
                    std::mem::transmute(resolve(&format!("__p__{suffix}")));
                let getter: unsafe extern "win64" fn(*mut u32) -> i32 =
                    std::mem::transmute(resolve(&format!("_get_{suffix}")));
                let slot = accessor();
                assert_eq!(resolve(&format!("_{suffix}")), slot.cast());
                let saved = slot.read_unaligned();
                assert_eq!(saved, initial);
                let mut bytes = [0xa5u8; 6];
                let out = bytes.as_mut_ptr().add(1).cast::<u32>();
                slot.write_unaligned(0x4321fedc);
                let rc = getter(out);
                slot.write_unaligned(saved);
                assert_eq!(rc, 0);
                assert_eq!(out.read_unaligned(), 0x4321fedc);
                assert_eq!((bytes[0], bytes[5]), (0xa5, 0xa5));
            }
        }
    }
}
