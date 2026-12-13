//! Legacy floating conversion for MSVCP and its C++/CLI wrappers.
//!
//! ABI and output format checked against the VC8, VC11 and VC12 x64 exports.
//! Reference for the field format and status bits: Microsoft STL xmath.hpp,
//! xstopfx.cpp, xstoflt.cpp and xstoxflt.cpp (copyright Microsoft Corporation,
//! Apache-2.0 WITH LLVM-exception). In particular, the older decimal conversion
//! uses a rounding digit, and VC8/VC11 do not consume a hexadecimal prefix.

use super::floating::{dunscale, fdunscale};
use super::{dscale, fdscale};

unsafe fn starts_with(s: *const u8, token: &[u8]) -> bool {
    token
        .iter()
        .enumerate()
        .all(|(i, c)| s.add(i).read().eq_ignore_ascii_case(c))
}

unsafe fn set_end(end: *mut *mut u8, s: *const u8) {
    if !end.is_null() {
        end.write_unaligned(s.cast_mut());
    }
}

pub(in crate::misc) unsafe extern "win64" fn stopfx<const HEX: bool>(
    cursor: *mut *const u8,
    end: *mut *mut u8,
) -> i32 {
    if cursor.is_null() {
        return 0;
    }
    let start = cursor.read_unaligned();
    if start.is_null() {
        set_end(end, start);
        return 0;
    }
    let mut s = start;
    while matches!(s.read(), b' ' | b'\t'..=b'\r') {
        s = s.add(1);
    }
    let sign = if s.read() == b'-' { 8 } else { 0 };
    if matches!(s.read(), b'+' | b'-') {
        s = s.add(1);
    }

    let kind = match s.read().to_ascii_lowercase() {
        b'i' | b'n' => {
            let code = if starts_with(s, b"inf") {
                s = s.add(if starts_with(s.add(3), b"inity") {
                    8
                } else {
                    3
                });
                sign | 3
            } else if starts_with(s, b"nan") {
                s = s.add(3);
                if s.read() == b'(' {
                    let mut p = s.add(1);
                    while p.read().is_ascii_alphanumeric() || p.read() == b'_' {
                        p = p.add(1);
                    }
                    if p.read() == b')' {
                        s = p.add(1);
                    }
                }
                // The legacy parser drops the sign on NaN.
                4
            } else {
                s = start;
                0
            };
            set_end(end, s);
            code
        }
        b'0' if HEX && starts_with(s, b"0x") => {
            let digits = s.add(2);
            if digits
                .add(usize::from(digits.read() == b'.'))
                .read()
                .is_ascii_hexdigit()
            {
                s = digits;
                sign | 2
            } else {
                sign | 1
            }
        }
        _ => sign | 1,
    };
    cursor.write_unaligned(s);
    kind
}

