//! NTDLL's numeric CRT. Its conversions have different overflow and error
//! handling from UCRT's, even when the Win64 signatures match.
//!
//! Adapted from Wine 12.0-rc2, dlls/ntdll/{string,wcstring,thread,math}.c,
//! ntdll.spec and tests/string.c. Copyright 1996, 2000, 2003, 2021 Alexandre
//! Julliard, 2000 Jon Griffiths, 2003 Thomas Mertes.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::ucrt::errno::{EINVAL, ERANGE};
use std::cell::Cell;

// Both int and long are 32 bits. Wine aliases labs to abs. Reuse the exact
// addresses already registered for Win64 XMM argument and result handling.
pub use crate::ucrt::convert::{abs, abs as labs};
pub use crate::ucrt::math::{atan, atan2, ceil, cos, fabs, floor, log, pow, sin, sqrt, tan};

// NTDLL has its own thread error cell. Wine reserves TEB TLS slot 16, which
// this runtime's TlsAlloc can hand to an application. Keep the cell separate
// from both caller-owned slots and the UCRT invalid-parameter/errno state.
thread_local! {
    static ERRNO: Cell<i32> = const { Cell::new(0) };
}

pub unsafe extern "win64" fn _errno() -> *mut i32 {
    ERRNO.with(Cell::as_ptr)
}

// The narrow and wide NTDLL character tables only classify whitespace
// through U+00FF. NBSP is included only by the wide table.
unsafe fn skip_sign<T: Copy + Into<u16>>(mut s: *const T) -> (*const T, bool) {
    loop {
        match s.read_unaligned().into() {
            9..=13 | 0x20 => s = s.add(1),
            0xa0 if std::mem::size_of::<T>() == 2 => s = s.add(1),
            0x2b => return (s.add(1), false),
            0x2d => return (s.add(1), true),
            _ => return (s, false),
        }
    }
}

// atoi/_wtoi accept only ASCII decimal digits and deliberately wrap. Taking
// the low 32 bits after this computation also gives the Win64 long result.
unsafe fn decimal<T: Copy + Into<u16>>(s: *const T) -> i64 {
    if s.is_null() {
        return 0;
    }
    let (mut p, negative) = skip_sign(s);
    let mut value = 0i64;
    while let digit @ 0x30..=0x39 = p.read_unaligned().into() {
        value = value.wrapping_mul(10).wrapping_add(i64::from(digit - 0x30));
        p = p.add(1);
    }
    if negative {
        value.wrapping_neg()
    } else {
        value
    }
}

pub unsafe extern "win64" fn _atoi64(s: *const u8) -> i64 {
    decimal(s)
}

pub unsafe extern "win64" fn atoi(s: *const u8) -> i32 {
    decimal(s) as i32
}

pub unsafe extern "win64" fn _wtoi64(s: *const u16) -> i64 {
    decimal(s)
}

pub unsafe extern "win64" fn _wtoi(s: *const u16) -> i32 {
    decimal(s) as i32
}

pub use self::{_wtoi as _wtol, atoi as atol};

fn digit(c: u16) -> Option<u16> {
    match c {
        0x30..=0x39 => Some(c - 0x30),
        0x41..=0x5a => Some(c - 0x41 + 10),
        0x61..=0x7a => Some(c - 0x61 + 10),
        0x0660.. => {
            // Wine's wctoint accepts this subset of decimal digits, including
            // the zero of an octal/hex prefix, but no full-width letters.
            const ZEROS: &[u16] = &[
                0x0660, 0x06f0, 0x0966, 0x09e6, 0x0a66, 0x0ae6, 0x0b66, 0x0c66, 0x0ce6, 0x0d66,
                0x0e50, 0x0ed0, 0x0f20, 0x1040, 0x17e0, 0x1810, 0xff10,
            ];
            let d = c - ZEROS[ZEROS.partition_point(|&z| z <= c) - 1];
            (d < 10).then_some(d)
        }
        _ => None,
    }
}

