//! Pre-UCRT floating conversions. Dialect, result codes and errno rules
//! adapted from Wine 12.0-rc2 dlls/msvcrt/{string,wcs}.c, copyright
//! 1996,1998 Marcus Meissner, 1996 Jukka Iivonen, 1997,2000 Uwe Bonnes,
//! 1999 Alexandre Julliard, 2000 Jon Griffiths.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::ucrt::{convert, cvt, errno, locale, string};
use std::ffi::c_void;
use std::ptr::{null, null_mut};

type Locale = *mut c_void;

unsafe fn invalid(old: bool, name: &str) {
    errno::set(errno::EINVAL);
    if old {
        super::_invalid_parameter(null(), null(), null(), 0, 0);
    } else {
        super::compat::msvcr120_invalid_parameter(name);
    }
}

// Use the shared decimal scanner and preserve the exact count of original
// input code units. Pre-140 CRTs accept a Fortran D exponent but stop at
// the x in a hexadecimal prefix, and do not recognize infinity or NaN.
unsafe fn decimal<T: Copy + Into<u32>>(
    input: *const T,
    end: *mut *const T,
    separator: &[T],
    is_space: impl Fn(T) -> bool,
) -> (f64, bool) {
    let mut radix = [0u32; 8];
    let len = separator.len().min(radix.len());
    for (out, &unit) in radix.iter_mut().zip(separator) {
        *out = unit.into();
    }
    let unit = |i: usize| {
        let c = input.add(i).read_unaligned();
        match c.into() {
            0x44 | 0x64 => 0x45,                          // D,d
            0x58 | 0x78 | 0x49 | 0x69 | 0x4e | 0x6e => 0, // X,x,I,i,N,n
            n if n >= 128 && is_space(c) => 0x20,
            n => n,
        }
    };
    let (value, consumed, range) = convert::scan_float_with_dec(&unit, &radix[..len]);
    if !end.is_null() {
        end.write_unaligned(input.add(consumed));
    }
    (value, range)
}

unsafe fn narrow(input: *const u8, end: *mut *const u8, loc: Locale) -> (f64, bool) {
    decimal(input, end, locale::numeric_decimal_narrow(loc), |b| {
        string::_isspace_l(i32::from(b), loc) != 0
    })
}

unsafe fn parse<T: Copy + Into<u32>>(
    input: *const T,
    end: *mut *const T,
    loc: Locale,
    old: bool,
    wide: bool,
) -> f64 {
    // strtod_helper clears errno only for the unversioned narrow entry
    // points that have no explicit error-status output.
    if old && !wide {
        errno::set(0);
    }
    if input.is_null() {
        if !end.is_null() {
            end.write_unaligned(null());
        }
        invalid(old, if wide { "wcstod" } else { "strtod" });
        return 0.0;
    }
    let (value, range) = if wide {
        decimal(
            input.cast::<u16>(),
            end.cast::<*const u16>(),
            locale::numeric_decimal_wide(loc),
            |w| locale::_iswspace_l(w, loc) != 0,
        )
    } else {
        narrow(input.cast(), end.cast(), loc)
    };
    if range {
        errno::set(errno::ERANGE);
    }
    value
}

fn single(number: f64) -> f32 {
    let value = number as f32;
    if number != 0.0 && number.is_finite() && (value == 0.0 || value.is_infinite()) {
        errno::set(errno::ERANGE);
    }
    value
}

macro_rules! from_text {
    ($unit:ty, $wide:expr, $name:ident, $localized:ident, $simple:ident, $simple_l:ident) => {
        pub(crate) unsafe extern "win64" fn $name(s: *const $unit, end: *mut *const $unit) -> f64 {
            $localized(s, end, null_mut())
        }
        pub(crate) unsafe extern "win64" fn $localized(
            s: *const $unit,
            end: *mut *const $unit,
            loc: Locale,
        ) -> f64 {
            parse(s, end, loc, OLD, $wide)
        }
        pub(crate) unsafe extern "win64" fn $simple(s: *const $unit) -> f64 {
            $localized(s, null_mut(), null_mut())
        }
        pub(crate) unsafe extern "win64" fn $simple_l(s: *const $unit, loc: Locale) -> f64 {
            $localized(s, null_mut(), loc)
        }
    };
}

