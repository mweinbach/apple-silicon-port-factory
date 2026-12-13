//! Legacy Win64 collation and DBCS position checks. Reuse the locale and
//! code page selected by the caller while dispatching parameter failures
//! through that release's process handler, including nested calls.
//!
//! Wine 12.0-rc2 dlls/msvcrt/{mbcs,string,wcs,locale,errno}.c, Copyright
//! 1996, 1998 Marcus Meissner, 1996 Jukka Iivonen, 1997, 2000 Uwe Bonnes,
//! 1999 Alexandre Julliard, 2000 Jon Griffiths, LGPL-2.1-or-later.
//! Microsoft Learn strxfrm and _strnicoll specify the INT_MAX limit.

use crate::ucrt::locale;
use std::ffi::c_void;
use std::ptr::null_mut;

macro_rules! comparison {
    ($unit:ty, $plain:ident, $localized:ident, $checked:ident, $ignore:expr, $invalid:path) => {
        pub(crate) unsafe extern "win64" fn $plain(a: *const $unit, b: *const $unit) -> i32 {
            $localized(a, b, null_mut())
        }
        pub(crate) unsafe extern "win64" fn $localized(
            a: *const $unit,
            b: *const $unit,
            l: *mut c_void,
        ) -> i32 {
            locale::$checked(a, b, None, $ignore, l, $invalid)
        }
    };
    (bounded $unit:ty, $plain:ident, $localized:ident, $checked:ident, $ignore:expr, $invalid:path) => {
        pub(crate) unsafe extern "win64" fn $plain(
            a: *const $unit,
            b: *const $unit,
            n: usize,
        ) -> i32 {
            $localized(a, b, n, null_mut())
        }
        pub(crate) unsafe extern "win64" fn $localized(
            a: *const $unit,
            b: *const $unit,
            n: usize,
            l: *mut c_void,
        ) -> i32 {
            locale::$checked(a, b, Some(n), $ignore, l, $invalid)
        }
    };
}

macro_rules! transform {
    ($unit:ty, $plain:ident, $localized:ident, $checked:ident, $invalid:path) => {
        pub(crate) unsafe extern "win64" fn $plain(
            dst: *mut $unit,
            src: *const $unit,
            n: usize,
        ) -> usize {
            $localized(dst, src, n, null_mut())
        }
        pub(crate) unsafe extern "win64" fn $localized(
            dst: *mut $unit,
            src: *const $unit,
            n: usize,
            l: *mut c_void,
        ) -> usize {
            locale::$checked(dst, src, n, l, $invalid)
        }
    };
}

macro_rules! mb_compare {
    ($plain:ident, $localized:ident, $prefix:ident, $prefix_l:ident, $ignore:expr, $invalid:path) => {
        pub(crate) unsafe extern "win64" fn $plain(a: *const u8, b: *const u8) -> i32 {
            $localized(a, b, null_mut())
        }
        pub(crate) unsafe extern "win64" fn $localized(
            a: *const u8,
            b: *const u8,
            l: *mut c_void,
        ) -> i32 {
            $prefix_l(a, b, i32::MAX as usize, l)
        }
        pub(crate) unsafe extern "win64" fn $prefix(a: *const u8, b: *const u8, n: usize) -> i32 {
            $prefix_l(a, b, n, null_mut())
        }
        pub(crate) unsafe extern "win64" fn $prefix_l(
            a: *const u8,
            b: *const u8,
            n: usize,
            l: *mut c_void,
        ) -> i32 {
            locale::checked_mb_collate(a, b, n, n, $ignore, l, $invalid)
        }
    };
}

macro_rules! position {
    ($plain:ident, $localized:ident, $trail:expr, $invalid:path) => {
        pub(crate) unsafe extern "win64" fn $plain(start: *const u8, pos: *const u8) -> i32 {
            $localized(start, pos, null_mut())
        }
        pub(crate) unsafe extern "win64" fn $localized(
            start: *const u8,
            pos: *const u8,
            l: *mut c_void,
        ) -> i32 {
            locale::mb_position(start, pos, l, $trail, $invalid)
        }
    };
}

macro_rules! entries {
    ($invalid:path) => {
        comparison!(u8, strcoll, _strcoll_l, checked_narrow_coll, false, $invalid);
        comparison!(u8, _stricoll, _stricoll_l, checked_narrow_coll, true, $invalid);
        comparison!(bounded u8, _strncoll, _strncoll_l, checked_narrow_coll, false, $invalid);
        comparison!(bounded u8, _strnicoll, _strnicoll_l, checked_narrow_coll, true, $invalid);
        comparison!(u16, wcscoll, _wcscoll_l, checked_wide_coll, false, $invalid);
        comparison!(u16, _wcsicoll, _wcsicoll_l, checked_wide_coll, true, $invalid);
        comparison!(bounded u16, _wcsncoll, _wcsncoll_l, checked_wide_coll, false, $invalid);
        comparison!(bounded u16, _wcsnicoll, _wcsnicoll_l, checked_wide_coll, true, $invalid);
        transform!(u8, strxfrm, _strxfrm_l, checked_strxfrm, $invalid);
        transform!(u16, wcsxfrm, _wcsxfrm_l, checked_wcsxfrm, $invalid);
        mb_compare!(_mbscoll, _mbscoll_l, _mbsnbcoll, _mbsnbcoll_l, false, $invalid);
        mb_compare!(_mbsicoll, _mbsicoll_l, _mbsnbicoll, _mbsnbicoll_l, true, $invalid);
        position!(_ismbslead, _ismbslead_l, false, $invalid);
        position!(_ismbstrail, _ismbstrail_l, true, $invalid);
        pub(crate) unsafe extern "win64" fn _mbsbtype(s:*const u8,n:usize)->i32 {
            _mbsbtype_l(s,n,null_mut())
        }
        pub(crate) unsafe extern "win64" fn _mbsbtype_l(s:*const u8,n:usize,l:*mut c_void)->i32 {
            locale::checked_mbsbtype(s,n,l,$invalid)
        }
    };
}