unsafe fn parse<T: Copy + Into<u16>>(
    s: *const T,
    end: *mut *const T,
    mut base: i32,
    max: u64,
    signed: bool,
) -> u64 {
    // Invalid bases leave the end pointer untouched. No digits, even after
    // an accepted "0x" prefix, leave it pointing to the original input.
    if base != 0 && !(2..=36).contains(&base) {
        return 0;
    }
    if !end.is_null() {
        end.write_unaligned(s);
    }
    if s.is_null() {
        return 0;
    }
    let (mut p, negative) = skip_sign(s);
    if matches!(base, 0 | 16) && digit(p.read_unaligned().into()) == Some(0) {
        if matches!(p.add(1).read_unaligned().into(), 0x58 | 0x78) {
            base = 16;
            p = p.add(2);
        } else if base == 0 {
            base = 8;
        }
    }
    if base == 0 {
        base = 10;
    }

    // Saturate the magnitude, then apply the sign even on unsigned overflow.
    // Keep scanning all valid digits after reaching the limit.
    let limit = max + u64::from(signed && negative);
    let start = p;
    let mut value = 0u64;
    while let Some(d) = digit(p.read_unaligned().into()) {
        if i32::from(d) >= base {
            break;
        }
        value = value
            .saturating_mul(base as u64)
            .saturating_add(u64::from(d))
            .min(limit);
        p = p.add(1);
    }
    if !end.is_null() && p != start {
        end.write_unaligned(p);
    }
    if negative {
        value.wrapping_neg()
    } else {
        value
    }
}

pub unsafe extern "win64" fn strtol(s: *const u8, end: *mut *const u8, base: i32) -> i32 {
    parse(s, end, base, i32::MAX as u64, true) as i32
}

pub unsafe extern "win64" fn strtoul(s: *const u8, end: *mut *const u8, base: i32) -> u32 {
    parse(s, end, base, u32::MAX as u64, false) as u32
}

pub unsafe extern "win64" fn wcstol(s: *const u16, end: *mut *const u16, base: i32) -> i32 {
    parse(s, end, base, i32::MAX as u64, true) as i32
}

pub unsafe extern "win64" fn wcstoul(s: *const u16, end: *mut *const u16, base: i32) -> u32 {
    parse(s, end, base, u32::MAX as u64, false) as u32
}

pub unsafe extern "win64" fn _wcstoi64(s: *const u16, end: *mut *const u16, base: i32) -> i64 {
    parse(s, end, base, i64::MAX as u64, true) as i64
}

pub unsafe extern "win64" fn _wcstoui64(s: *const u16, end: *mut *const u16, base: i32) -> u64 {
    parse(s, end, base, u64::MAX, false)
}

// Capacity includes the terminator and is measured in output code units.
// _s failures return an error number directly and never call UCRT's invalid
// parameter handler. The unsized APIs even accept base 37 (Wine tests).
unsafe fn write_number<T: Copy + From<u8>>(
    mut value: u64,
    negative: bool,
    out: *mut T,
    capacity: Option<usize>,
    radix: i32,
    cast: impl Fn(u32) -> T,
) -> i32 {
    if out.is_null() || capacity == Some(0) {
        return EINVAL;
    }
    if radix < 2 || (capacity.is_some() && radix > 36) {
        out.write_unaligned(T::from(0));
        return EINVAL;
    }

    // 64 binary digits or at most 20 signed decimal characters, plus NUL.
    let mut buf = [T::from(0); 65];
    let mut pos = 64;
    loop {
        let mut d = (value % radix as u64) as u32;
        if std::mem::size_of::<T>() == 2 {
            d = u32::from(d as u16);
        }
        pos -= 1;
        buf[pos] = cast(d + u32::from(if d < 10 { b'0' } else { b'a' - 10 }));
        value /= radix as u64;
        if value == 0 {
            break;
        }
    }
    if negative {
        pos -= 1;
        buf[pos] = T::from(b'-');
    }
    let text = &buf[pos..];
    if capacity.is_some_and(|size| text.len() > size) {
        out.write_unaligned(T::from(0));
        return ERANGE;
    }
    for (i, &unit) in text.iter().enumerate() {
        out.add(i).write_unaligned(unit);
    }
    0
}

