//! Win64 C++ runtime overloads used by the VC8–12 release DLLs. The
//! integer overloads handle the C++03 literal 0 separately from function
//! pointers. In particular, the new-handler overload always clears the
//! sized allocation handler, irrespective of the integer's value.

use crate::misc::vcruntime140 as vcrt;
use crate::ucrt::runtime;
use std::ffi::c_void;

use std::sync::atomic::{AtomicUsize, Ordering};

// The VC11 and VC12 PPL callbacks are process-wide within their own CRT.
// A handler may replace itself while processing the report.
static UNOBSERVED: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];

pub(crate) unsafe extern "win64" fn set_unobserved<const SLOT: usize>(handler: usize) {
    UNOBSERVED[SLOT].store(handler, Ordering::Release);
}

unsafe fn notify_unobserved<const SLOT: usize>() {
    let handler = UNOBSERVED[SLOT].load(Ordering::Acquire);
    if handler != 0 {
        crate::call_guest8(handler, 0, 0, 0, 0, 0, 0, 0, 0);
    }
}

pub(crate) unsafe extern "win64" fn report_unobserved<const SLOT: usize>() -> ! {
    const PF_FASTFAIL_AVAILABLE: u32 = 23;
    const STATUS_FATAL_APP_EXIT: u32 = 0x4000_0015;
    notify_unobserved::<SLOT>();
    if crate::kernel32::sysinfo::IsProcessorFeaturePresent(PF_FASTFAIL_AVAILABLE) != 0 {
        crate::msvcrt::startup::fast_fail_invalid_arg(report_unobserved::<SLOT> as *const ());
    }
    crate::process::exit_process(STATUS_FATAL_APP_EXIT)
}

pub(crate) unsafe extern "win64" fn reset_new(_literal: i32) -> usize {
    runtime::_set_new_handler(0)
}

pub(crate) unsafe extern "win64" fn reset_terminate(literal: i32) -> usize {
    if literal == 0 {
        runtime::set_terminate(0)
    } else {
        0
    }
}

pub(crate) unsafe extern "win64" fn reset_unexpected(literal: i32) -> usize {
    if literal == 0 {
        vcrt::set_unexpected(0)
    } else {
        0
    }
}

pub(crate) unsafe extern "win64" fn reset_translator(literal: i32) -> usize {
    if literal == 0 {
        vcrt::_set_se_translator(0)
    } else {
        0
    }
}

// In the x64 release runtimes all three checks reduce to ptr != NULL.
// They neither read the range nor invoke or probe the callback. These
// are different APIs from the kernel IsBad*Ptr checks.
pub(crate) unsafe extern "win64" fn validate_read(p: *const c_void, _size: u32) -> i32 {
    i32::from(!p.is_null())
}

pub(crate) unsafe extern "win64" fn validate_write(p: *mut c_void, _size: u32) -> i32 {
    i32::from(!p.is_null())
}

pub(crate) unsafe extern "win64" fn validate_execute(callback: usize) -> i32 {
    i32::from(callback != 0)
}

// A destructor may call into other guest frames. Only an exception that
// escapes them reaches this filter, while second-pass unwinds skip it.
unsafe extern "win64" fn dtor_filter(
    record: *mut crate::unwind::ExceptionRecord,
    _frame: u64,
    context: *mut crate::unwind::Context,
    _dispatcher: *mut crate::unwind::DispatcherContext,
) -> u32 {
    use crate::unwind::{
        EXCEPTION_COLLIDED_UNWIND, EXCEPTION_EXIT_UNWIND, EXCEPTION_TARGET_UNWIND,
        EXCEPTION_UNWINDING,
    };
    const UNWIND: u32 = EXCEPTION_UNWINDING
        | EXCEPTION_EXIT_UNWIND
        | EXCEPTION_TARGET_UNWIND
        | EXCEPTION_COLLIDED_UNWIND;
    if !record.is_null() && std::ptr::addr_of!((*record).flags).read_unaligned() & UNWIND == 0 {
        let mut info: [*mut c_void; 2] = [record.cast(), context.cast()];
        vcrt::__FrameUnwindFilter(info.as_mut_ptr().cast());
    }
    1 // ExceptionContinueSearch
}

// The VC8–10 unwind helpers dispatch through the guest exception path.
// __CxxCallUnwind{DelDtor,StdDelDtor,Dtor} share one two-slot x64 body.
// __CxxCallUnwindVecDtor uses a 64-bit stride but a 32-bit count.
pub(crate) unsafe extern "win64" fn unwind_dtor(callback: usize, object: *mut c_void) {
    let mut frame = crate::unwind::EhHostFrame::new(dtor_filter, std::ptr::null_mut());
    let _guard = frame.push();
    crate::call_guest8_seh(callback, object as u64, 0, 0, 0, 0, 0, 0, 0);
}