// _CRT_DOUBLE and _CRT_FLOAT each consist of a single scalar. Their
// conversion status, including a subnormal result, is separate from errno.
macro_rules! into_scalar {
    ($name:ident, $t:ty) => {
        pub(crate) unsafe extern "win64" fn $name(out: *mut $t, s: *const u8, loc: Locale) -> i32 {
            if out.is_null() || s.is_null() {
                invalid(OLD, stringify!($name));
                return errno::EINVAL;
            }
            let (number, range) = narrow(s, null_mut(), loc);
            let value = number as $t;
            out.write_unaligned(value);
            if value.is_infinite() {
                3 // _OVERFLOW
            } else if (number != 0.0 || range) && value.abs() < <$t>::MIN_POSITIVE {
                4 // _UNDERFLOW
            } else {
                0
            }
        }
    };
}

macro_rules! conversions {
    () => {
        from_text!(u8, false, strtod, _strtod_l, atof, _atof_l);
        from_text!(u16, true, wcstod, _wcstod_l, _wtof, _wtof_l);
        into_scalar!(_atodbl_l, f64);
        into_scalar!(_atoflt_l, f32);

        pub(crate) unsafe extern "win64" fn _atodbl(out: *mut f64, s: *const u8) -> i32 {
            _atodbl_l(out, s, null_mut())
        }

        // _LDOUBLE is the x87 ten-byte encoding. A C long double passed or
        // returned as a scalar on Win64 instead uses binary64.
        pub(crate) unsafe extern "win64" fn _atoldbl(out: *mut u8, s: *const u8) -> i32 {
            _atoldbl_l(out, s, null_mut())
        }
        pub(crate) unsafe extern "win64" fn _atoldbl_l(
            out: *mut u8,
            s: *const u8,
            loc: Locale,
        ) -> i32 {
            if OLD && (out.is_null() || s.is_null()) {
                invalid(true, "_atoldbl_l");
                return errno::EINVAL;
            }
            cvt::legacy_atoldbl(out, s, loc)
        }
        pub(crate) unsafe extern "win64" fn __STRINGTOLD(
            out: *mut u8,
            end: *mut *const u8,
            s: *const u8,
            flags: i32,
        ) -> i32 {
            if OLD && (out.is_null() || s.is_null()) {
                if !end.is_null() {
                    end.write_unaligned(s);
                }
                invalid(true, "__STRINGTOLD");
                return 4;
            }
            cvt::string_to_ldouble(out, end, s, flags, null_mut())
        }
    };
}

pub(crate) mod pre80 {
    use super::*;
    const OLD: bool = true;
    conversions!();
}

pub(crate) mod vc120 {
    use super::*;
    const OLD: bool = false;
    conversions!();

    pub(crate) unsafe extern "win64" fn __STRINGTOLD_L(
        out: *mut u8,
        end: *mut *const u8,
        s: *const u8,
        flags: i32,
        loc: Locale,
    ) -> i32 {
        cvt::string_to_ldouble(out, end, s, flags, loc)
    }

    pub(crate) unsafe extern "win64" fn _atoflt(out: *mut f32, s: *const u8) -> i32 {
        _atoflt_l(out, s, null_mut())
    }

    pub(crate) unsafe extern "win64" fn _strtof_l(
        s: *const u8,
        end: *mut *const u8,
        loc: Locale,
    ) -> f32 {
        single(_strtod_l(s, end, loc))
    }
    pub(crate) unsafe extern "win64" fn strtof(s: *const u8, end: *mut *const u8) -> f32 {
        _strtof_l(s, end, null_mut())
    }
    pub(crate) unsafe extern "win64" fn _wcstof_l(
        s: *const u16,
        end: *mut *const u16,
        loc: Locale,
    ) -> f32 {
        single(_wcstod_l(s, end, loc))
    }
    pub(crate) unsafe extern "win64" fn wcstof(s: *const u16, end: *mut *const u16) -> f32 {
        _wcstof_l(s, end, null_mut())
    }
}