macro_rules! number_output {
    ($plain:ident, $secure:ident, $int:ty, $unsigned:ty, $unit:ty) => {
        pub unsafe extern "win64" fn $plain(
            value: $int,
            out: *mut $unit,
            radix: i32,
        ) -> *mut $unit {
            let negative = radix == 10 && (value as i128) < 0;
            let n = if negative {
                (value as i64).unsigned_abs()
            } else {
                value as $unsigned as u64
            };
            if write_number(n, negative, out, None, radix, |c| c as $unit) == 0 {
                out
            } else {
                std::ptr::null_mut()
            }
        }
        pub unsafe extern "win64" fn $secure(
            value: $int,
            out: *mut $unit,
            size: usize,
            radix: i32,
        ) -> i32 {
            let negative = radix == 10 && (value as i128) < 0;
            let n = if negative {
                (value as i64).unsigned_abs()
            } else {
                value as $unsigned as u64
            };
            write_number(n, negative, out, Some(size), radix, |c| c as $unit)
        }
    };
}

number_output!(_itoa, _itoa_s, i32, u32, u8);
number_output!(_itow, _itow_s, i32, u32, u16);
number_output!(_ultoa, _ultoa_s, u32, u32, u8);
number_output!(_ultow, _ultow_s, u32, u32, u16);
number_output!(_i64toa, _i64toa_s, i64, u64, u8);
number_output!(_i64tow, _i64tow_s, i64, u64, u16);
number_output!(_ui64toa, _ui64toa_s, u64, u64, u8);
number_output!(_ui64tow, _ui64tow_s, u64, u64, u16);

