//! Win64 pre-UCRT integer conversion. The old DLLs use only the process
//! invalid-parameter handler. Call the common parser with that handler
//! explicitly so a nested guest call can still use UCRT's TLS override.
//!
//! Adapted from Wine 12.0-rc2 dlls/msvcrt/{string,wcs,errno}.c and
//! dlls/msvcrt/tests/string.c, Copyright 1996,1998 Marcus Meissner,
//! 1996 Jukka Iivonen, 1997,2000 Uwe Bonnes, 1999 Alexandre Julliard,
//! 2000 Jon Griffiths, LGPL-2.1-or-later. See THIRD_PARTY_NOTICES.md.

use super::utility::legacy_invalid as invalid;
use crate::ucrt::convert::{self, IntegerOutput};
use std::ffi::c_void;

macro_rules! parse {
    ($plain:ident, $localized:ident, $unit:ty, $get:ident, $result:ty) => {
        pub(crate) unsafe extern "win64" fn $plain(
            input: *const $unit,
            end: *mut *const $unit,
            base: i32,
        ) -> $result {
            $localized(input, end, base, std::ptr::null_mut())
        }

        pub(crate) unsafe extern "win64" fn $localized(
            input: *const $unit,
            end: *mut *const $unit,
            base: i32,
            locale: *mut c_void,
        ) -> $result {
            convert::parse_integer(
                input,
                end,
                base,
                |unit| convert::$get(unit, locale),
                <$result>::MIN != 0,
                <$result>::MAX as u64,
                stringify!($localized),
                Some(invalid),
            ) as $result
        }
    };
}

macro_rules! decimal {
    ($plain:ident, $localized:ident, $unit:ty, $parse:ident, $result:ty) => {
        pub(crate) unsafe extern "win64" fn $plain(input: *const $unit) -> $result {
            $localized(input, std::ptr::null_mut())
        }
        decimal!($localized, $unit, $parse, $result);
    };
    ($localized:ident, $unit:ty, $parse:ident, $result:ty) => {
        pub(crate) unsafe extern "win64" fn $localized(
            input: *const $unit,
            locale: *mut c_void,
        ) -> $result {
            $parse(input, std::ptr::null_mut(), 10, locale)
        }
    };
}

macro_rules! format_integer {
    ($plain:ident, $secure:ident, $value:ty, $unsigned:ty, $unit:ty, $policy:expr) => {
        pub(crate) unsafe extern "win64" fn $plain(
            v: $value,
            buf: *mut $unit,
            base: i32,
        ) -> *mut $unit {
            if $secure(v, buf, usize::MAX, base) == 0 {
                buf
            } else {
                std::ptr::null_mut()
            }
        }
        pub(crate) unsafe extern "win64" fn $secure(
            v: $value,
            buf: *mut $unit,
            size: usize,
            base: i32,
        ) -> i32 {
            let negative = base == 10 && (v as i128) < 0;
            let magnitude = if negative {
                (v as i64).unsigned_abs()
            } else {
                v as $unsigned as u64
            };
            convert::write_integer(
                magnitude,
                negative,
                buf,
                size,
                base,
                stringify!($secure),
                $policy,
            )
        }
    };
}

