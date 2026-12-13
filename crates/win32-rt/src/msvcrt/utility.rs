//! CRT-specific validation for the shared search, sort and allocation
//! implementations. Signatures follow the Win64 search.h, search_s.h,
//! stdlib.h and malloc.h declarations. Dispatch rules adapted from Wine
//! 12.0-rc2 dlls/msvcrt/{errno,heap,misc}.c, copyright 2000 Jon Griffiths,
//! LGPL-2.1-or-later.

use crate::ucrt::{convert, env, heap, runtime};
use std::ffi::c_void;

// Only UCRT honors the per-thread override. Earlier releases use the
// process handler. Before VC8 the default returns to the caller.
pub(crate) fn legacy_invalid(_: &str) {
    unsafe {
        super::_invalid_parameter(std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, 0);
    }
}

macro_rules! functions {
    ($invalid:path) => {
        pub(crate) unsafe extern "win64" fn rand_s(out: *mut u32) -> i32 {
            convert::rand_s_with(out, $invalid)
        }

        pub(crate) unsafe extern "win64" fn qsort(
            base: *mut c_void,
            count: usize,
            width: usize,
            compare: usize,
        ) {
            convert::sort_with(base, count, width, compare, None, $invalid)
        }

        pub(crate) unsafe extern "win64" fn qsort_s(
            base: *mut c_void,
            count: usize,
            width: usize,
            compare: usize,
            context: *mut c_void,
        ) {
            convert::sort_with(base, count, width, compare, Some(context), $invalid)
        }

        pub(crate) unsafe extern "win64" fn bsearch(
            key: *const c_void,
            base: *const c_void,
            count: usize,
            width: usize,
            compare: usize,
        ) -> *mut c_void {
            convert::binary_search(key, base, count, width, compare, None, $invalid)
        }

        pub(crate) unsafe extern "win64" fn bsearch_s(
            key: *const c_void,
            base: *const c_void,
            count: usize,
            width: usize,
            compare: usize,
            context: *mut c_void,
        ) -> *mut c_void {
            convert::binary_search(key, base, count, width, compare, Some(context), $invalid)
        }

        pub(crate) unsafe extern "win64" fn _lfind(
            key: *const u8,
            base: *const u8,
            count: *mut u32,
            width: u32,
            compare: usize,
        ) -> *mut u8 {
            convert::linear_search(
                key,
                base,
                count,
                width as usize,
                compare,
                None,
                false,
                $invalid,
            )
        }

        pub(crate) unsafe extern "win64" fn _lfind_s(
            key: *const u8,
            base: *const u8,
            count: *mut u32,
            width: usize,
            compare: usize,
            context: *mut c_void,
        ) -> *mut u8 {
            convert::linear_search(
                key,
                base,
                count,
                width,
                compare,
                Some(context),
                false,
                $invalid,
            )
        }

        pub(crate) unsafe extern "win64" fn _lsearch(
            key: *const u8,
            base: *mut u8,
            count: *mut u32,
            width: u32,
            compare: usize,
        ) -> *mut u8 {
            convert::linear_search(
                key,
                base,
                count,
                width as usize,
                compare,
                None,
                true,
                $invalid,
            )
        }

        pub(crate) unsafe extern "win64" fn _heapwalk(entry: *mut c_void) -> i32 {
            heap::heapwalk_impl(entry, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _msize(p: *mut c_void) -> usize {
            heap::msize_impl(p, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _expand(p: *mut c_void, size: usize) -> *mut c_void {
            heap::expand_impl(p, size, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _aligned_malloc(
            size: usize,
            align: usize,
        ) -> *mut c_void {
            heap::aligned_malloc_impl(size, align, 0, false, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _aligned_offset_malloc(
            size: usize,
            align: usize,
            offset: usize,
        ) -> *mut c_void {
            heap::aligned_malloc_impl(size, align, offset, false, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _aligned_realloc(
            p: *mut c_void,
            size: usize,
            align: usize,
        ) -> *mut c_void {
            heap::aligned_realloc_impl(p, size, align, 0, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _aligned_offset_realloc(
            p: *mut c_void,
            size: usize,
            align: usize,
            offset: usize,
        ) -> *mut c_void {
            heap::aligned_realloc_impl(p, size, align, offset, $invalid)
        }
    };
}

functions!(legacy_invalid);

// Pre-VC8 _chdir and _wchdir use the error mapping without the newer
// validation callback. See Wine 12.0-rc2 dlls/msvcrt/dir.c.
pub(crate) unsafe extern "win64" fn _chdir(path: *const u8) -> i32 {
    env::chdir_impl(path, |_| {})
}

pub(crate) unsafe extern "win64" fn _wchdir(path: *const u16) -> i32 {
    env::wchdir_impl(path, |_| {})
}

pub(crate) unsafe extern "win64" fn _set_error_mode(mode: i32) -> i32 {
    runtime::legacy_set_error_mode(mode)
}

pub(crate) mod vc120 {
    use super::*;
    use crate::msvcrt::compat::msvcr120_invalid_parameter as invalid;

    functions!(invalid);

    pub(crate) unsafe extern "win64" fn _chdir(path: *const u8) -> i32 {
        env::chdir_impl(path, invalid)
    }

    pub(crate) unsafe extern "win64" fn _wchdir(path: *const u16) -> i32 {
        env::wchdir_impl(path, invalid)
    }

    pub(crate) unsafe extern "win64" fn _set_error_mode(mode: i32) -> i32 {
        runtime::set_error_mode_impl(mode, invalid)
    }

    pub(crate) unsafe extern "win64" fn _lsearch_s(
        key: *const u8,
        base: *mut u8,
        count: *mut u32,
        width: usize,
        compare: usize,
        context: *mut c_void,
    ) -> *mut u8 {
        convert::linear_search(
            key,
            base,
            count,
            width,
            compare,
            Some(context),
            true,
            invalid,
        )
    }

    pub(crate) unsafe extern "win64" fn _aligned_recalloc(
        p: *mut c_void,
        count: usize,
        size: usize,
        align: usize,
    ) -> *mut c_void {
        heap::aligned_recalloc_impl(p, count, size, align, 0, invalid)
    }

    pub(crate) unsafe extern "win64" fn _aligned_offset_recalloc(
        p: *mut c_void,
        count: usize,
        size: usize,
        align: usize,
        offset: usize,
    ) -> *mut c_void {
        heap::aligned_recalloc_impl(p, count, size, align, offset, invalid)
    }

    pub(crate) unsafe extern "win64" fn _aligned_msize(
        p: *mut c_void,
        align: usize,
        offset: usize,
    ) -> usize {
        heap::aligned_msize_impl(p, align, offset, invalid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ucrt::errno;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, Ordering};

    static PROCESS: AtomicU32 = AtomicU32::new(0);
    static THREAD: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn process_error(
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        PROCESS.fetch_add(1, Ordering::Relaxed);
        0
    }

    unsafe extern "win64" fn thread_error(
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        THREAD.fetch_add(1, Ordering::Relaxed);
        0
    }

    unsafe extern "win64" fn compare(
        context: u64,
        a: u64,
        b: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let a = (a as *const u16).read_unaligned();
        let b = (b as *const u16).read_unaligned();
        if context == 0x12345678fedcba98 {
            (i32::from(a) - i32::from(b)) as u64
        } else {
            1
        }
    }

    #[test]
    fn legacy_errors_consult_the_process_handler_only() {
        unsafe {
            PROCESS.store(0, Ordering::Relaxed);
            THREAD.store(0, Ordering::Relaxed);
            let saved = errno::get();
            let process =
                runtime::_set_invalid_parameter_handler(process_error as *const () as usize);
            let thread = runtime::_set_thread_local_invalid_parameter_handler(
                thread_error as *const () as usize,
            );
            let a = _aligned_malloc(12, 3);
            let b = vc120::_aligned_offset_recalloc(null_mut(), 1, 8, 16, 8);
            let c = _msize(null_mut());
            let d = vc120::_set_error_mode(4);
            let e = rand_s(null_mut());
            let f = vc120::bsearch_s(null(), null(), 1, 1, 0, null_mut());
            let g = _lfind_s(null(), null(), null_mut(), 0, 0, null_mut());
            vc120::qsort(null_mut(), 0, 0, 0);
            let h = _heapwalk(null_mut());
            let i = vc120::_heapwalk(null_mut());
            runtime::_set_invalid_parameter_handler(process);
            runtime::_set_thread_local_invalid_parameter_handler(thread);
            assert!(a.is_null() && b.is_null() && f.is_null() && g.is_null());
            assert_eq!((c, d, e), (usize::MAX, -1, errno::EINVAL));
            assert_eq!((h, i), (-6, -6));
            assert_eq!(PROCESS.load(Ordering::Relaxed), 10);
            assert_eq!(THREAD.load(Ordering::Relaxed), 0);
            assert_eq!(errno::get(), errno::EINVAL);
            errno::set(saved);
        }
    }

    #[test]
    fn null_chdir_selects_the_correct_generation_without_changing_any_directory() {
        unsafe {
            PROCESS.store(0, Ordering::Relaxed);
            THREAD.store(0, Ordering::Relaxed);
            let saved = errno::get();
            let dos = errno::__doserrno().read_unaligned();
            let process =
                runtime::_set_invalid_parameter_handler(process_error as *const () as usize);
            let thread = runtime::_set_thread_local_invalid_parameter_handler(
                thread_error as *const () as usize,
            );
            for (dll, expected) in [
                ("crtdll.dll", 0),
                ("msvcrt.dll", 0),
                ("msvcr80.dll", 2),
                ("msvcr120.dll", 4),
            ] {
                for name in ["_chdir", "_wchdir"] {
                    if dll == "crtdll.dll" && name == "_wchdir" {
                        continue;
                    }
                    let entry = crate::lookup(dll, name).unwrap();
                    errno::_set_doserrno(5);
                    errno::set(0);
                    let result = if name == "_chdir" {
                        let call: unsafe extern "win64" fn(*const u8) -> i32 =
                            std::mem::transmute(entry);
                        call(null())
                    } else {
                        let call: unsafe extern "win64" fn(*const u16) -> i32 =
                            std::mem::transmute(entry);
                        call(null())
                    };
                    assert_eq!(result, -1);
                    assert_eq!(errno::get(), errno::EINVAL);
                    assert_eq!(errno::__doserrno().read_unaligned(), 0);
                }
                assert_eq!(PROCESS.load(Ordering::Relaxed), expected);
                assert_eq!(THREAD.load(Ordering::Relaxed), 0);
            }
            runtime::_set_invalid_parameter_handler(process);
            runtime::_set_thread_local_invalid_parameter_handler(thread);
            errno::_set_doserrno(dos);
            errno::set(saved);
        }
    }

    #[test]
    fn unsupported_process_heapwalk_preserves_the_cursor_and_reports_enosys() {
        let saved = errno::get();
        for dll in ["msvcrt.dll", "crtdll.dll", "msvcr80.dll", "msvcr120.dll"] {
            unsafe {
                type Walk = unsafe extern "win64" fn(*mut c_void) -> i32;
                let walk: Walk = std::mem::transmute(crate::lookup(dll, "_heapwalk").unwrap());
                let mut bytes = [0x9cu8; 26];
                bytes[1..9].fill(0);
                let original = bytes;
                errno::set(0);
                assert_eq!(walk(bytes.as_mut_ptr().add(1).cast()), -5);
                assert_eq!(errno::get(), errno::ENOSYS);
                assert_eq!(bytes, original);
            }
        }
        errno::set(saved);
    }

    #[test]
    fn secure_comparators_preserve_context_and_unaligned_array_counts() {
        unsafe {
            let ctx = 0x12345678fedcba98usize as *mut c_void;
            let cmp = compare as *const () as usize;
            let mut array = [0xa5u8, 9, 0, 2, 0, 7, 0, 0xff, 0xff, 0xa5];
            let base = array.as_mut_ptr().add(1);
            let mut counts = [0xc5u8; 6];
            let count = counts.as_mut_ptr().add(1).cast::<u32>();
            count.write_unaligned(3);
            let key = 5u16.to_ne_bytes();
            let inserted = vc120::_lsearch_s(key.as_ptr(), base, count, 2, cmp, ctx);
            assert_eq!(inserted, base.add(6));
            assert_eq!(counts, [0xc5, 4, 0, 0, 0, 0xc5]);
            assert_eq!(_lfind_s(key.as_ptr(), base, count, 2, cmp, ctx), inserted);
            qsort_s(base.cast(), 4, 2, cmp, ctx);
            assert_eq!(array, [0xa5, 2, 0, 5, 0, 7, 0, 9, 0, 0xa5]);
            let found = vc120::bsearch_s(key.as_ptr().cast(), base.cast(), 4, 2, cmp, ctx);
            assert_eq!(found, base.add(2).cast());
        }
    }

    #[test]
    fn versioned_recalloc_preserves_offset_and_zeroes_the_extension() {
        unsafe {
            let p = _aligned_offset_malloc(21, 32, 7);
            assert!(!p.is_null());
            assert_eq!((p as usize + 7) % 32, 0);
            let old = vc120::_aligned_msize(p, 32, 7);
            assert!(old >= 21);
            p.cast::<u8>().write_bytes(0x7e, 21);
            let q = vc120::_aligned_offset_recalloc(p, 1, old + 31, 32, 7);
            assert!(!q.is_null());
            assert_eq!((q as usize + 7) % 32, 0);
            assert_eq!(std::slice::from_raw_parts(q.cast::<u8>(), 21), &[0x7e; 21]);
            assert_eq!(
                std::slice::from_raw_parts(q.cast::<u8>().add(old), 31),
                &[0; 31]
            );
            heap::_aligned_free(q);
        }
    }
}