entries!(super::utility::legacy_invalid);

pub(crate) mod vc120 {
    use super::*;
    use crate::msvcrt::compat::msvcr120_invalid_parameter;
    entries!(msvcr120_invalid_parameter);

    pub(crate) unsafe extern "win64" fn _configthreadlocale(flag: i32) -> i32 {
        locale::config_thread_locale(flag, msvcr120_invalid_parameter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ucrt::{errno, runtime};
    use std::ptr::null;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static PROCESS: AtomicUsize = AtomicUsize::new(0);
    static THREAD: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn process(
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
    unsafe extern "win64" fn thread(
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

    struct Restore(usize, usize, i32, *mut c_void);
    impl Drop for Restore {
        fn drop(&mut self) {
            unsafe {
                runtime::_set_thread_local_invalid_parameter_handler(self.1);
                runtime::_set_invalid_parameter_handler(self.0);
                locale::_free_locale(self.3);
                errno::set(self.2);
            }
        }
    }

    #[test]
    fn collation_rejects_oversized_counts_before_padding_and_preserves_the_calling_crt() {
        unsafe {
            let prior = errno::get();
            let c = locale::_create_locale(0, b"C\0".as_ptr());
            assert!(!c.is_null());
            let _restore = Restore(
                runtime::_set_invalid_parameter_handler(process as *const () as usize),
                runtime::_set_thread_local_invalid_parameter_handler(thread as *const () as usize),
                prior,
                c,
            );
            let huge = i32::MAX as usize + 1;
            let input = b"AbC\0".as_ptr();
            let wide = [65u16, 98, 67, 0];
            for v in 0..3 {
                let transform = [_strxfrm_l, vc120::_strxfrm_l, locale::_strxfrm_l][v];
                let wide_transform = [_wcsxfrm_l, vc120::_wcsxfrm_l, locale::_wcsxfrm_l][v];
                let prefix = [_strncoll_l, vc120::_strncoll_l, locale::_strncoll_l][v];
                let wide_prefix = [_wcsnicoll_l, vc120::_wcsnicoll_l, locale::_wcsnicoll_l][v];
                let bytes = [_mbsnbicoll_l, vc120::_mbsnbicoll_l, locale::_mbsnbicoll_l][v];
                let position = [_ismbslead_l, vc120::_ismbslead_l, locale::_ismbslead_l][v];
                let classify = [_mbsbtype_l, vc120::_mbsbtype_l, locale::_mbsbtype_l][v];
                let before = (
                    PROCESS.load(Ordering::Relaxed),
                    THREAD.load(Ordering::Relaxed),
                );
                let mut narrow = [0xcdu8; 7];
                let mut packed = [0xabu8; 12];
                let dest = narrow.as_mut_ptr().add(1);
                let units = packed.as_mut_ptr().add(1).cast::<u16>();
                assert_eq!(transform(null_mut(), input, 0, c), 3);
                assert_eq!(transform(dest, input, 2, c), 3);
                assert_eq!(&narrow[1..4], b"Ab\xcd");
                assert_eq!(transform(dest, input, 5, c), 3);
                assert_eq!(&narrow, b"\xcdAbC\0\0\xcd");
                assert_eq!(wide_transform(units, wide.as_ptr(), 5, c), 3);
                assert_eq!(packed, [0xab, 65, 0, 98, 0, 67, 0, 0, 0, 0, 0, 0xab]);
                assert_eq!(prefix(null(), null(), 0, c), 0);
                assert_eq!(wide_prefix(units, [97u16, 66, 99, 0].as_ptr(), 3, c), 0);
                assert_eq!(bytes(input, b"aBc\0".as_ptr(), 3, c), 0);
                let expected = (narrow, packed);
                errno::set(0);
                assert_eq!(transform(dest, input, huge, c), i32::MAX as usize);
                assert_eq!(errno::get(), errno::EINVAL);
                assert_eq!(
                    wide_transform(units, wide.as_ptr(), usize::MAX, c),
                    i32::MAX as usize
                );
                assert_eq!(prefix(input, input, huge, c), i32::MAX);
                assert_eq!(wide_prefix(units, units, huge, c), i32::MAX);
                assert_eq!(bytes(input, input, huge, c), i32::MAX);
                assert_eq!(position(input, null(), c), 0);
                assert_eq!(classify(null(), 0, c), -1);
                assert_eq!((narrow, packed), expected);
                let after = (
                    PROCESS.load(Ordering::Relaxed),
                    THREAD.load(Ordering::Relaxed),
                );
                assert_eq!(
                    (after.0 - before.0, after.1 - before.1),
                    if v == 2 { (0, 7) } else { (7, 0) }
                );
            }
        }
    }
}
