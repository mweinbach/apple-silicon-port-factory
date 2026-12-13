//! Visual C++ 2010 CRT. Win64 entries specific to msvcr100.dll.
//!
//! Adapted from Wine 12.0-rc2 dlls/msvcrt/{locale,misc}.c.
//! Copyright 2000 Jon Griffiths, LGPL-2.1-or-later.
//! Only reviewed ABI-compatible names inherit their MSVCR120 implementations.
//! The pinned msvcr100.spec assigns no fixed ordinals.

use crate::{Export, Ptr};

pub static ORDINALS: &[(u16, &str)] = &[];

// @exports __create_locale __get_current_locale _create_locale _get_current_locale
pub(crate) use crate::ucrt::locale::legacy_layout::msvcr100::{
    _create_locale as __create_locale, _get_current_locale as __get_current_locale, _create_locale,
    _get_current_locale,
};

pub unsafe extern "win64" fn _set_SSE2_enable(flag: i32) -> i32 {
    crate::msvcrt::math::set_sse2::<3>(flag)
}

// The VC10 release enum stops at the Windows 7 x64 scheduling model.
// Its check maps an AMD64 OS with major version 7 or later to value 5.
unsafe extern "win64" fn get_os_version() -> i32 {
    5
}

// VC10 predates the location overloads. Its scheduler has ten slots,
// with CreateScheduleGroup and ScheduleTask at indices 8 and 9.
pub static EXTRA_EXPORTS: &[Export] = &[
    Export { name: "?_Abort@_StructuredTaskCollection@details@Concurrency@@AEAAXXZ", ptr: Ptr(crate::msvcrt::tasks::m100_stc_abort as *const ()) },
    Export { name: "?_Cancel@_StructuredTaskCollection@details@Concurrency@@QEAAXXZ", ptr: Ptr(crate::msvcrt::tasks::m100_stc_cancel as *const ()) },
    Export { name: "?_IsCanceling@_StructuredTaskCollection@details@Concurrency@@QEAA_NXZ", ptr: Ptr(crate::msvcrt::tasks::m100_stc_is_canceling as *const ()) },
    Export { name: "?_RunAndWait@_StructuredTaskCollection@details@Concurrency@@QEAA?AW4_TaskCollectionStatus@23@PEAV_UnrealizedChore@23@@Z", ptr: Ptr(crate::msvcrt::tasks::m100_stc_run_and_wait as *const ()) },
    Export { name: "?_Schedule@_StructuredTaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@@Z", ptr: Ptr(crate::msvcrt::tasks::m100_stc_schedule as *const ()) },
    Export { name: "?CreateResourceManager@Concurrency@@YAPEAUIResourceManager@1@XZ", ptr: Ptr(super::concrt140::manager::vc10 as *const ()) },
    Export { name: "?_ConcRT_CoreAssert@details@Concurrency@@YAXPEBD0H@Z", ptr: Ptr(super::concrt140::diagnostic::core_assert::<100> as *const ()) },
    Export { name: "?_ConcRT_Assert@details@Concurrency@@YAXPEBD0H@Z", ptr: Ptr(super::concrt140::diagnostic::assertion::<100> as *const ()) },
    Export { name: "??0task_canceled@details@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(crate::msvcrt::cxx::vc10_task_canceled_ctor as *const ()) },
    Export { name: "??0task_canceled@details@Concurrency@@QEAA@XZ", ptr: Ptr(crate::msvcrt::cxx::vc10_task_canceled_default as *const ()) },
    Export { name: "?_Trace_ppl_function@Concurrency@@YAXAEBU_GUID@@EW4ConcRT_EventType@1@@Z", ptr: Ptr(super::concrt140::vc10_ppl as *const ()) },
    Export { name: "?EnableTracing@Concurrency@@YAJXZ", ptr: Ptr(super::concrt140::vc10_enable as *const ()) },
    Export { name: "?DisableTracing@Concurrency@@YAJXZ", ptr: Ptr(super::concrt140::vc10_disable as *const ()) },
    Export { name: "?GetOSVersion@Concurrency@@YA?AW4OSVersion@IResourceManager@1@XZ", ptr: Ptr(get_os_version as *const ()) },
    Export { name: "??0_TaskCollection@details@Concurrency@@QEAA@XZ", ptr: Ptr(crate::msvcrt::tasks::tc_ctor_vc10 as *const ()) },
    Export { name: "__CxxCallUnwindDtor", ptr: Ptr(crate::msvcrt::handlers::unwind_dtor as *const ()) },
    Export { name: "__CxxCallUnwindDelDtor", ptr: Ptr(crate::msvcrt::handlers::unwind_dtor as *const ()) },
    Export { name: "__CxxCallUnwindStdDelDtor", ptr: Ptr(crate::msvcrt::handlers::unwind_dtor as *const ()) },
    Export { name: "__CxxCallUnwindVecDtor", ptr: Ptr(crate::msvcrt::handlers::unwind_vector as *const ()) },
    Export { name: "__set_flsgetvalue", ptr: Ptr(crate::msvcrt::ptd::bind_fls::<100> as *const ()) },
    Export { name: "?_ValidateExecute@@YAHP6GHXZ@Z", ptr: Ptr(crate::msvcrt::handlers::validate_execute as *const ()) },
    Export { name: "_malloc_crt", ptr: Ptr(crate::msvcrt::alloc::malloc_crt::<2> as *const ()) },
    Export { name: "_calloc_crt", ptr: Ptr(crate::msvcrt::alloc::calloc_crt::<2> as *const ()) },
    Export { name: "_realloc_crt", ptr: Ptr(crate::msvcrt::alloc::realloc_crt::<2> as *const ()) },
    Export { name: "_recalloc_crt", ptr: Ptr(crate::msvcrt::alloc::recalloc_crt::<2> as *const ()) },
    Export { name: "_set_malloc_crt_max_wait", ptr: Ptr(crate::msvcrt::alloc::set_max_wait::<2> as *const ()) },
    Export { name: "_getptd", ptr: Ptr(crate::msvcrt::ptd::get::<100> as *const ()) },
    Export { name: "__get_flsindex", ptr: Ptr(crate::msvcrt::ptd::index::<100> as *const ()) },
    Export { name: "__get_tlsindex", ptr: Ptr(crate::msvcrt::ptd::index::<100> as *const ()) },
    Export { name: "_initptd", ptr: Ptr(crate::msvcrt::ptd::init::<100> as *const ()) },
    Export { name: "_freefls", ptr: Ptr(crate::msvcrt::ptd::free::<100> as *const ()) },
    Export { name: "___fls_getvalue@4", ptr: Ptr(crate::kernel32::threads::FlsGetValue as *const ()) },
    Export { name: "___fls_setvalue@8", ptr: Ptr(crate::kernel32::threads::FlsSetValue as *const ()) },
    // VC10's protected destructor is nonvirtual. VC11+ names the virtual
    // destructor differently. Both specs call _Timer_dtor(this), which
    // cancels and drains the same handle at +8. No deleting flag is passed.
    // Wine 12.0-rc2 dlls/msvcrt/concurrency.c, Copyright 2017 Piotr Caban,
    // LGPL-2.1-or-later.
    Export {
        name: "??1_Timer@details@Concurrency@@IEAA@XZ",
        ptr: super::msvcr120::shared_concrt("??1_Timer@details@Concurrency@@MEAA@XZ"),
    },
    // Wine 12.0-rc2 dlls/msvcrt/cpp.c exports both the global and
    // std::exception tables here. type_info::before still returns int.
    Export { name: "??_7exception@@6B@", ptr: Ptr(crate::msvcrt::cxx::Class::Exception.vtable(true).cast()) },
    Export { name: "?before@type_info@@QEBAHAEBV1@@Z", ptr: Ptr(crate::msvcrt::cxx::type_info_before as *const ()) },
    Export { name: "?Create@Scheduler@Concurrency@@SAPEAV12@AEBVSchedulerPolicy@2@@Z", ptr: Ptr(super::concrt140::scheduler_create_vc100 as *const ()) },
    Export { name: "?Get@CurrentScheduler@Concurrency@@SAPEAVScheduler@2@XZ", ptr: Ptr(super::concrt140::current_scheduler_get_vc100 as *const ()) },
];

pub unsafe extern "win64" fn _encoded_null() -> *mut std::ffi::c_void {
    crate::kernel32::process::EncodePointer(std::ptr::null_mut())
}

// @exports ___lc_handle_func
pub(crate) use crate::msvcrt::___lc_handle_func;

// The directory routines take no CRT directory lock. They share the drive
// resolution, caller-buffer checks and allocation paths of _getdcwd.
// @exports _getdcwd_nolock _wgetdcwd_nolock
pub(crate) use crate::ucrt::env::vc_stats::{_getdcwd as _getdcwd_nolock, _wgetdcwd as _wgetdcwd_nolock};

// @exports _Gettnames _Strftime
pub(crate) use crate::msvcrt::lctime::vc100::{_Gettnames, _Strftime};
// @exports _assert _wassert abort _set_abort_behavior
pub(crate) use crate::msvcrt::startup::vc100::{_assert, _wassert, abort, _set_abort_behavior};
// @exports __setusermatherr _j0 _j1 _jn _logb _scalb _scalbf _y0 _y1 _yn exp expf tanh tanhf
pub(crate) use crate::msvcrt::math::vc100::{
    __setusermatherr, _j0, _j1, _jn, _logb, _scalb, _scalbf, _y0, _y1, _yn, exp, expf, tanh, tanhf,
};
// @exports __iswcsym __iswcsymf __p__pwctype __pwctype_func _iswalnum_l _iswalpha_l _iswcntrl_l _iswcsym_l
// @exports _iswcsymf_l _iswctype_l _iswdigit_l _iswgraph_l _iswlower_l _iswprint_l _iswpunct_l _iswspace_l
// @exports _iswupper_l _iswxdigit_l _pwctype _wctype is_wctype iswalnum iswalpha iswcntrl iswctype iswdigit
// @exports iswgraph iswlower iswprint iswpunct iswspace iswupper iswxdigit
pub(crate) use crate::msvcrt::legacy_wctype::msvcr100::{
    __iswcsym, __iswcsymf, __p__pwctype, __pwctype_func, _iswalnum_l, _iswalpha_l, _iswcntrl_l,
    _iswcsym_l, _iswcsymf_l, _iswctype_l, _iswdigit_l, _iswgraph_l, _iswlower_l, _iswprint_l,
    _iswpunct_l, _iswspace_l, _iswupper_l, _iswxdigit_l, _pwctype, _wctype, is_wctype, iswalnum,
    iswalpha, iswcntrl, iswctype, iswdigit, iswgraph, iswlower, iswprint, iswpunct, iswspace, iswupper,
    iswxdigit,
};

#[cfg(test)]
mod tests {
    use crate::ucrt::{errno, runtime};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static DIRECTORY_ERRORS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn count_directory_error(
        _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
    ) -> u64 {
        DIRECTORY_ERRORS.fetch_add(1, Ordering::Relaxed);
        0
    }

    struct RestoreErrors(usize, i32, u32);
    impl Drop for RestoreErrors {
        fn drop(&mut self) {
            unsafe {
                runtime::_set_invalid_parameter_handler(self.0);
                errno::set(self.1);
                errno::_set_doserrno(self.2);
            }
        }
    }

    #[test]
    fn vc10_timer_destructor_cancels_the_pending_timer_without_freeing_its_owner() {
        const NONVIRTUAL: &str = "??1_Timer@details@Concurrency@@IEAA@XZ";
        const VIRTUAL: &str = "??1_Timer@details@Concurrency@@MEAA@XZ";
        const DLL: &str = "msvcr100.dll";
        type Ctor = unsafe extern "win64" fn(*mut c_void, u32, u8) -> *mut c_void;
        type Method = unsafe extern "win64" fn(*mut c_void);
        let entry = crate::lookup(DLL, NONVIRTUAL).unwrap();
        assert!(crate::lookup(DLL, VIRTUAL).is_none());
        for dll in ["msvcr110.dll", "msvcr120.dll"] {
            assert_eq!(crate::lookup(dll, VIRTUAL), Some(entry));
            assert!(crate::lookup(dll, NONVIRTUAL).is_none());
        }
        unsafe {
            let ctor: Ctor = std::mem::transmute(
                crate::lookup(DLL, "??0_Timer@details@Concurrency@@IEAA@I_N@Z").unwrap(),
            );
            let start: Method = std::mem::transmute(
                crate::lookup(DLL, "?_Start@_Timer@details@Concurrency@@IEAAXXZ").unwrap(),
            );
            let destroy: Method = std::mem::transmute(entry);
            let mut bytes = [0xadu8; 26];
            let object = bytes.as_mut_ptr().add(1);
            let handle = object.add(8).cast::<usize>();
            assert_eq!(ctor(object.cast(), 60_000, 1), object.cast());
            assert_eq!(handle.read_unaligned(), 0);
            start(object.cast());
            let pending = handle.read_unaligned();
            destroy(object.cast());
            assert_ne!(pending, 0);
            assert_eq!(handle.read_unaligned(), 0);
            assert_eq!(object.add(16).cast::<u32>().read_unaligned(), 60_000);
            assert_eq!((bytes[0], bytes[21], bytes[25]), (0xad, 1, 0xad));
        }
    }

    #[test]
    fn pointer_encoding_and_directory_aliases_have_their_versioned_scope() {
        type Transform = unsafe extern "win64" fn(*mut c_void) -> *mut c_void;
        type EncodedNull = unsafe extern "win64" fn() -> *mut c_void;
        unsafe {
            let _guard = RestoreErrors(
                runtime::_set_invalid_parameter_handler(count_directory_error as *const () as usize),
                errno::get(),
                errno::__doserrno().read_unaligned(),
            );
            for dll in ["msvcr80.dll", "msvcr90.dll", "msvcr100.dll"] {
                let null: EncodedNull =
                    std::mem::transmute(crate::lookup(dll, "_encoded_null").unwrap());
                let encoded = null();
                assert!(crate::kernel32::process::DecodePointer(encoded).is_null());
                if dll != "msvcr100.dll" {
                    let encode: Transform =
                        std::mem::transmute(crate::lookup(dll, "_encode_pointer").unwrap());
                    let decode: Transform =
                        std::mem::transmute(crate::lookup(dll, "_decode_pointer").unwrap());
                    assert_eq!(encode(std::ptr::null_mut()), encoded);
                    let mut canary = [0x33u8; 3];
                    let p = canary.as_mut_ptr().add(1).cast();
                    assert_eq!(decode(encode(p)), p);
                    assert_eq!(canary, [0x33; 3]);
                }
                let get: unsafe extern "win64" fn(i32, *mut u16, i32) -> *mut u16 =
                    std::mem::transmute(crate::lookup(dll, "_wgetdcwd_nolock").unwrap());
                let mut bytes = [0xffu8; 15];
                let p = bytes.as_mut_ptr().add(1).cast();
                for (normal, unlocked) in [
                    ("_getdcwd", "_getdcwd_nolock"),
                    ("_wgetdcwd", "_wgetdcwd_nolock"),
                ] {
                    assert_eq!(crate::lookup(dll, normal), crate::lookup(dll, unlocked));
                }
                let count = DIRECTORY_ERRORS.load(Ordering::Relaxed);
                errno::set(0);
                errno::_set_doserrno(5);
                assert!(get(27, p, 7).is_null());
                assert_eq!(errno::get(), errno::EACCES);
                assert_eq!(errno::__doserrno().read_unaligned(), 0);
                assert_eq!(DIRECTORY_ERRORS.load(Ordering::Relaxed), count + 1);
                assert_eq!(bytes, [0xff; 15]);
            }
            assert!(crate::lookup("msvcr100.dll", "_encode_pointer").is_none());
            assert!(crate::lookup("msvcr110.dll", "_encoded_null").is_none());
            assert!(crate::lookup("msvcr120.dll", "_getdcwd_nolock").is_none());
        }
    }
}