unsafe fn digits<const HEX: bool>(
    start: *const u8,
    mut s: *const u8,
    end: *mut *mut u8,
    out: *mut i32,
    max_words: i32,
) -> i32 {
    if s.is_null() || out.is_null() {
        set_end(end, start);
        return 0;
    }
    let radix = if HEX { 16 } else { 10 };
    let group = if HEX { 7 } else { 9 };
    let limit = (max_words.clamp(0, 5) as usize * group).max(1);
    let mut significant = [0u8; 45];
    let mut count = 0;
    let mut seen = false;
    let mut point = false;
    let mut round = None;
    let mut power = 0i32;
    let decimal = (*crate::ucrt::locale::localeconv()).decimal_point.read();
    loop {
        let c = s.read();
        if !point && c == decimal {
            point = true;
        } else if let Some(d) = (c as char).to_digit(radix) {
            seen = true;
            // A leading zero after the radix point consumes one position.
            // Digits beyond the retained precision affect the exponent only
            // before the point, and only the first controls rounding.
            if count == limit {
                round.get_or_insert(d);
                power = power.wrapping_add(i32::from(!point));
            } else {
                power = power.wrapping_sub(i32::from(point));
                if count != 0 || d != 0 {
                    significant[count] = d as u8;
                    count += 1;
                }
            }
        } else {
            break;
        }
        s = s.add(1);
    }
    if !seen {
        out.write_unaligned(0);
        out.add(1).write_unaligned(0);
        set_end(end, start);
        return 0;
    }

    if round.is_some_and(|d| d >= radix / 2) {
        // A carry is allowed to make the final limb equal to its radix.
        significant[count - 1] += 1;
    }
    while count > 0 && significant[count - 1] == 0 {
        count -= 1;
        power = power.wrapping_add(1);
    }
    if HEX {
        power = power.wrapping_mul(4);
    }
    let marker = if HEX { b'p' } else { b'e' };
    if s.read().to_ascii_lowercase() == marker {
        let mut p = s.add(1);
        let negative = p.read() == b'-';
        if matches!(p.read(), b'+' | b'-') {
            p = p.add(1);
        }
        if p.read().is_ascii_digit() {
            let mut value = 0i32;
            while p.read().is_ascii_digit() {
                if value < 100_000_000 {
                    value = value * 10 + i32::from(p.read() - b'0');
                }
                p = p.add(1);
            }
            power = power.wrapping_add(if negative { -value } else { value });
            s = p;
        }
    }
    out.write_unaligned(power);
    // Right-align the digits within each word. The first word may be short.
    let limbs = &significant[..count.max(1)];
    let groups = limbs.rchunks(group).rev();
    let words = groups.len();
    for (i, part) in groups.enumerate() {
        let number = part
            .iter()
            .fold(0i32, |v, &d| v * radix as i32 + i32::from(d));
        out.add(i + 1).write_unaligned(number);
    }
    set_end(end, s);
    words as i32
}

pub(in crate::misc) unsafe extern "win64" fn stoflt(
    start: *const u8,
    s: *const u8,
    end: *mut *mut u8,
    out: *mut i32,
    max_words: i32,
) -> i32 {
    digits::<false>(start, s, end, out, max_words)
}

pub(in crate::misc) unsafe extern "win64" fn stoxflt(
    start: *const u8,
    s: *const u8,
    end: *mut *mut u8,
    out: *mut i32,
    max_words: i32,
) -> i32 {
    digits::<true>(start, s, end, out, max_words)
}

// VC8 scales a normalized significand by the product of the low powers,
// then by one 10^256 (float: 10^32) factor at a time. Scaling the value
// after each step avoids an intermediate overflow for tiny inputs.
macro_rules! scale_by_ten {
    ($name:ident, $float:ty, $unscale:ident, $scale:ident, $powers:expr, $step:expr, $inverse:expr) => {
        pub(in crate::misc) unsafe extern "win64" fn $name(
            mut value: $float,
            exponent: i32,
            error: *mut i32,
        ) -> $float {
            if value == 0.0 || exponent == 0 {
                return value;
            }
            let mut remaining = exponent.unsigned_abs();
            let mut factor: $float = 1.0;
            for power in $powers {
                if remaining & 1 != 0 {
                    factor *= power;
                }
                remaining >>= 1;
            }
            if exponent < 0 {
                factor = 1.0 / factor;
            }
            loop {
                let mut binary = 0i16;
                $unscale(&mut binary, &mut value);
                value *= factor;
                let status = $scale(&mut value, i32::from(binary));
                if status >= 0 {
                    if matches!(status, 0 | 1) {
                        crate::ucrt::errno::_set_errno(34); // ERANGE
                        if !error.is_null() {
                            error.write_unaligned(error.read_unaligned() | 1);
                        }
                    }
                    break;
                }
                if remaining == 0 {
                    break;
                }
                remaining -= 1;
                factor = if exponent < 0 { $inverse } else { $step };
            }
            value
        }
    };
}