// Wine 12.0-rc2 dlls/msvcrt/math.c, copyright 2000 Jon Griffiths,
// LGPL-2.1-or-later. Legacy _gcvt is a %g conversion, unlike the UCRT's
// Fortran G output. Its exponent width follows _set_output_format.
pub(crate) unsafe extern "win64" fn gcvt_s(
    dst: *mut u8,
    size: usize,
    value: f64,
    digits: i32,
) -> i32 {
    use crate::ucrt::printf;
    if dst.is_null() {
        errno::set(errno::EINVAL);
        return errno::EINVAL;
    }
    if digits >= 0 && (digits as usize) < size {
        let va = [digits as u64, value.to_bits()];
        let flags = printf::STANDARD_SNPRINTF_BEHAVIOR
            | printf::LEGACY_MSVCRT_COMPATIBILITY
            | super::exponent_flags();
        let len = printf::__stdio_common_vsprintf(
            flags,
            dst,
            size,
            b"%.*g\0".as_ptr(),
            null_mut(),
            va.as_ptr().cast(),
        );
        // The result must fit with the terminator even for exact fills.
        if len >= 0 && (len as usize) < size {
            return 0;
        }
    }
    if size != 0 {
        dst.write_unaligned(0);
    }
    errno::set(errno::ERANGE);
    errno::ERANGE
}
crate::win64_bridge!(fn gcvt_s(*mut u8, usize, f64, i32) -> i32);

pub(crate) unsafe extern "win64" fn gcvt(value: f64, digits: i32, dst: *mut u8) -> *mut u8 {
    if dst.is_null() || digits < 0 {
        errno::set(if dst.is_null() {
            errno::EINVAL
        } else {
            errno::ERANGE
        });
        return null_mut();
    }
    if gcvt_s(dst, usize::MAX, value, digits) == 0 {
        dst
    } else {
        null_mut()
    }
}
crate::win64_bridge!(fn gcvt(f64, i32, *mut u8) -> *mut u8);

