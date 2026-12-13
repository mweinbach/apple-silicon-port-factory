//! Checked Win64 conversions for the pre-UCRT release DLLs. Keep the
//! destination bounds and code page explicit when invoking the common
//! converters. An invalid operation must never select a UCRT TLS handler.
//!
//! Adapted from Wine 12.0-rc2 dlls/msvcrt/{mbcs,wcs,errno}.c and
//! dlls/msvcrt/tests/string.c. Copyright 1996,1998 Marcus Meissner,
//! 1996 Jukka Iivonen, 1997,2000 Uwe Bonnes, 1999 Alexandre Julliard,
//! 2000 Jon Griffiths, LGPL-2.1-or-later. See THIRD_PARTY_NOTICES.md.

use crate::ucrt::{convert, locale};
use std::ffi::c_void;
use std::ptr::null_mut;

macro_rules! string_pair {
    ($plain:ident,$localized:ident,$restart:ident,$restart_s:ident,$src:ty,$dst:ty,$convert:ident,$checked:ident,$invalid:path) => {
        pub(crate) unsafe extern "win64" fn $plain(
            ret: *mut usize,
            dst: *mut $dst,
            size: usize,
            src: *const $src,
            count: usize,
        ) -> i32 {
            $localized(ret, dst, size, src, count, null_mut())
        }

        pub(crate) unsafe extern "win64" fn $localized(
            ret: *mut usize,
            dst: *mut $dst,
            size: usize,
            src: *const $src,
            count: usize,
            loc: *mut c_void,
        ) -> i32 {
            convert::secure_convert(
                ret,
                dst,
                size,
                src,
                count,
                loc,
                Some($invalid),
                stringify!($plain),
                convert::$convert,
            )
        }

        pub(crate) unsafe extern "win64" fn $restart(
            dst: *mut $dst,
            src: *mut *const $src,
            count: usize,
            state: *mut u32,
        ) -> usize {
            convert::$convert(dst, src, count, state, locale::mb_cp(), Some($invalid))
        }

        pub(crate) unsafe extern "win64" fn $restart_s(
            ret: *mut usize,
            dst: *mut $dst,
            size: usize,
            src: *mut *const $src,
            count: usize,
            state: *mut u32,
        ) -> i32 {
            convert::$checked(ret, dst, size, src, count, state, Some($invalid))
        }
    };
}

macro_rules! entries {
    ($invalid:path) => {
        string_pair!(
            mbstowcs_s,
            _mbstowcs_s_l,
            mbsrtowcs,
            mbsrtowcs_s,
            u8,
            u16,
            mbsrtowcs_cp,
            mbsrtowcs_checked,
            $invalid
        );
        string_pair!(
            wcstombs_s,
            _wcstombs_s_l,
            wcsrtombs,
            wcsrtombs_s,
            u16,
            u8,
            wcsrtombs_cp,
            wcsrtombs_checked,
            $invalid
        );

        pub(crate) unsafe extern "win64" fn _wctomb_s_l(
            ret: *mut i32,
            dst: *mut u8,
            size: usize,
            unit: u16,
            loc: *mut c_void,
        ) -> i32 {
            convert::wctomb_checked(ret, dst, size, unit, loc, $invalid)
        }

        pub(crate) unsafe extern "win64" fn wctomb_s(
            ret: *mut i32,
            dst: *mut u8,
            size: usize,
            unit: u16,
        ) -> i32 {
            _wctomb_s_l(ret, dst, size, unit, null_mut())
        }

        pub(crate) unsafe extern "win64" fn wcrtomb_s(
            ret: *mut usize,
            dst: *mut u8,
            size: usize,
            unit: u16,
            state: *mut u32,
        ) -> i32 {
            // Legacy mbstate_t is an int. The old single-character
            // converter clears it even when called with a pending lead.
            if !state.is_null() {
                state.write_unaligned(0);
            }
            let mut n = -1;
            let result = wctomb_s(&mut n, dst, size, unit);
            if !ret.is_null() {
                ret.write_unaligned(n as usize);
            }
            result
        }
    };
}
entries!(super::utility::legacy_invalid);