scale_by_ten!(
    dtentox,
    f64,
    dunscale,
    dscale,
    [1e1f64, 1e2, 1e4, 1e8, 1e16, 1e32, 1e64, 1e128],
    1e256,
    1e-256
);
scale_by_ten!(
    fdtentox,
    f32,
    fdunscale,
    fdscale,
    [1e1f32, 1e2, 1e4, 1e8, 1e16],
    1e32,
    1e-32
);
crate::win64_bridge!(fn dtentox(f64, i32, *mut i32) -> f64);
crate::win64_bridge!(fn fdtentox(f32, i32, *mut i32) -> f32);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_rollback_and_hex_version_boundary() {
        unsafe {
            for (sample, code, offset) in [
                (" -nAN(AB_2)\0", 4, 11),
                (" -InFiNity!\0", 11, 10),
                ("-iNx\0", 0, 0),
                ("nan(bad!\0", 4, 3),
            ] {
                let mut cursor = sample.as_ptr();
                let mut end = std::ptr::null_mut();
                assert_eq!(stopfx::<false>(&mut cursor, &mut end), code);
                assert_eq!(cursor, sample.as_ptr().add(offset));
                assert_eq!(cursor, end.cast_const());
            }
            let sample = b"\x0b-0X.1p-4\0";
            let mut cursor = sample.as_ptr();
            let mut end = std::ptr::null_mut();
            assert_eq!(stopfx::<false>(&mut cursor, &mut end), 9);
            assert_eq!(cursor, sample.as_ptr().add(2));
            cursor = sample.as_ptr();
            assert_eq!(stopfx::<true>(&mut cursor, &mut end), 10);
            assert_eq!(cursor, sample.as_ptr().add(4));
            assert!(end.is_null());
        }
    }

    #[test]
    fn significand_rounding_and_incomplete_exponents() {
        unsafe {
            for (sample, max, expected, suffix) in [
                (
                    "00001234567890.123000e-2;\0",
                    3,
                    &[-5, 1234, 567890123][..],
                    ";\0",
                ),
                ("1234567894e+?\0", 1, &[1, 123456789], "e+?\0"),
                ("99999999950\0", 1, &[2, 1000000000], "\0"),
                (".000\0", 1, &[-3, 0], "\0"),
            ] {
                let mut raw = [0xa5u8; 21];
                let out = raw.as_mut_ptr().add(1).cast::<i32>();
                let mut end = std::ptr::null_mut();
                let n = stoflt(sample.as_ptr(), sample.as_ptr(), &mut end, out, max);
                assert_eq!(n as usize + 1, expected.len());
                assert_eq!(
                    end.cast_const(),
                    sample.as_ptr().add(sample.len() - suffix.len())
                );
                for (i, &word) in expected.iter().enumerate() {
                    assert_eq!(out.add(i).read_unaligned(), word);
                }
                assert_eq!(raw[1 + expected.len() * 4], 0xa5);
            }
            let sample = b"0X.4Af0P+3!\0";
            let mut end = std::ptr::null_mut();
            let mut out = [42; 3];
            assert_eq!(
                stoxflt(
                    sample.as_ptr(),
                    sample.as_ptr().add(2),
                    &mut end,
                    out.as_mut_ptr(),
                    1
                ),
                1
            );
            assert_eq!(out, [-9, 0x4af, 42]);
            assert_eq!(end.cast_const(), sample.as_ptr().add(10));
            assert_eq!(
                stoflt(
                    sample.as_ptr(),
                    sample.as_ptr().add(1),
                    &mut end,
                    out.as_mut_ptr(),
                    1
                ),
                0
            );
            assert_eq!(out, [0, 0, 42]);
            assert_eq!(end.cast_const(), sample.as_ptr());
        }
    }

    #[test]
    fn scale_both_precisions_and_report_range() {
        unsafe {
            let mut error = 4;
            assert_eq!(dtentox(1.25, 2, &mut error), 125.);
            assert_eq!(fdtentox(-125., -2, &mut error), -1.25);
            assert!(dtentox(1e-300, 400, &mut error).is_finite());
            assert_eq!(
                dtentox(-0., i32::MAX, &mut error).to_bits(),
                (-0f64).to_bits()
            );
            assert_eq!(error, 4);
            assert_eq!(dtentox(-1., i32::MAX, &mut error), f64::NEG_INFINITY);
            assert_eq!(error, 5);
            assert_eq!(
                fdtentox(-1., i32::MIN, &mut error).to_bits(),
                (-0f32).to_bits()
            );
        }
    }
}