pub(crate) const _gcvt: *const () = crate::bridge_entry!(gcvt);
pub(crate) const _gcvt_s: *const () = crate::bridge_entry!(gcvt_s);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_gcvt_observes_precision_exponent_width_and_capacity_including_nul() {
        unsafe {
            let saved = errno::get();
            let mode = crate::msvcrt::_set_output_format(0);
            let mut bytes = [0xceu8; 24];
            let dst = bytes.as_mut_ptr().add(1);
            assert_eq!(gcvt(123456.0, 1, dst), dst);
            assert_eq!(&bytes[1..8], b"1e+005\0");
            assert_eq!(gcvt_s(dst, 6, 123456.0, 1), errno::ERANGE);
            assert_eq!(bytes[1], 0);
            assert_eq!(bytes[0], 0xce);
            assert_eq!(bytes[8], 0xce);
            crate::msvcrt::_set_output_format(1);
            assert_eq!(gcvt_s(dst, 6, 123456.0, 1), 0);
            assert_eq!(&bytes[1..7], b"1e+05\0");
            bytes[1] = b'x';
            assert!(gcvt(42.0, -1, dst).is_null());
            assert_eq!(bytes[1], b'x');
            assert_eq!(errno::get(), errno::ERANGE);
            assert!(gcvt(1.0, 1, null_mut()).is_null());
            assert_eq!(errno::get(), errno::EINVAL);
            crate::msvcrt::_set_output_format(mode);
            errno::set(saved);
        }
    }

    #[test]
    fn old_strtod_ends_at_hex_prefix_and_observes_d_exponents() {
        unsafe {
            let saved = errno::get();
            for dll in ["msvcrt.dll", "msvcr120.dll", "crtdll.dll"] {
                type Read = unsafe extern "win64" fn(*const u8, *mut *const u8) -> f64;
                let read: Read = std::mem::transmute(crate::lookup(dll, "strtod").unwrap());
                for (text, expected, units) in [
                    (&b" -123D-1x\0"[..], -12.3, 8),
                    (b"0x1p4\0", 0.0, 1),
                    (b"  +Inf\0", 0.0, 0),
                    (b"nan(2)\0", 0.0, 0),
                    (b"3D+?\0", 3.0, 1),
                ] {
                    let mut bytes = [0xaau8; 10];
                    let end = bytes.as_mut_ptr().add(1).cast::<*const u8>();
                    errno::set(37);
                    assert_eq!(read(text.as_ptr(), end), expected);
                    assert_eq!(end.read_unaligned(), text.as_ptr().add(units));
                    assert_eq!((bytes[0], bytes[9]), (0xaa, 0xaa));
                    assert_eq!(errno::get(), if dll == "msvcr120.dll" { 37 } else { 0 });
                }
            }
            assert_eq!(convert::strtod(b"0x1p4\0".as_ptr(), null_mut()), 16.0);
            assert_eq!(pre80::strtod(null(), null_mut()), 0.0);
            assert_eq!(errno::get(), errno::EINVAL);
            assert!(vc120::strtof(b"5D40\0".as_ptr(), null_mut()).is_infinite());
            assert_eq!(errno::get(), errno::ERANGE);
            errno::set(saved);
        }
    }

    #[test]
    fn wide_decimal_uses_the_supplied_locale_and_unaligned_code_units() {
        unsafe {
            let saved = errno::get();
            let de = locale::_create_locale(4, b"de-DE\0".as_ptr());
            assert!(!de.is_null());
            let mut bytes = [0xabu8; 20];
            let input = bytes.as_mut_ptr().add(1).cast::<u16>();
            for (i, w) in "1,25d2q\0".encode_utf16().enumerate() {
                input.add(i).write_unaligned(w);
            }
            let mut end = null();
            errno::set(31);
            assert_eq!(pre80::_wcstod_l(input, &mut end, de), 125.0);
            assert_eq!(end, input.add(6).cast_const());
            assert_eq!(errno::get(), 31);
            assert_eq!(vc120::_wcstof_l(input, null_mut(), de), 125.0);
            locale::_free_locale(de);
            errno::set(saved);
        }
    }

    #[test]
    fn scalar_and_extended_results_use_different_layouts_and_status_codes() {
        unsafe {
            let saved = errno::get();
            errno::set(17);
            let mut raw = [0xadu8; 12];
            let out = raw.as_mut_ptr().add(1);
            assert_eq!(pre80::_atodbl(out.cast(), b"23D2\0".as_ptr()), 0);
            assert_eq!(out.cast::<f64>().read_unaligned(), 2300.0);
            assert_eq!(
                pre80::_atoflt_l(out.cast(), b"-7D50\0".as_ptr(), null_mut()),
                3
            );
            assert_eq!(out.cast::<f32>().read_unaligned(), f32::NEG_INFINITY);
            assert_eq!(vc120::_atoflt(out.cast(), b"1d-40\0".as_ptr()), 4);
            assert!(out.cast::<f32>().read_unaligned().is_subnormal());
            assert_eq!(errno::get(), 17);
            let input = b"-1d0tail\0".as_ptr();
            let mut end = null();
            for dll in ["msvcrt.dll", "msvcr120.dll"] {
                type Read =
                    unsafe extern "win64" fn(*mut u8, *mut *const u8, *const u8, i32) -> i32;
                let read: Read = std::mem::transmute(crate::lookup(dll, "__STRINGTOLD").unwrap());
                assert_eq!(read(out, &mut end, input, 0), 0);
                assert_eq!(end, input.add(4));
                assert_eq!(out.cast::<u64>().read_unaligned(), 1 << 63);
                assert_eq!(out.add(8).cast::<u16>().read_unaligned(), 0xbfff);
                assert_eq!((raw[0], raw[11]), (0xad, 0xad));
                assert_eq!(read(out, &mut end, input.add(4), 0), 4);
                assert_eq!(end, input.add(4));
            }
            errno::set(saved);
        }
    }
}