pub(crate) mod vc120 {
    use super::*;
    entries!(crate::msvcrt::compat::msvcr120_invalid_parameter);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ucrt::errno::{self, EILSEQ, STRUNCATE};

    struct Context(*mut c_void, *mut c_void, i32);
    impl Drop for Context {
        fn drop(&mut self) {
            unsafe {
                locale::_free_locale(self.0);
                locale::_free_locale(self.1);
                errno::set(self.2);
            }
        }
    }

    #[test]
    fn secure_conversion_distinguishes_sizing_bounded_writes_and_complete_codepoints() {
        unsafe {
            let prior = errno::get();
            let c = locale::_create_locale(2, b"C\0".as_ptr());
            let utf = locale::_create_locale(2, b".UTF8\0".as_ptr());
            assert!(!c.is_null() && !utf.is_null());
            let _restore = Context(c, utf, prior);
            for version in 0..3 {
                let decode = [_mbstowcs_s_l, vc120::_mbstowcs_s_l, convert::_mbstowcs_s_l][version];
                let encode = [_wcstombs_s_l, vc120::_wcstombs_s_l, convert::_wcstombs_s_l][version];
                let mut count_slot = [0xceu8; 10];
                let count = count_slot.as_mut_ptr().add(1).cast::<usize>();
                let mut dst = [0xabu8; 16];
                let units = dst.as_mut_ptr().add(1).cast::<u16>();
                let mut bytes = [0xcdu8; 10];
                let buf = bytes.as_mut_ptr().add(1);
                let text = "A\u{1f680}B\0";
                let input = text.as_ptr();

                // An explicit count is in output units, and a size query
                // ignores that count. Do not inspect an invalid suffix.
                assert_eq!(decode(count, null_mut(), 0, input, 1, utf), 0);
                assert_eq!(count.read_unaligned(), 5);
                assert_eq!(decode(count, units, 7, b"A\xff\0".as_ptr(), 1, utf), 0);
                assert_eq!(
                    (units.read_unaligned(), units.add(1).read_unaligned()),
                    (65, 0)
                );
                assert_eq!(count.read_unaligned(), 2);
                let wide = [65u16, 0xffff, 0];
                assert_eq!(encode(count, buf, 8, wide.as_ptr(), 1, c), 0);
                assert_eq!(&bytes[1..3], b"A\0");
                assert_eq!(count.read_unaligned(), 2);

                assert_eq!(decode(count, units, 3, input, usize::MAX, utf), STRUNCATE);
                assert_eq!(count.read_unaligned(), 2);
                assert_eq!(units.add(1).read_unaligned(), 0);
                assert_eq!(decode(count, units, 7, input, 3, utf), 0);
                assert_eq!(count.read_unaligned(), 4);
                assert_eq!(units.add(1).read_unaligned(), 0xd83d);
                assert_eq!(units.add(2).read_unaligned(), 0xde80);
                assert_eq!(encode(count, buf, 5, units, usize::MAX, utf), STRUNCATE);
                assert_eq!(&bytes[1..3], b"A\0");
                assert_eq!(count.read_unaligned(), 2);
                assert_eq!(encode(count, buf, 8, units, 5, utf), 0);
                assert_eq!(count.read_unaligned(), 6);
                assert_eq!(&bytes[1..6], &text.as_bytes()[..5]);
                assert_eq!(bytes[6], 0);

                // Wine's C-locale size query counts all wide units. An
                // actual conversion rejects unrepresentable units.
                let expected = if version == 2 { (EILSEQ, 0) } else { (0, 3) };
                let result = encode(count, null_mut(), 0, wide.as_ptr(), 1, c);
                assert_eq!((result, count.read_unaligned()), expected);
                assert_eq!(encode(count, buf, 8, wide.as_ptr(), 2, c), EILSEQ);
                assert_eq!((buf.read(), count.read_unaligned()), (0, 0));
                assert_eq!((count_slot[0], count_slot[9]), (0xce, 0xce));
                assert_eq!((dst[0], dst[15]), (0xab, 0xab));
                assert_eq!((bytes[0], bytes[9]), (0xcd, 0xcd));
            }
        }
    }
}