macro_rules! common {
    () => {
        use IntegerOutput::{Legacy, LegacyUnsigned64, LegacyUnsignedLong};

        parse!(strtol, _strtol_l, u8, narrow_int, i32);
        parse!(_strtoi64, _strtoi64_l, u8, narrow_int, i64);
        parse!(strtoul, _strtoul_l, u8, narrow_int, u32);
        parse!(_strtoui64, _strtoui64_l, u8, narrow_int, u64);
        parse!(wcstol, _wcstol_l, u16, wide_int, i32);
        parse!(_wcstoi64, _wcstoi64_l, u16, wide_int, i64);
        parse!(wcstoul, _wcstoul_l, u16, wide_int, u32);
        parse!(_wcstoui64, _wcstoui64_l, u16, wide_int, u64);
        decimal!(_atoi64, _atoi64_l, u8, _strtoi64_l, i64);
        decimal!(_wtoi, _wtoi_l, u16, _wcstol_l, i32);
        decimal!(_wtol, _wtol_l, u16, _wcstol_l, i32);
        decimal!(_wtoi64, _wtoi64_l, u16, _wcstoi64_l, i64);

        format_integer!(_itoa, _itoa_s, i32, u32, u8, Legacy(invalid));
        format_integer!(_ltoa, _ltoa_s, i32, u32, u8, Legacy(invalid));
        format_integer!(_ultoa, _ultoa_s, u32, u32, u8, LegacyUnsignedLong);
        format_integer!(_i64toa, _i64toa_s, i64, u64, u8, Legacy(invalid));
        format_integer!(
            _ui64toa,
            _ui64toa_s,
            u64,
            u64,
            u8,
            LegacyUnsigned64(invalid)
        );
        format_integer!(_itow, _itow_s, i32, u32, u16, Legacy(invalid));
        format_integer!(_ltow, _ltow_s, i32, u32, u16, Legacy(invalid));
        format_integer!(_ultow, _ultow_s, u32, u32, u16, LegacyUnsignedLong);
        format_integer!(_i64tow, _i64tow_s, i64, u64, u16, Legacy(invalid));
        format_integer!(
            _ui64tow,
            _ui64tow_s,
            u64,
            u64,
            u16,
            LegacyUnsigned64(invalid)
        );
    };
}

common!();
decimal!(_atoi_l, u8, _strtol_l, i32);
decimal!(_atol_l, u8, _strtol_l, i32);

// Wine MSVCR_VER 0 and tests/string.c test_atoi. Plain atoi and atol
// accumulate modulo 2^32 without setting ERANGE. Their _l variants clamp.
pub(crate) unsafe extern "win64" fn atoi(mut p: *const u8) -> i32 {
    if p.is_null() {
        return 0;
    }
    while crate::ucrt::string::_isspace_l(p.read().into(), std::ptr::null_mut()) != 0 {
        p = p.add(1);
    }
    let sign = p.read();
    if matches!(sign, b'+' | b'-') {
        p = p.add(1);
    }
    let mut value = 0i32;
    while p.read().is_ascii_digit() {
        value = value
            .wrapping_mul(10)
            .wrapping_add(i32::from(p.read() - b'0'));
        p = p.add(1);
    }
    if sign == b'-' {
        value.wrapping_neg()
    } else {
        value
    }
}

pub(crate) use atoi as atol;

pub(crate) mod vc120 {
    use super::{c_void, convert, IntegerOutput};
    use crate::msvcrt::compat::msvcr120_invalid_parameter as invalid;