pub(crate) unsafe extern "win64" fn unwind_vector(
    callback: usize,
    object: *mut c_void,
    stride: usize,
    count: u32,
    destructor: usize,
) {
    let mut frame = crate::unwind::EhHostFrame::new(dtor_filter, std::ptr::null_mut());
    let _guard = frame.push();
    crate::call_guest8_seh(
        callback,
        object as u64,
        stride as u64,
        count as u64,
        destructor as u64,
        0,
        0,
        0,
        0,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unobserved_exception_handlers_are_scoped_and_reentrant() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn report() {
            CALLS.fetch_add(1, Ordering::Relaxed);
            set_unobserved::<0>(0);
        }
        unsafe {
            let previous = UNOBSERVED
                .each_ref()
                .map(|slot| slot.swap(0, Ordering::AcqRel));
            let name = "?_SetUnobservedExceptionHandler@details@Concurrency@@YAXP6AXXZ@Z";
            assert!(crate::lookup("msvcr100.dll", name).is_none());
            let vc11: unsafe extern "win64" fn(usize) =
                std::mem::transmute(crate::lookup("msvcr110.dll", name).unwrap());
            let vc12: unsafe extern "win64" fn(usize) =
                std::mem::transmute(crate::lookup("msvcr120.dll", name).unwrap());
            vc11(report as *const () as usize);
            vc12(0);
            notify_unobserved::<1>();
            assert_eq!(CALLS.load(Ordering::Relaxed), 0);
            notify_unobserved::<0>();
            notify_unobserved::<0>();
            assert_eq!(CALLS.load(Ordering::Relaxed), 1);
            vc11(previous[0]);
            vc12(previous[1]);
        }
    }

    #[test]
    fn integer_handlers_clear_only_the_matching_slot() {
        unsafe {
            let old = runtime::_set_new_handler(0x7000);
            assert_eq!(reset_new(-1), 0x7000);
            assert_eq!(runtime::_set_new_handler(old), 0);
            type Set = unsafe extern "win64" fn(usize) -> usize;
            type Reset = unsafe extern "win64" fn(i32) -> usize;
            for (setter, reset) in [
                (runtime::set_terminate as Set, reset_terminate as Reset),
                (vcrt::set_unexpected as Set, reset_unexpected as Reset),
                (vcrt::_set_se_translator as Set, reset_translator as Reset),
            ] {
                let previous = setter(0x1234);
                assert_eq!(reset(1), 0);
                assert_eq!(reset(-1), 0);
                assert_eq!(reset(0), 0x1234);
                assert_eq!(setter(previous), 0);
            }
        }
    }

    #[test]
    fn release_checks_are_non_null_predicates_and_do_not_probe_memory() {
        unsafe {
            for n in [0, 1, u32::MAX] {
                assert_eq!(validate_read(std::ptr::null(), n), 0);
                assert_eq!(validate_read(1usize as *const c_void, n), 1);
                assert_eq!(validate_write(std::ptr::null_mut(), n), 0);
                assert_eq!(validate_write(1usize as *mut c_void, n), 1);
            }
            assert_eq!(validate_execute(0), 0);
            assert_eq!(validate_execute(usize::MAX), 1);
            let compat = "?_ValidateExecute@@YAHP6GHXZ@Z";
            assert_eq!(
                crate::lookup("msvcr100.dll", compat),
                Some(validate_execute as *const ())
            );
            assert!(crate::lookup("msvcr110.dll", compat).is_none());
        }
    }

    #[test]
    fn unwind_filter_visits_first_pass_only() {
        unsafe {
            let mut record: crate::unwind::ExceptionRecord = std::mem::zeroed();
            record.code = 0xe0434352; // CLR v4
            let counter = vcrt::__processing_throw();
            let old = counter.read_unaligned();
            counter.write_unaligned(2);
            let pass =
                |rec: &mut _| dtor_filter(rec, 0, std::ptr::null_mut(), std::ptr::null_mut());
            assert_eq!(pass(&mut record), 1);
            assert_eq!(counter.read_unaligned(), 1);
            record.flags = crate::unwind::EXCEPTION_UNWINDING;
            assert_eq!(pass(&mut record), 1);
            assert_eq!(counter.read_unaligned(), 1);
            counter.write_unaligned(old);
        }
    }

    #[test]
    fn unwind_callbacks_preserve_unaligned_receiver_and_vector_widths() {
        unsafe extern "win64" fn single(receiver: *mut u8) {
            receiver.cast::<u64>().write_unaligned(0x1234);
        }
        unsafe extern "win64" fn vector(receiver: *mut u8, stride: usize, count: u32, dtor: usize) {
            receiver
                .cast::<[usize; 3]>()
                .write_unaligned([stride, count as usize, dtor]);
        }
        unsafe {
            let mut buf = [0xa5u8; 26];
            let p = buf.as_mut_ptr().add(1);
            let code = single as *const () as usize;
            unwind_dtor(code, p.cast());
            assert_eq!(p.cast::<u64>().read_unaligned(), 0x1234);
            unwind_vector(
                vector as *const () as usize,
                p.cast(),
                0x1_0000_0020,
                u32::MAX,
                code,
            );
            assert_eq!(
                p.cast::<[usize; 3]>().read_unaligned(),
                [0x1_0000_0020, u32::MAX as usize, code]
            );
            assert_eq!((buf[0], buf[25]), (0xa5, 0xa5));
            assert!(crate::lookup("msvcr110.dll", "__CxxCallUnwindDtor").is_none());
        }
    }
}
