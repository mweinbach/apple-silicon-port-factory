//! Win64 secure string adapters. The common operations use an explicit
//! error callback so even a nested call from a guest handler picks the
//! correct CRT. Wine 12.0-rc2 dlls/msvcrt/{msvcrt.h,errno.c,string.c,wcs.c},
//! copyright 1996 Marcus Meissner, 1996 Jukka Iivonen, 2000 Jon Griffiths,
//! LGPL-2.1-or-later. See THIRD_PARTY_NOTICES.md.

use crate::ucrt::string::{self, StringOp};
use std::ffi::c_void;

macro_rules! entries {
    ($invalid:path) => {
        pub(crate) unsafe extern "win64" fn strcpy_s(d: *mut u8, sz: usize, s: *const u8) -> i32 {
            string::checked_assign("strcpy_s", d, sz, s, StringOp::Copy, $invalid)
        }

        pub(crate) unsafe extern "win64" fn strcat_s(d: *mut u8, sz: usize, s: *const u8) -> i32 {
            string::checked_assign("strcat_s", d, sz, s, StringOp::Append, $invalid)
        }

        pub(crate) unsafe extern "win64" fn strncpy_s(
            d: *mut u8,
            sz: usize,
            s: *const u8,
            count: usize,
        ) -> i32 {
            string::checked_assign("strncpy_s", d, sz, s, StringOp::CopyN(count), $invalid)
        }

        pub(crate) unsafe extern "win64" fn strncat_s(
            d: *mut u8,
            sz: usize,
            s: *const u8,
            count: usize,
        ) -> i32 {
            string::checked_assign(
                "strncat_s",
                d,
                sz,
                s,
                StringOp::LegacyAppendN(count),
                $invalid,
            )
        }

        pub(crate) unsafe extern "win64" fn wcscpy_s(d: *mut u16, sz: usize, s: *const u16) -> i32 {
            string::checked_assign("wcscpy_s", d, sz, s, StringOp::Copy, $invalid)
        }

        pub(crate) unsafe extern "win64" fn wcscat_s(d: *mut u16, sz: usize, s: *const u16) -> i32 {
            string::checked_assign("wcscat_s", d, sz, s, StringOp::Append, $invalid)
        }

        pub(crate) unsafe extern "win64" fn wcsncpy_s(
            d: *mut u16,
            sz: usize,
            s: *const u16,
            count: usize,
        ) -> i32 {
            string::checked_assign("wcsncpy_s", d, sz, s, StringOp::CopyN(count), $invalid)
        }

        pub(crate) unsafe extern "win64" fn wcsncat_s(
            d: *mut u16,
            sz: usize,
            s: *const u16,
            count: usize,
        ) -> i32 {
            string::checked_assign(
                "wcsncat_s",
                d,
                sz,
                s,
                StringOp::LegacyAppendN(count),
                $invalid,
            )
        }

        pub(crate) unsafe extern "win64" fn strtok_s(
            s: *mut u8,
            delim: *const u8,
            ctx: *mut *mut u8,
        ) -> *mut u8 {
            string::checked_strtok_s(s, delim, ctx, $invalid)
        }

        pub(crate) unsafe extern "win64" fn wcstok_s(
            s: *mut u16,
            delim: *const u16,
            ctx: *mut *mut u16,
        ) -> *mut u16 {
            string::checked_wcstok_s(s, delim, ctx, $invalid)
        }

        pub(crate) unsafe extern "win64" fn strtok(s: *mut u8, delim: *const u8) -> *mut u8 {
            string::checked_strtok(s, delim, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _strnset_s(
            s: *mut u8,
            size: usize,
            c: i32,
            count: usize,
        ) -> i32 {
            string::checked_set("_strnset_s", s, size, c as u8, count, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _wcsset_s(s: *mut u16, size: usize, c: u16) -> i32 {
            string::checked_set("_wcsset_s", s, size, c, usize::MAX, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _wcsnset_s(
            s: *mut u16,
            size: usize,
            c: u16,
            count: usize,
        ) -> i32 {
            string::checked_set("_wcsnset_s", s, size, c, count, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _strlwr_s(s: *mut u8, sz: usize) -> i32 {
            _strlwr_s_l(s, sz, std::ptr::null_mut())
        }

        pub(crate) unsafe extern "win64" fn _strlwr_s_l(
            s: *mut u8,
            sz: usize,
            l: *mut c_void,
        ) -> i32 {
            string::checked_case_narrow(s, sz, l, false, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _strupr_s(s: *mut u8, sz: usize) -> i32 {
            _strupr_s_l(s, sz, std::ptr::null_mut())
        }

        pub(crate) unsafe extern "win64" fn _strupr_s_l(
            s: *mut u8,
            sz: usize,
            l: *mut c_void,
        ) -> i32 {
            string::checked_case_narrow(s, sz, l, true, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _wcslwr_s(s: *mut u16, sz: usize) -> i32 {
            _wcslwr_s_l(s, sz, std::ptr::null_mut())
        }

        pub(crate) unsafe extern "win64" fn _wcslwr_s_l(
            s: *mut u16,
            sz: usize,
            l: *mut c_void,
        ) -> i32 {
            string::checked_case_wide(s, sz, l, false, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _wcsupr_s(s: *mut u16, sz: usize) -> i32 {
            _wcsupr_s_l(s, sz, std::ptr::null_mut())
        }

        pub(crate) unsafe extern "win64" fn _wcsupr_s_l(
            s: *mut u16,
            sz: usize,
            l: *mut c_void,
        ) -> i32 {
            string::checked_case_wide(s, sz, l, true, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _strlwr(s: *mut u8) -> *mut u8 {
            _strlwr_l(s, std::ptr::null_mut())
        }

        pub(crate) unsafe extern "win64" fn _strlwr_l(s: *mut u8, l: *mut c_void) -> *mut u8 {
            _strlwr_s_l(s, usize::MAX, l);
            s
        }

        pub(crate) unsafe extern "win64" fn _strupr(s: *mut u8) -> *mut u8 {
            _strupr_l(s, std::ptr::null_mut())
        }

        pub(crate) unsafe extern "win64" fn _strupr_l(s: *mut u8, l: *mut c_void) -> *mut u8 {
            _strupr_s_l(s, usize::MAX, l);
            s
        }

        pub(crate) unsafe extern "win64" fn _wcslwr(s: *mut u16) -> *mut u16 {
            _wcslwr_l(s, std::ptr::null_mut())
        }

        pub(crate) unsafe extern "win64" fn _wcslwr_l(s: *mut u16, l: *mut c_void) -> *mut u16 {
            _wcslwr_s_l(s, usize::MAX, l);
            s
        }

        pub(crate) unsafe extern "win64" fn _wcsupr(s: *mut u16) -> *mut u16 {
            _wcsupr_l(s, std::ptr::null_mut())
        }

        pub(crate) unsafe extern "win64" fn _wcsupr_l(s: *mut u16, l: *mut c_void) -> *mut u16 {
            _wcsupr_s_l(s, usize::MAX, l);
            s
        }

        pub(crate) unsafe extern "win64" fn memcpy_s(
            d: *mut c_void,
            dsz: usize,
            s: *const c_void,
            n: usize,
        ) -> i32 {
            string::checked_memory("memcpy_s", d.cast::<u8>(), dsz, s.cast(), n, true, $invalid)
        }

        pub(crate) unsafe extern "win64" fn memmove_s(
            d: *mut c_void,
            dsz: usize,
            s: *const c_void,
            n: usize,
        ) -> i32 {
            string::checked_memory(
                "memmove_s",
                d.cast::<u8>(),
                dsz,
                s.cast(),
                n,
                false,
                $invalid,
            )
        }

        pub(crate) unsafe extern "win64" fn _memicmp_l(
            a: *const u8,
            b: *const u8,
            n: usize,
            l: *mut c_void,
        ) -> i32 {
            string::checked_memicmp(a, b, n, l, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _memicmp(a: *const u8, b: *const u8, n: usize) -> i32 {
            _memicmp_l(a, b, n, std::ptr::null_mut())
        }

        pub(crate) unsafe extern "win64" fn _stricmp(a: *const u8, b: *const u8) -> i32 {
            string::checked_strnicmp(a, b, i32::MAX as usize, std::ptr::null_mut(), $invalid)
        }

        pub(crate) unsafe extern "win64" fn _strnicmp(a: *const u8, b: *const u8, n: usize) -> i32 {
            string::checked_strnicmp(a, b, n, std::ptr::null_mut(), $invalid)
        }

        pub(crate) unsafe extern "win64" fn _stricmp_l(
            a: *const u8,
            b: *const u8,
            l: *mut c_void,
        ) -> i32 {
            string::checked_strnicmp(a, b, i32::MAX as usize, l, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _strnicmp_l(
            a: *const u8,
            b: *const u8,
            n: usize,
            l: *mut c_void,
        ) -> i32 {
            string::checked_strnicmp(a, b, n, l, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _wcsicmp(a: *const u16, b: *const u16) -> i32 {
            string::checked_wcsnicmp(a, b, usize::MAX, std::ptr::null_mut(), $invalid)
        }

        pub(crate) unsafe extern "win64" fn _wcsnicmp(
            a: *const u16,
            b: *const u16,
            n: usize,
        ) -> i32 {
            string::checked_wcsnicmp(a, b, n, std::ptr::null_mut(), $invalid)
        }

        pub(crate) unsafe extern "win64" fn _wcsicmp_l(
            a: *const u16,
            b: *const u16,
            l: *mut c_void,
        ) -> i32 {
            string::checked_wcsnicmp(a, b, usize::MAX, l, $invalid)
        }

        pub(crate) unsafe extern "win64" fn _wcsnicmp_l(
            a: *const u16,
            b: *const u16,
            n: usize,
            l: *mut c_void,
        ) -> i32 {
            string::checked_wcsnicmp(a, b, n, l, $invalid)
        }
    };
}

entries!(super::utility::legacy_invalid);

pub(crate) unsafe extern "win64" fn _strcmpi(a: *const u8, b: *const u8) -> i32 {
    _stricmp(a, b)
}

pub(crate) mod vc120 {
    use super::*;
    use crate::msvcrt::compat::msvcr120_invalid_parameter as invalid;
    entries!(invalid);

    pub(crate) unsafe extern "win64" fn _strset_s(s: *mut u8, size: usize, c: i32) -> i32 {
        string::checked_set("_strset_s", s, size, c as u8, usize::MAX, invalid)
    }

    pub(crate) unsafe extern "win64" fn wmemcpy_s(
        d: *mut u16,
        dsz: usize,
        s: *const u16,
        n: usize,
    ) -> i32 {
        string::checked_memory("wmemcpy_s", d, dsz, s, n, true, invalid)
    }

    pub(crate) unsafe extern "win64" fn wmemmove_s(
        d: *mut u16,
        dsz: usize,
        s: *const u16,
        n: usize,
    ) -> i32 {
        string::checked_memory("wmemmove_s", d, dsz, s, n, false, invalid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ucrt::{errno, runtime};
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
        // A nested call back into UCRT must still see its thread-local handler.
        string::memmove_s(null_mut(), 0, null(), 1) as u64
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

    struct Restore(usize, usize, i32);
    impl Drop for Restore {
        fn drop(&mut self) {
            unsafe {
                runtime::_set_thread_local_invalid_parameter_handler(self.1);
                runtime::_set_invalid_parameter_handler(self.0);
                errno::set(self.2);
            }
        }
    }

    // Wine 12.0-rc2 dlls/msvcrt/tests/string.c test_strcpy_s, test_strcat_s,
    // test_memcpy_s and test_memmove_s. A short destination retains the copied
    // suffix for a string, is zeroed for memcpy_s, and is untouched for a move.
    #[test]
    fn release_string_errors_use_process_callbacks_and_leave_the_expected_tail() {
        unsafe {
            PROCESS.store(0, Ordering::Relaxed);
            THREAD.store(0, Ordering::Relaxed);
            let _restore = Restore(
                runtime::_set_invalid_parameter_handler(process_error as *const () as usize),
                runtime::_set_thread_local_invalid_parameter_handler(
                    thread_error as *const () as usize,
                ),
                errno::get(),
            );
            type Copy = unsafe extern "win64" fn(*mut u8, usize, *const u8) -> i32;
            let mut errors = 0;
            for dll in [
                "msvcrt.dll",
                "msvcr80.dll",
                "msvcr90.dll",
                "msvcr100.dll",
                "msvcr110.dll",
                "msvcr120.dll",
            ] {
                let assign: Copy = std::mem::transmute(crate::lookup(dll, "strcpy_s").unwrap());
                let append: Copy = std::mem::transmute(crate::lookup(dll, "strcat_s").unwrap());
                type Memory =
                    unsafe extern "win64" fn(*mut c_void, usize, *const c_void, usize) -> i32;
                let copy: Memory = std::mem::transmute(crate::lookup(dll, "memcpy_s").unwrap());
                let move_bytes: Memory =
                    std::mem::transmute(crate::lookup(dll, "memmove_s").unwrap());
                let mut bytes = [b'X'; 10];
                let d = bytes.as_mut_ptr().add(1);
                assert_eq!(assign(d, 0, null()), errno::EINVAL);
                assert_eq!(bytes, [b'X'; 10]);
                assert_eq!(assign(d, 8, b"stoolong!\0".as_ptr()), errno::ERANGE);
                assert_eq!(&bytes, b"X\0toolongX");
                assert_eq!(assign(d, 8, b"smasma\0".as_ptr()), 0);
                assert_eq!(append(d, 8, b"sma\0".as_ptr()), errno::ERANGE);
                assert_eq!(&bytes, b"X\0masmasmX");
                assert_eq!(move_bytes(d.cast(), 0, null(), 1), errno::EINVAL);
                assert_eq!(&bytes, b"X\0masmasmX");
                assert_eq!(copy(d.cast(), 8, null(), 1), errno::EINVAL);
                assert_eq!(&bytes, b"X\0\0\0\0\0\0\0\0X");
                assert_eq!(copy(null_mut(), 0, null(), 0), 0);
                errors += 5;
                assert_eq!(PROCESS.load(Ordering::Relaxed), errors, "{dll}");
                assert_eq!(THREAD.load(Ordering::Relaxed), errors, "{dll}");
            }
            assert_eq!(string::strcpy_s(null_mut(), 0, null()), errno::EINVAL);
            assert_eq!(PROCESS.load(Ordering::Relaxed), errors);
            assert_eq!(THREAD.load(Ordering::Relaxed), errors + 1);
        }
    }

    #[test]
    fn counted_strings_keep_odd_wide_data_and_context_slots_bounded() {
        unsafe {
            let mut input = [0xabu8; 10];
            let mut output = [0xabu8; 10];
            let mut state = [0xabu8; 10];
            let dst = output.as_mut_ptr().add(1).cast::<u16>();
            let src = input.as_mut_ptr().add(1).cast::<u16>();
            let ctx = state.as_mut_ptr().add(1).cast::<*mut u16>();
            let delimiter = [44u16, 0];
            for (i, unit) in [97u16, 44, 98, 0].iter().copied().enumerate() {
                src.add(i).write_unaligned(unit);
            }
            for assign in [wcsncpy_s, vc120::wcsncpy_s, string::wcsncpy_s] {
                assert_eq!(assign(dst, 4, src, usize::MAX), 0);
                assert_eq!(output, input);
                assert_eq!(assign(dst, 2, src, usize::MAX), errno::STRUNCATE);
                assert_eq!(dst.read_unaligned(), 97);
                assert_eq!(dst.add(1).read_unaligned(), 0);
                assert_eq!(assign(null_mut(), 0, null(), 0), 0);
            }
            assert_eq!(vc120::wmemcpy_s(dst, 4, src, 4), 0);
            assert_eq!(wcstok_s(dst, delimiter.as_ptr(), ctx), dst);
            assert_eq!(ctx.read_unaligned(), dst.add(2));
            assert_eq!(
                vc120::wcstok_s(null_mut(), delimiter.as_ptr(), ctx),
                dst.add(2)
            );
            assert!(vc120::wcstok_s(null_mut(), delimiter.as_ptr(), ctx).is_null());
            assert_eq!(vc120::_wcsnset_s(dst, 4, 0x2603, 1), 0);
            assert_eq!(dst.read_unaligned(), 0x2603);
            for bytes in [input, output, state] {
                assert_eq!((bytes[0], bytes[9]), (0xab, 0xab));
            }
        }
    }
}