    common!();
    parse!(strtoll, _strtoll_l, u8, narrow_int, i64);
    parse!(strtoimax, _strtoimax_l, u8, narrow_int, i64);
    parse!(strtoull, _strtoull_l, u8, narrow_int, u64);
    parse!(strtoumax, _strtoumax_l, u8, narrow_int, u64);
    parse!(wcstoll, _wcstoll_l, u16, wide_int, i64);
    parse!(wcstoimax, _wcstoimax_l, u16, wide_int, i64);
    parse!(wcstoull, _wcstoull_l, u16, wide_int, u64);
    parse!(wcstoumax, _wcstoumax_l, u16, wide_int, u64);
    decimal!(atoi, _atoi_l, u8, _strtol_l, i32);
    decimal!(atol, _atol_l, u8, _strtol_l, i32);
    decimal!(atoll, _atoll_l, u8, _strtoll_l, i64);
    decimal!(_wtoll, _wtoll_l, u16, _wcstoll_l, i64);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ucrt::{errno, runtime};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, Ordering};

    static GLOBAL: AtomicU32 = AtomicU32::new(0);
    static LOCAL: AtomicU32 = AtomicU32::new(0);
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
        GLOBAL.fetch_add(1, Ordering::Relaxed);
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
        LOCAL.fetch_add(1, Ordering::Relaxed);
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

    fn calls() -> (u32, u32) {
        (
            GLOBAL.load(Ordering::Relaxed),
            LOCAL.load(Ordering::Relaxed),
        )
    }

    #[test]
    fn integer_profiles_validate_with_the_owning_handler_and_preserve_output_bounds() {
        unsafe {
            let _restore = Restore(
                runtime::_set_invalid_parameter_handler(process as *const () as usize),
                runtime::_set_thread_local_invalid_parameter_handler(thread as *const () as usize),
                errno::get(),
            );
            for version in 0..3 {
                let before = calls();
                let check = |n| {
                    let expected = if version < 2 { (n, 0) } else { (0, n) };
                    assert_eq!(calls(), (before.0 + expected.0, before.1 + expected.1));
                };
                let read = [strtol, vc120::strtol, convert::strtol][version];
                let read_unsigned = [wcstoul, vc120::wcstoul, convert::wcstoul][version];
                let plain = [atoi, vc120::atoi, convert::atoi][version];
                let format = [_itoa_s, vc120::_itoa_s, convert::_itoa_s][version];
                let wide = [_i64tow_s, vc120::_i64tow_s, convert::_i64tow_s][version];
                let unsigned = [_ultoa_s, vc120::_ultoa_s, convert::_ultoa_s][version];
                let unsigned64 = [_ui64toa_s, vc120::_ui64toa_s, convert::_ui64toa_s][version];
                let input = b"-0x\0";
                let mut end_bytes = [0x7bu8; 10];
                let end = end_bytes.as_mut_ptr().add(1).cast::<*const u8>();
                errno::set(13);
                assert_eq!(
                    plain(b"4294967296\0".as_ptr()),
                    if version == 0 { 0 } else { i32::MAX }
                );
                assert_eq!(errno::get(), if version == 0 { 13 } else { 34 });
                errno::set(13);
                assert_eq!(read(input.as_ptr(), end, 0), 0);
                assert_eq!(
                    end.read_unaligned(),
                    input.as_ptr().add(if version == 2 { 2 } else { 0 })
                );
                assert_eq!(errno::get(), 13);
                let mut bytes = [0xabu8; 96];
                let digits = bytes.as_mut_ptr().add(1).cast::<u16>();
                for (i, c) in "-4294967296!\0".encode_utf16().enumerate() {
                    digits.add(i).write_unaligned(c)
                }
                let wide_end = end.cast::<*const u16>();
                assert_eq!(
                    read_unsigned(digits, wide_end, 10),
                    if version == 2 { u32::MAX } else { 1 }
                );
                assert_eq!(errno::get(), 34);
                assert_eq!(wide_end.read_unaligned(), digits.add(11));
                assert_eq!(wide(i64::MIN, digits, 21, 10), 0);
                for (i, c) in "-9223372036854775808\0".encode_utf16().enumerate() {
                    assert_eq!(digits.add(i).read_unaligned(), c)
                }
                assert_eq!(bytes[0], 0xab);
                assert_eq!(bytes[43], 0xab);
                check(0);
                end.write_unaligned(null());
                assert_eq!(read(input.as_ptr(), end, 1), 0);
                assert_eq!(errno::get(), 22);
                assert_eq!(
                    end.read_unaligned(),
                    if version == 2 { input.as_ptr() } else { null() }
                );
                assert_eq!((end_bytes[0], end_bytes[9]), (0x7b, 0x7b));
                check(1);
                assert_eq!(read(null(), null_mut(), 10), 0);
                assert_eq!(errno::get(), 22);
                check(2);
                for (v, n, expected) in [
                    (12345678, 4, b"\x00765".as_slice()),
                    (-12345678, 9, b"\x0087654321".as_slice()),
                ] {
                    bytes.fill(0xab);
                    assert_eq!(format(v, bytes.as_mut_ptr(), n, 10), 34);
                    assert_eq!(errno::get(), 34);
                    assert_eq!(&bytes[..n], expected);
                    assert_eq!(bytes[n], 0xab);
                }
                check(4);
                bytes.fill(0xab);
                assert_eq!(
                    unsigned64(44, bytes.as_mut_ptr(), 2, 10),
                    if version == 2 { 34 } else { 22 }
                );
                assert_eq!(bytes[0], if version == 2 { 0 } else { 0xab });
                check(5);
                assert_eq!(unsigned(5, null_mut(), 0, 10), 22);
                check(if version == 2 { 6 } else { 5 });
                assert_eq!(
                    format(99, bytes.as_mut_ptr(), 1, 1),
                    if version == 2 { 34 } else { 22 }
                );
                check(if version == 2 { 7 } else { 6 });
            }
        }
    }
}