pub use self::{_itoa as _ltoa, _itoa_s as _ltoa_s, _itow as _ltow, _itow_s as _ltow_s};

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn numeric_names_match_direct_win64_entries() {
        macro_rules! check {
            ($signature:ty => $($name:ident),+) => {$({
                let f: $signature = $name;
                let name = stringify!($name);
                let direct = crate::ntdll::EXPORTS.iter().find(|e| e.name == name).unwrap();
                assert_eq!(direct.ptr.0, f as *const (), "{name}");
                assert_eq!(crate::lookup("ntdll.dll", name), Some(f as *const ()), "{name}");
            })+};
        }
        macro_rules! output {
            ($v:ty, $c:ty, $name:ident, $secure:ident) => {
                check!(unsafe extern "win64" fn($v, *mut $c, i32) -> *mut $c => $name);
                check!(unsafe extern "win64" fn($v, *mut $c, usize, i32) -> i32 => $secure);
            };
        }
        output!(i32, u8, _itoa, _itoa_s);
        output!(i32, u8, _ltoa, _ltoa_s);
        output!(i32, u16, _itow, _itow_s);
        output!(i32, u16, _ltow, _ltow_s);
        output!(u32, u8, _ultoa, _ultoa_s);
        output!(u32, u16, _ultow, _ultow_s);
        output!(i64, u8, _i64toa, _i64toa_s);
        output!(i64, u16, _i64tow, _i64tow_s);
        output!(u64, u8, _ui64toa, _ui64toa_s);
        output!(u64, u16, _ui64tow, _ui64tow_s);
        check!(unsafe extern "win64" fn() -> *mut i32 => _errno);
        check!(unsafe extern "win64" fn(i32) -> i32 => abs, labs);
        check!(unsafe extern "win64" fn(*const u8) -> i32 => atoi, atol);
        check!(unsafe extern "win64" fn(*const u8) -> i64 => _atoi64);
        check!(unsafe extern "win64" fn(*const u16) -> i32 => _wtoi, _wtol);
        check!(unsafe extern "win64" fn(*const u16) -> i64 => _wtoi64);
        check!(unsafe extern "win64" fn(*const u8, *mut *const u8, i32) -> i32 => strtol);
        check!(unsafe extern "win64" fn(*const u8, *mut *const u8, i32) -> u32 => strtoul);
        check!(unsafe extern "win64" fn(*const u16, *mut *const u16, i32) -> i32 => wcstol);
        check!(unsafe extern "win64" fn(*const u16, *mut *const u16, i32) -> i64 => _wcstoi64);
        check!(unsafe extern "win64" fn(*const u16, *mut *const u16, i32) -> u64 => _wcstoui64);
        check!(extern "win64" fn(f64) -> f64 => atan, ceil, cos, fabs, floor, log, sin, sqrt, tan);
        check!(extern "win64" fn(f64, f64) -> f64 => atan2, pow);
    }

    #[test]
    fn math_aliases_preserve_xmm_dispatch_and_width() {
        for name in [
            "atan", "atan2", "ceil", "cos", "fabs", "floor", "log", "pow", "sin", "sqrt", "tan",
        ] {
            let address = crate::lookup("ntdll.dll", name).unwrap();
            assert_eq!(Some(address), crate::lookup("ucrtbase.dll", name));
            assert!(
                crate::pure_float_math_fns().contains(&(address as usize)),
                "{name}"
            );
            assert!(
                !crate::plain_builtin_fns().contains(&(address as usize)),
                "{name}"
            );
        }
        assert_eq!(atan2(1.0, 0.0), std::f64::consts::FRAC_PI_2);
        assert_eq!(pow(2.0, -3.0), 0.125);
        assert_eq!(fabs(-0.0).to_bits(), 0);
        assert!(sqrt(-1.0).is_nan());
        unsafe {
            assert_eq!(abs(i32::MIN), i32::MIN);
            assert_eq!(labs(-42), 42);
        }
    }

    #[test]
    fn errno_is_thread_local_and_independent_of_ucrt() {
        unsafe {
            let p = _errno();
            let saved = p.read_unaligned();
            let ucrt = crate::ucrt::errno::_errno();
            let saved_ucrt = ucrt.read_unaligned();
            assert_ne!(p, ucrt);
            p.write_unaligned(0x1234);
            assert_eq!(_errno(), p);
            assert_eq!(p.read_unaligned(), 0x1234);
            let other = std::thread::spawn(|| {
                let initial = _errno().read_unaligned();
                _errno().write_unaligned(0x5678);
                (initial, _errno().read_unaligned())
            })
            .join()
            .unwrap();
            assert_eq!(other, (0, 0x5678));
            assert_eq!(strtol(b"999999999999\0".as_ptr(), null_mut(), 10), i32::MAX);
            assert_eq!(_itoa_s(1, null_mut(), 4, 10), EINVAL);
            assert_eq!(p.read_unaligned(), 0x1234);
            assert_eq!(ucrt.read_unaligned(), saved_ucrt);
            p.write_unaligned(saved);
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    #[test]
    fn decimal_wraps_and_stops_before_non_ascii_digits() {
        unsafe {
            assert_eq!(atoi(null()), 0);
            assert_eq!(atoi(b"\t-2147483649.2\0".as_ptr()), i32::MAX);
            assert_eq!(atol(b"+4294967297\0".as_ptr()), 1);
            assert_eq!(_atoi64(b"18446744073709551615\0".as_ptr()), -1);
            assert_eq!(_atoi64(b"-18446744073709551617\0".as_ptr()), -1);
            assert_eq!(_wtoi(wide("\u{a0} -4294967298").as_ptr()), -2);
            assert_eq!(_wtol(wide("\u{3000}21").as_ptr()), 0);
            assert_eq!(_wtoi64(wide("9223372036854775808").as_ptr()), i64::MIN);
            assert_eq!(_wtoi64(wide("12\u{ff13}4").as_ptr()), 12);
        }
    }

    #[test]
    fn base_detection_and_saturation_preserve_end_pointers() {
        unsafe {
            let mut slot = [0xccu8; 10];
            let end = slot.as_mut_ptr().add(1).cast::<*const u8>();
            let s = b"\t+0xAf!\0".as_ptr();
            assert_eq!(strtol(s, end, 0), 0xaf);
            assert_eq!(end.read_unaligned(), s.add(6));
            assert_eq!(strtoul(s, end, 37), 0);
            assert_eq!(end.read_unaligned(), s.add(6));
            let bad = b" -0xZ\0".as_ptr();
            assert_eq!(strtol(bad, end, 16), 0);
            assert_eq!(end.read_unaligned(), bad);
            let octal = b"078\0".as_ptr();
            assert_eq!(strtoul(octal, end, 0), 7);
            assert_eq!(end.read_unaligned(), octal.add(2));
            let overflow = b"-4294967296123!\0".as_ptr();
            assert_eq!(strtol(overflow, end, 10), i32::MIN);
            assert_eq!(end.read_unaligned(), overflow.add(14));
            assert_eq!(strtoul(overflow, end, 10), 1);
            assert_eq!(end.read_unaligned(), overflow.add(14));
            assert_eq!((slot[0], slot[9]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn wide_radix_digits_and_extremes_at_odd_addresses() {
        unsafe {
            let mut bytes = [0xaau8; 64];
            let s = bytes.as_mut_ptr().add(1).cast::<u16>();
            let end = bytes.as_mut_ptr().add(53).cast::<*const u16>();
            for (i, unit) in wide("\u{a0}-\u{e50}x\u{ff19}f\u{e59}\u{ff46}")
                .into_iter()
                .enumerate()
            {
                s.add(i).write_unaligned(unit);
            }
            assert_eq!(wcstoul(s, end, 0), 0u32.wrapping_sub(0x9f9));
            assert_eq!(end.read_unaligned(), s.add(7).cast_const());
            assert_eq!(wcstoul(wide("-4294967296!").as_ptr(), null_mut(), 10), 1);
            assert_eq!(wcstol(s, end, 0), -0x9f9);
            assert_eq!(end.read_unaligned(), s.add(7).cast_const());
            assert_eq!(_wcstoi64(s, end, 16), -0x9f9);
            assert_eq!(_wcstoui64(s, end, 0), 0u64.wrapping_sub(0x9f9));
            assert_eq!(wcstol(wide("\u{bef}").as_ptr(), null_mut(), 10), 0);
            assert_eq!(
                _wcstoi64(wide("9223372036854775808").as_ptr(), null_mut(), 10),
                i64::MAX
            );
            assert_eq!(
                _wcstoi64(wide("-9223372036854775809").as_ptr(), null_mut(), 10),
                i64::MIN
            );
            assert_eq!(
                _wcstoui64(wide("-18446744073709551616").as_ptr(), null_mut(), 10),
                1
            );
            assert_eq!((bytes[52], bytes[61]), (0xaa, 0xaa));
        }
    }

    #[test]
    fn formatting_honors_width_radix_and_terminator_capacity() {
        unsafe {
            let mut bytes = [0x55u8; 132];
            let out = bytes.as_mut_ptr().add(1);
            assert_eq!(_itoa(-1, out, 16), out);
            assert_eq!(&bytes[..11], b"Uffffffff\0U");
            assert_eq!(_ltoa_s(i32::MIN, out, 12, 10), 0);
            assert_eq!(&bytes[1..13], b"-2147483648\0");
            assert_eq!(_i64toa_s(i64::MIN, out, 21, 10), 0);
            assert_eq!(&bytes[1..22], b"-9223372036854775808\0");
            assert_eq!(_ultoa(71_270_178, out, 37), out);
            assert_eq!(&bytes[1..8], b"111111\0");
            assert_eq!(_ui64toa_s(u64::MAX, out, 65, 2), 0);
            assert_eq!(&bytes[1..65], &[b'1'; 64]);
            assert_eq!((bytes[65], bytes[66]), (0, 0x55));
            let w = out.cast::<u16>();
            assert_eq!(_i64tow(-1, w, 16), w);
            for (i, c) in wide("ffffffffffffffff").into_iter().enumerate() {
                assert_eq!(w.add(i).read_unaligned(), c);
            }
            assert_eq!(_ui64tow_s(u64::MAX, w, 65, 2), 0);
            assert_eq!(_wcstoui64(w, null_mut(), 2), u64::MAX);
            assert_eq!(w.add(64).read_unaligned(), 0);
            assert_eq!((bytes[0], bytes[131]), (0x55, 0x55));
        }
    }

    #[test]
    fn size_checked_failures_only_clear_first_unit() {
        unsafe {
            let mut bytes = [0xaau8; 16];
            let w = bytes.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(_itow(12, null_mut(), 10), null_mut());
            assert_eq!(_ltow_s(-12, w, 0, 10), EINVAL);
            assert_eq!(bytes, [0xaa; 16]);
            assert_eq!(_itow_s(-12, w, 3, 10), ERANGE);
            assert_eq!(&bytes[..4], &[0xaa, 0, 0, 0xaa]);
            w.write_unaligned(0xffff);
            assert_eq!(_ultow_s(123, w, 5, 37), EINVAL);
            assert_eq!(&bytes[..4], &[0xaa, 0, 0, 0xaa]);
            assert_eq!(_i64toa_s(0, bytes.as_mut_ptr(), 1, 10), ERANGE);
            assert_eq!(bytes[0], 0);
            assert_eq!(_ui64toa_s(0, bytes.as_mut_ptr(), 2, 10), 0);
            assert_eq!(&bytes[..2], b"0\0");
        }
    }
}
