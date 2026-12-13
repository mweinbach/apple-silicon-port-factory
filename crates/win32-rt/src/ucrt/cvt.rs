//! UCRT floating-point digit strings and packed 80-bit _LDOUBLE conversion.
//!
//! Calling conventions, conversion behavior and test cases adapted from Wine
//! 12.0-rc2, dlls/ucrtbase/ucrtbase.spec, dlls/msvcrt/{math,string}.c,
//! dlls/msvcrt/tests/{printf,string}.c and include/msvcrt/stdlib.h.
//! Copyright 1996,1998 Marcus Meissner, 1996 Jukka Iivonen, 1997,2000,2002,2004
//! Uwe Bonnes, 2000 Jon Griffiths, 2004 Aneurin Price, 2005 Mike McCormack.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::errno::{self, EINVAL, ERANGE};
use super::locale::numeric_decimal_narrow;
use super::runtime::invalid_parameter;
use std::cmp::Ordering;
use std::ffi::{c_void, CStr};
use std::ptr;

fn invalid(name: &str, code: i32) -> i32 {
    errno::set(code);
    invalid_parameter(name);
    code
}

// _LDOUBLE is ten little-endian bytes, even on Win64 where the C type
// "long double" is binary64. Neither parsing through f64 nor calling the
// Apple Silicon host strtold preserves its exponent range or significand.
const INTEGER_BIT: u64 = 1 << 63;
const EXT_BIAS: i32 = 16383;
const OVERFLOW: i32 = 3;
const UNDERFLOW: i32 = 4;

// Unsigned, little-endian base-2^32 limbs. Zero is the empty vector. Only
// scaling and 64 quotient bits are needed, so there is no general division.
#[derive(Default)]
struct Magnitude(Vec<u32>);

impl Magnitude {
    fn bits(&self) -> i32 {
        self.0.last().map_or(0, |msw| (self.0.len() * 32) as i32 - msw.leading_zeros() as i32)
    }

    fn cmp(&self, rhs: &Self) -> Ordering {
        self.0.len().cmp(&rhs.0.len()).then_with(|| self.0.iter().rev().cmp(rhs.0.iter().rev()))
    }

    fn mul_add(&mut self, factor: u32, addend: u32) {
        let mut carry = u64::from(addend);
        for limb in &mut self.0 {
            let product = u64::from(*limb) * u64::from(factor) + carry;
            *limb = product as u32;
            carry = product >> 32;
        }
        if carry != 0 {
            self.0.push(carry as u32);
        }
    }

    fn mul_pow5(&mut self, mut power: u32) {
        while power >= 13 {
            self.mul_add(5u32.pow(13), 0);
            power -= 13;
        }
        if power > 0 {
            self.mul_add(5u32.pow(power), 0);
        }
    }

    fn shift(&mut self, bits: u32) {
        let words = (bits / 32) as usize;
        if words != 0 {
            let n = self.0.len();
            self.0.resize(n + words, 0);
            self.0.copy_within(0..n, words);
            self.0[..words].fill(0);
        }
        if bits % 32 != 0 {
            self.mul_add(1 << (bits % 32), 0);
        }
    }

    fn subtract(&mut self, rhs: &Self) {
        let mut borrow = 0;
        for (i, limb) in self.0.iter_mut().enumerate() {
            let difference = i64::from(*limb) - i64::from(rhs.0.get(i).copied().unwrap_or(0)) - borrow;
            *limb = difference as u32;
            borrow = i64::from(difference < 0);
        }
        debug_assert_eq!(borrow, 0);
        while self.0.last() == Some(&0) {
            self.0.pop();
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Extended {
    mantissa: u64,
    exponent: u16,
    status: i32,
}

impl Extended {
    const ZERO: Self = Self::new(0, 0, 0);
    const TOO_SMALL: Self = Self::new(0, 0, UNDERFLOW);
    const TOO_LARGE: Self = Self::new(INTEGER_BIT, 0x7fff, OVERFLOW);

    const fn new(mantissa: u64, exponent: u16, status: i32) -> Self {
        Self { mantissa, exponent, status }
    }

    // Round (numerator / denominator) * 2^power directly to x87 precision.
    // A subnormal loses one bit per exponent below -16382, before rounding.
    fn from_ratio(mut numerator: Magnitude, mut denominator: Magnitude, power: i32, sticky: bool) -> Self {
        let shift = numerator.bits() - denominator.bits();
        if shift > 0 {
            denominator.shift(shift as u32);
        } else {
            numerator.shift(shift.unsigned_abs());
        }
        let mut exponent = power + shift;
        if numerator.cmp(&denominator).is_lt() {
            numerator.shift(1);
            exponent -= 1;
        }
        if exponent > EXT_BIAS {
            return Self::TOO_LARGE;
        }
        if exponent < 1 - EXT_BIAS - 64 {
            return Self::TOO_SMALL;
        }
        let keep = 64 - (1 - EXT_BIAS - exponent).max(0);
        let mut mantissa = 0u64;
        for _ in 0..keep {
            mantissa <<= 1;
            if !numerator.cmp(&denominator).is_lt() {
                numerator.subtract(&denominator);
                mantissa |= 1;
            }
            numerator.mul_add(2, 0);
        }
        // The numerator now holds twice the remainder. Resolve halfway
        // values using the retained low bit and any discarded input digits.
        let half = numerator.cmp(&denominator);
        if half.is_gt() || (half.is_eq() && (sticky || mantissa & 1 != 0)) {
            if mantissa == u64::MAX {
                mantissa = INTEGER_BIT;
                exponent += 1;
            } else {
                mantissa += 1;
            }
        }
        if exponent > EXT_BIAS {
            Self::TOO_LARGE
        } else if mantissa == 0 {
            Self::TOO_SMALL
        } else if mantissa < INTEGER_BIT {
            Self::new(mantissa, 0, 0)
        } else {
            Self::new(mantissa, (exponent + EXT_BIAS).max(1) as u16, 0)
        }
    }

    unsafe fn write(self, out: *mut u8) {
        out.cast::<u64>().write_unaligned(self.mantissa.to_le());
        out.add(8).cast::<u16>().write_unaligned(self.exponent.to_le());
    }
}

// Even the smallest halfway value is a multiple of 2^-16446. Its exact
// decimal expansion (at most 65 bits times 5^16446) fits in 11,540 significant
// digits. Extra digits therefore only decide whether a tie was exact.
const MAX_DECIMAL_DIGITS: usize = 11_540;

fn parse_exponent(bytes: &[u8], offset: &mut usize) -> i64 {
    let mut i = *offset + 1;
    let negative = bytes.get(i) == Some(&b'-');
    if negative || bytes.get(i) == Some(&b'+') {
        i += 1;
    }
    let mut exponent = 0i64;
    while let Some(&digit @ b'0'..=b'9') = bytes.get(i) {
        exponent = exponent.saturating_mul(10).saturating_add(i64::from(digit - b'0'));
        i += 1;
        *offset = i;
    }
    if negative {
        -exponent
    } else {
        exponent
    }
}

fn parse_magnitude(bytes: &[u8], decimal: &[u8], modern: bool) -> (Extended, usize) {
    if modern && bytes.get(..3).is_some_and(|s| s.eq_ignore_ascii_case(b"inf")) {
        let len = if bytes.get(..8).is_some_and(|s| s.eq_ignore_ascii_case(b"infinity")) { 8 } else { 3 };
        return (Extended::new(INTEGER_BIT, 0x7fff, 0), len);
    }
    if modern && bytes.get(..3).is_some_and(|s| s.eq_ignore_ascii_case(b"nan")) {
        return (Extended::new(u64::MAX, 0x7fff, 0), 3);
    }

    let hex = modern && bytes.get(..2).is_some_and(|s| s.eq_ignore_ascii_case(b"0x"));
    let (radix, limit, chunk_size) = if hex { (16u32, 18, 7) } else { (10, MAX_DECIMAL_DIGITS, 9) };
    let mut i = if hex { 2 } else { 0 };
    let mut any_digit = false;
    let mut fractional = false;
    let mut place = 0i64;
    let mut kept = 0usize;
    let mut sticky = false;
    let mut integer = Magnitude::default();
    let mut chunk = 0;
    while let Some(&b) = bytes.get(i) {
        if let Some(digit) = (b as char).to_digit(radix) {
            any_digit = true;
            if fractional {
                place -= 1;
            }
            if kept == limit {
                sticky |= digit != 0;
                place += 1;
            } else if kept != 0 || digit != 0 {
                chunk = chunk * radix + digit;
                kept += 1;
                if kept % chunk_size == 0 {
                    integer.mul_add(radix.pow(chunk_size as u32), chunk);
                    chunk = 0;
                }
            }
            i += 1;
        } else if !fractional && !decimal.is_empty() && bytes[i..].starts_with(decimal) {
            fractional = true;
            i += decimal.len();
        } else {
            break;
        }
    }
    if !any_digit {
        // An incomplete 0x prefix consumes the leading zero only.
        return (Extended::ZERO, usize::from(hex));
    }
    let marker = bytes.get(i).map(u8::to_ascii_lowercase);
    let exponent = if (hex && marker == Some(b'p')) || (!hex && matches!(marker, Some(b'e' | b'd'))) {
        parse_exponent(bytes, &mut i)
    } else {
        0
    };
    if kept == 0 {
        return (Extended::ZERO, i);
    }
    if kept % chunk_size != 0 {
        integer.mul_add(radix.pow((kept % chunk_size) as u32), chunk);
    }

    let mut denominator = Magnitude(vec![1]);
    let power = if hex {
        let power = exponent.saturating_add(place.saturating_mul(4));
        // At most 18 retained hex digits. Classify enormous exponents
        // before sizing any buffers or narrowing to the working exponent.
        if power > 16383 {
            return (Extended::TOO_LARGE, i);
        }
        if power < -16446 - 71 {
            return (Extended::TOO_SMALL, i);
        }
        power as i32
    } else {
        let power = exponent.saturating_add(place);
        let magnitude = power.saturating_add(kept as i64 - 1);
        if magnitude > 4932 {
            return (Extended::TOO_LARGE, i);
        }
        if magnitude < -4951 {
            return (Extended::TOO_SMALL, i);
        }
        if power >= 0 {
            integer.mul_pow5(power as u32);
        } else {
            denominator.mul_pow5((-power) as u32);
        }
        power as i32
    };
    (Extended::from_ratio(integer, denominator, power, sticky), i)
}

unsafe fn parse_extended(input: *const u8, locale: *mut c_void, modern: bool) -> (Extended, usize) {
    let bytes = CStr::from_ptr(input.cast()).to_bytes();
    let mut start = 0;
    while let Some(&c) = bytes.get(start) {
        if !matches!(c, b' ' | 9..=13) && (c < 128 || super::string::_isspace_l(c.into(), locale) == 0) {
            break;
        }
        start += 1;
    }
    let negative = bytes.get(start) == Some(&b'-');
    if negative || bytes.get(start) == Some(&b'+') {
        start += 1;
    }
    let (mut result, consumed) = parse_magnitude(&bytes[start..], numeric_decimal_narrow(locale), modern);
    if consumed == 0 {
        return (Extended::ZERO, 0);
    }
    if negative {
        result.exponent |= 0x8000;
    }
    (result, start + consumed)
}

unsafe fn atoldbl(out: *mut u8, input: *const u8, locale: *mut c_void, modern: bool) -> i32 {
    if out.is_null() || input.is_null() {
        return invalid("_atoldbl_l", EINVAL);
    }
    let (result, _) = parse_extended(input, locale, modern);
    result.write(out);
    result.status
}

pub unsafe extern "win64" fn _atoldbl(out: *mut u8, input: *const u8) -> i32 {
    atoldbl(out, input, ptr::null_mut(), true)
}

pub unsafe extern "win64" fn _atoldbl_l(out: *mut u8, input: *const u8, locale: *mut c_void) -> i32 {
    atoldbl(out, input, locale, true)
}

// Old CRTs do not recognize hexadecimal floats, infinity, or NaN. Their
// __STRINGTOLD family also reports a distinct status for no conversion.
pub(crate) unsafe fn legacy_atoldbl(out: *mut u8, input: *const u8, locale: *mut c_void) -> i32 {
    atoldbl(out, input, locale, false)
}

pub(crate) unsafe fn string_to_ldouble(
    out: *mut u8,
    end: *mut *const u8,
    input: *const u8,
    flags: i32,
    locale: *mut c_void,
) -> i32 {
    if !end.is_null() {
        end.write_unaligned(input);
    }
    if out.is_null() || input.is_null() {
        invalid("__STRINGTOLD", EINVAL);
        return 4;
    }
    if flags != 0 {
        // Wine marks nonzero flags as unresolved. Do not claim a conversion
        // by silently parsing the input as if the caller passed zero.
        log::warn!("__STRINGTOLD/__STRINGTOLD_L rejected unsupported flags {flags:#010x}");
        Extended::ZERO.write(out);
        errno::set(EINVAL);
        return 4;
    }
    let (result, consumed) = parse_extended(input, locale, false);
    result.write(out);
    if !end.is_null() {
        end.write_unaligned(input.add(consumed));
    }
    match result.status {
        UNDERFLOW => 1,
        OVERFLOW => 2,
        _ if consumed == 0 => 4,
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// _ecvt, _fcvt and _gcvt
// ---------------------------------------------------------------------------

const CVTBUFSIZE: usize = 309 + 40;

thread_local! {
    // Both pointer-returning APIs share this per-thread buffer. Obtain the
    // pointer before validation so no borrow survives a guest error callback.
    static CVT_BUFFER: std::cell::UnsafeCell<[u8; CVTBUFSIZE]> =
        const { std::cell::UnsafeCell::new([0; CVTBUFSIZE]) };
}

struct Decimal {
    digits: Vec<u8>,
    point: i32,
}

fn exceptional_digits(value: f64) -> (&'static [u8], &'static [u8]) {
    let bits = value.to_bits();
    if value.is_infinite() {
        (b"1#INF", b"inf")
    } else if bits == 0xfff8_0000_0000_0000 {
        (b"1#IND", b"nan(ind)")
    } else if bits & (1 << 51) == 0 {
        (b"1#SNAN", b"nan(snan)")
    } else {
        (b"1#QNAN", b"nan")
    }
}

impl Decimal {
    fn new(value: f64) -> Self {
        if !value.is_finite() {
            return Self { digits: exceptional_digits(value).0.to_vec(), point: 1 };
        }
        if value.to_bits() << 1 == 0 {
            return Self { digits: vec![b'0'], point: 0 };
        }
        // Remove powers of two from the significand. For m * 2^e the
        // exact decimal coefficient is m * 2^e or m * 5^(-e). Bounds
        // log10(2) < 0.302 and log10(5) < 0.700 give enough places to
        // prevent ties-to-even pre-rounding without formatting 768 digits
        // for every small integer. Scientific notation supplies digit one.
        let bits = value.abs().to_bits();
        let shift = bits.trailing_zeros().min(52) as i32;
        let exponent = ((bits >> 52) as i32).max(1) - 1075 + shift;
        let twos = 53 - shift + exponent.max(0);
        let fives = (-exponent).max(0);
        let places = ((302 * twos + 700 * fives) / 1000) as usize;
        let full = format!("{:.*e}", places, value.abs());
        let (significand, power) = full.split_once('e').unwrap();
        let point = power.parse::<i32>().unwrap() + 1;
        let n = significand.len();
        let mut digits = full.into_bytes();
        digits.truncate(n);
        if places != 0 {
            digits.remove(1); // scientific decimal point
        }
        digits.truncate(CVTBUFSIZE);
        Self { digits, point }
    }

    // Legacy conversion rounds half away from zero, including a carry into
    // the position immediately before the requested digits. _fcvt keeps
    // this extra digit, while _ecvt always returns exactly the given count.
    fn round(&mut self, requested: i32, fixed: bool) -> usize {
        let count = requested.max(0) as usize;
        let up = requested >= 0 && self.digits.get(count).is_some_and(|&d| d >= b'5');
        self.digits.truncate(count);
        if up {
            for digit in self.digits.iter_mut().rev() {
                if *digit != b'9' {
                    *digit += 1;
                    return count;
                }
                *digit = b'0';
            }
            self.point += 1;
            self.digits.insert(0, b'1');
            if fixed {
                return count + 1;
            }
            self.digits.truncate(count);
        }
        count
    }
}

unsafe fn write_digits(
    buffer: *mut u8,
    size: usize,
    value: f64,
    count: i32,
    point: *mut i32,
    sign: *mut i32,
    fixed: bool,
    secure: bool,
) -> i32 {
    let name = if fixed { "_fcvt_s" } else { "_ecvt_s" };
    if buffer.is_null() || size == 0 {
        return invalid(name, EINVAL);
    }
    buffer.write_unaligned(0);
    if point.is_null() || sign.is_null() {
        return invalid(name, EINVAL);
    }
    let mut number = Decimal::new(value);
    let mut requested = if fixed { count.saturating_add(number.point) } else { count };
    if !secure {
        requested = requested.min((CVTBUFSIZE - 2) as i32);
    }
    // Reserve one byte for carry and one for the terminator. Avoid allocating
    // a guest-controlled number of digits, even for very large secure buffers.
    if requested > i32::MAX - 2 || requested.max(0) as usize + 2 > size {
        return invalid(name, ERANGE);
    }
    let n = number.round(requested, fixed);
    let used = number.digits.len();
    ptr::copy_nonoverlapping(number.digits.as_ptr(), buffer, used);
    ptr::write_bytes(buffer.add(used), b'0', n - used);
    buffer.add(n).write_unaligned(0);
    sign.write_unaligned(i32::from(value.is_sign_negative()));
    point.write_unaligned(number.point);
    0
}

macro_rules! digit_converters {
    ($plain:ident, $checked:ident, $fixed:expr) => {
        pub(crate) unsafe extern "win64" fn $plain(value: f64, count: i32, point: *mut i32, sign: *mut i32) -> *mut u8 {
            let buffer = CVT_BUFFER.with(|cell| cell.get().cast::<u8>());
            crate::msvcrt::ptd::PTD.with(|ptd| ptd.cvt.set(buffer));
            if write_digits(buffer, CVTBUFSIZE, value, count, point, sign, $fixed, false) == 0 {
                buffer
            } else {
                ptr::null_mut()
            }
        }
        pub(crate) unsafe extern "win64" fn $checked(
            buffer: *mut u8, size: usize, value: f64, count: i32, point: *mut i32, sign: *mut i32,
        ) -> i32 {
            write_digits(buffer, size, value, count, point, sign, $fixed, true)
        }
        crate::win64_bridge!(fn $plain(f64, i32, *mut i32, *mut i32) -> *mut u8);
        crate::win64_bridge!(fn $checked(*mut u8, usize, f64, i32, *mut i32, *mut i32) -> i32);
    };
}

digit_converters!(ecvt, ecvt_s, false);
digit_converters!(fcvt, fcvt_s, true);

// UCRT uses Fortran G format. The original point position selects the
// notation *before* rounding. Exponents have three digits, and removing
// trailing fractional zeroes does not remove the separator itself.
fn general_digits(value: f64, precision: i32, size: usize, decimal: &[u8]) -> Result<Vec<u8>, i32> {
    let mut text = Vec::new();
    if value.is_sign_negative() {
        text.push(b'-');
    }
    if !value.is_finite() {
        let mut special = exceptional_digits(value).1;
        if text.len() + special.len() >= size && value.is_nan() {
            special = b"nan";
        }
        if text.len() + special.len() >= size {
            return Err(errno::ENOMEM);
        }
        text.extend_from_slice(special);
        return Ok(text);
    }
    let mut number = Decimal::new(value);
    let scientific = number.point < 0 || number.point > precision;
    let precision = precision.max(1);
    let minimum = if scientific {
        // Leading digit, sign, separator, e+000, carry and NUL.
        precision as usize + 9
    } else {
        text.len() + precision as usize + 2
    };
    if size < minimum {
        return Err(ERANGE);
    }
    let has_separator = precision > if scientific { 1 } else { number.point };
    number.round(precision, !scientific);
    let point = if scientific { 1 } else { number.point as usize };
    if point == 0 {
        text.push(b'0');
    } else {
        text.extend_from_slice(&number.digits[..point]);
    }
    if has_separator {
        text.extend_from_slice(decimal);
        let mut end = number.digits.len();
        while end > point && number.digits[end - 1] == b'0' {
            end -= 1;
        }
        text.extend_from_slice(&number.digits[point..end]);
    }
    if scientific {
        text.extend_from_slice(format!("e{:+04}", number.point - 1).as_bytes());
    }
    if text.len() >= size {
        return Err(ERANGE);
    }
    Ok(text)
}

pub(crate) unsafe extern "win64" fn gcvt_s(buffer: *mut u8, size: usize, value: f64, digits: i32) -> i32 {
    if buffer.is_null() || size == 0 {
        return invalid("_gcvt_s", EINVAL);
    }
    buffer.write_unaligned(0);
    if digits < 0 || digits as usize >= size || digits > i32::MAX - 9 {
        return invalid("_gcvt_s", ERANGE);
    }
    match general_digits(value, digits, size, numeric_decimal_narrow(ptr::null_mut())) {
        Ok(text) => {
            ptr::copy_nonoverlapping(text.as_ptr(), buffer, text.len());
            buffer.add(text.len()).write_unaligned(0);
            0
        }
        Err(ERANGE) => invalid("_gcvt_s", ERANGE),
        Err(code) => {
            errno::set(code);
            code
        }
    }
}

pub(crate) unsafe extern "win64" fn gcvt(value: f64, digits: i32, buffer: *mut u8) -> *mut u8 {
    if gcvt_s(buffer, usize::MAX, value, digits) == 0 {
        buffer
    } else {
        ptr::null_mut()
    }
}
crate::win64_bridge!(fn gcvt(f64, i32, *mut u8) -> *mut u8);
crate::win64_bridge!(fn gcvt_s(*mut u8, usize, f64, i32) -> i32);

// Register the positional Win64 bridge on ARM64, not the typed host function.
// Plain conversions read XMM0, secure conversions read XMM2 and the latter
// receive the two integer output pointers in Win64 stack slots 5 and 6.
// @exports _ecvt _ecvt_s _fcvt _fcvt_s _gcvt _gcvt_s
pub(crate) const _ecvt: *const () = crate::bridge_entry!(ecvt);
pub(crate) const _ecvt_s: *const () = crate::bridge_entry!(ecvt_s);
pub(crate) const _fcvt: *const () = crate::bridge_entry!(fcvt);
pub(crate) const _fcvt_s: *const () = crate::bridge_entry!(fcvt_s);
pub(crate) const _gcvt: *const () = crate::bridge_entry!(gcvt);
pub(crate) const _gcvt_s: *const () = crate::bridge_entry!(gcvt_s);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ucrt::{locale, runtime};

    unsafe fn string(buffer: *const u8) -> Vec<u8> {
        CStr::from_ptr(buffer.cast()).to_bytes().to_vec()
    }

    #[test]
    fn digit_strings_round_carry_sign_and_subresolution_values() {
        // Wine tests/printf.c test_xcvt plus halfway cases that distinguish
        // CRT legacy rounding from Rust's default nearest-even formatting.
        let cases = [
            (45.0, 2, "45", 2, "4500", 2),
            (0.0001, 1, "1", -3, "", -3),
            (0.0001, 10, "1000000000", -3, "1000000", -3),
            (-111.0001, 5, "11100", 3, "11100010", 3),
            (999999999999.9, 3, "100", 13, "999999999999900", 12),
            (-0.0, 5, "00000", 0, "00000", 0),
            (-0.0, -1, "", 0, "", 0),
            (-123.0001, -1, "", 3, "12", 3),
            (99.99, 1, "1", 3, "1000", 3),
            (0.0063, 2, "63", -2, "1", -1),
            (0.09999999996, 2, "10", 0, "10", 0),
            (0.6, 0, "", 1, "1", 1),
            (0.49, 0, "", 0, "", 0),
            (-0.125, 2, "13", 0, "13", 0),
            (2.5, 1, "3", 1, "25", 1),
            (f64::NAN, 2, "1$", 1, "1#R", 1),
            (-f64::NAN, 5, "1#IND", 1, "1#IND0", 1),
            (f64::INFINITY, 5, "1#INF", 1, "1#INF0", 1),
            (f64::from_bits(1), 5, "49407", -323, "", -323),
        ];
        unsafe {
            let mut offsets = [0xccu8; 11];
            let point = offsets.as_mut_ptr().add(1).cast::<i32>();
            let sign = offsets.as_mut_ptr().add(6).cast::<i32>();
            for (value, count, e, ep, f, fp) in cases {
                let expected_sign = i32::from(value.is_sign_negative());
                let p = ecvt(value, count, point, sign);
                assert_eq!(string(p), e.as_bytes(), "ecvt({value}, {count})");
                assert_eq!((point.read_unaligned(), sign.read_unaligned()), (ep, expected_sign));
                assert_eq!(p, fcvt(value, count, point, sign));
                assert_eq!(string(p), f.as_bytes(), "fcvt({value}, {count})");
                assert_eq!((point.read_unaligned(), sign.read_unaligned()), (fp, expected_sign));

                let mut out = [0xabu8; 34];
                let q = out.as_mut_ptr().add(1);
                assert_eq!(ecvt_s(q, 32, value, count, point, sign), 0);
                assert_eq!(string(q), e.as_bytes());
                assert_eq!((point.read_unaligned(), sign.read_unaligned()), (ep, expected_sign));
                assert_eq!(fcvt_s(q, 32, value, count, point, sign), 0);
                assert_eq!(string(q), f.as_bytes());
                assert_eq!((point.read_unaligned(), sign.read_unaligned()), (fp, expected_sign));
                assert_eq!((out[0], out[33]), (0xab, 0xab));
            }
            assert_eq!((offsets[0], offsets[5], offsets[10]), (0xcc, 0xcc, 0xcc));
        }
    }

    #[test]
    fn per_thread_digit_buffer_caps_counts_without_affecting_secure_outputs() {
        unsafe {
            let (mut point, mut sign) = (0, 0);
            let p = ecvt(-1.0, i32::MAX, &mut point, &mut sign);
            assert_eq!(string(p).len(), CVTBUFSIZE - 2);
            assert_eq!((point, sign), (1, 1));
            std::thread::spawn(|| {
                let (mut point, mut sign) = (0, 0);
                assert_eq!(string(fcvt(7.25, 2, &mut point, &mut sign)), b"725");
            })
            .join()
            .unwrap();
            assert_eq!(string(p)[0], b'1');
            assert_eq!(string(p).len(), CVTBUFSIZE - 2);
            assert_eq!(p, fcvt(f64::MAX, i32::MAX, &mut point, &mut sign));
            assert_eq!(string(p).len(), CVTBUFSIZE - 2);
            assert_eq!((point, sign), (309, 0));

            let mut out = [0xabu8; 403];
            assert_eq!(ecvt_s(out.as_mut_ptr(), 402, 0.125, 400, &mut point, &mut sign), 0);
            assert_eq!(&out[..3], b"125");
            assert!(out[3..400].iter().all(|&b| b == b'0'));
            assert_eq!(&out[400..], &[0, 0xab, 0xab]);
            assert_eq!(string(p).len(), CVTBUFSIZE - 2);
        }
    }

    #[test]
    fn general_format_uses_original_magnitude_and_locale_radix() {
        assert_eq!(general_digits(1.2, 5, 32, b","), Ok(b"1,2".to_vec()));
        assert_eq!(general_digits(0.125, 2, 32, b"."), Ok(b"0.13".to_vec()));
        assert_eq!(general_digits(0.0125, 2, 32, b"."), Ok(b"1.3e-002".to_vec()));
        assert_eq!(general_digits(-123456.0, 3, 32, b"."), Ok(b"-1.23e+005".to_vec()));
        assert_eq!(general_digits(999.0, 2, 32, b"."), Ok(b"1.e+003".to_vec()));
        assert_eq!(general_digits(-0.0, 4, 32, b"."), Ok(b"-0.".to_vec()));
        assert_eq!(general_digits(-f64::NAN, 4, 32, b"."), Ok(b"-nan(ind)".to_vec()));
        assert_eq!(general_digits(-f64::NAN, 4, 5, b"."), Ok(b"-nan".to_vec()));
        assert_eq!(general_digits(f64::INFINITY, 1, 3, b"."), Err(errno::ENOMEM));
        unsafe {
            let mut out = [0xabu8; 16];
            let p = out.as_mut_ptr().add(1);
            assert_eq!(gcvt(42.0, 2, p), p);
            assert_eq!(string(p), b"42");
            assert_eq!(gcvt_s(p, 14, -12.0, 2), 0);
            assert_eq!(string(p), b"-12");
            assert_eq!((out[0], out[15]), (0xab, 0xab));
        }
    }

    #[test]
    fn invalid_arguments_report_errno_and_preserve_output_boundaries() {
        thread_local! {
            static CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        }
        unsafe extern "win64" fn handler(_: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64) -> u64 {
            CALLS.set(CALLS.get() + 1);
            0
        }
        struct Restore(usize, i32);
        impl Drop for Restore {
            fn drop(&mut self) {
                unsafe {
                    runtime::_set_thread_local_invalid_parameter_handler(self.0);
                }
                errno::set(self.1);
            }
        }

        unsafe {
            CALLS.set(0);
            let _restore = Restore(
                runtime::_set_thread_local_invalid_parameter_handler(handler as *const () as usize),
                errno::get(),
            );
            let mut buf = [0xabu8; 8];
            let p = buf.as_mut_ptr().add(1);
            let (mut point, mut sign) = (77, 88);
            assert_eq!(ecvt_s(p, 0, 1.0, 1, &mut point, &mut sign), EINVAL);
            assert_eq!(buf[1], 0xab);
            assert_eq!(errno::get(), EINVAL);
            assert_eq!(ecvt_s(p, 4, 1.0, 3, &mut point, &mut sign), ERANGE);
            assert_eq!(errno::get(), ERANGE);
            assert_eq!((point, sign), (77, 88));
            assert_eq!(fcvt_s(p, 4, 99.99, 1, &mut point, &mut sign), ERANGE);
            assert_eq!(fcvt_s(p, 5, 99.99, 1, &mut point, &mut sign), 0);
            assert_eq!(&buf[1..6], b"1000\0");
            assert_eq!((point, sign), (3, 0));
            assert_eq!(fcvt_s(p, 6, 10.0, i32::MAX, &mut point, &mut sign), ERANGE);
            assert_eq!(ecvt_s(p, 6, 1.0, 1, ptr::null_mut(), &mut sign), EINVAL);
            assert!(fcvt(1.0, 0, &mut point, ptr::null_mut()).is_null());
            assert_eq!(gcvt_s(p, 4, 123456.0, 2), ERANGE);
            assert!(gcvt(1.2, -1, p).is_null());
            assert_eq!(errno::get(), ERANGE);
            assert_eq!(gcvt_s(ptr::null_mut(), 6, 1.2, 1), EINVAL);
            assert_eq!(_atoldbl(p, ptr::null()), EINVAL);
            assert_eq!(errno::get(), EINVAL);
            assert_eq!(CALLS.get(), 10);
            assert_eq!((buf[0], buf[1], buf[6], buf[7]), (0xab, 0, 0xab, 0xab));
        }
    }

    #[test]
    fn packed_extended_precision_rounding_and_range() {
        let cases = [
            (" -0.0", 0, 0x8000, 0),
            ("-invalid", 0, 0, 0),
            ("1e0", INTEGER_BIT, 0x3fff, 0),
            ("18446744073709551617", INTEGER_BIT, 0x403f, 0),
            ("18446744073709551619", INTEGER_BIT + 2, 0x403f, 0),
            ("0x1.0000000000000001p0", INTEGER_BIT, 0x3fff, 0),
            ("0x1.0000000000000001000001p0", INTEGER_BIT + 1, 0x3fff, 0),
            ("0x1.fffffffffffffffep-16383", INTEGER_BIT, 1, 0),
            ("0x1.fffffffffffffffep16383", u64::MAX, 0x7ffe, 0),
            ("0x1.ffffffffffffffffp16383", INTEGER_BIT, 0x7fff, OVERFLOW),
            ("-0x1p-16446", 0, 0x8000, UNDERFLOW),
            ("1.7976931348623158e+308", 0xffff_ffff_ffff_fbaf, 0x43fe, 0),
            ("1.7976931348623159e+308", 0xffff_ffff_ffff_ffb1, 0x43fe, 0),
            ("3.65e-4951", 1, 0, 0),
            ("1.18e4932", 0xfde7_f18a_6806_7525, 0x7ffe, 0),
            ("-1.19e4932", INTEGER_BIT, 0xffff, OVERFLOW),
            ("-1e-9999999999999999999999", 0, 0x8000, UNDERFLOW),
            ("-inf", INTEGER_BIT, 0xffff, 0),
            ("nan", u64::MAX, 0x7fff, 0),
        ];
        unsafe {
            let mut bytes = [0xccu8; 12];
            let out = bytes.as_mut_ptr().add(1);
            let loc = locale::_create_locale(4, b"C\0".as_ptr());
            assert!(!loc.is_null());
            let saved = errno::get();
            errno::set(123);
            for (input, mantissa, exponent, code) in cases {
                let s = std::ffi::CString::new(input).unwrap();
                assert_eq!(_atoldbl_l(out, s.as_ptr().cast(), loc), code, "{input}");
                assert_eq!(out.cast::<u64>().read_unaligned(), mantissa, "{input}");
                assert_eq!(out.add(8).cast::<u16>().read_unaligned(), exponent, "{input}");
                assert_eq!((bytes[0], bytes[11]), (0xcc, 0xcc));
                assert_eq!(errno::get(), 123);
            }
            errno::set(saved);
            locale::_free_locale(loc);
            let de = locale::_create_locale(4, b"de-DE\0".as_ptr());
            assert!(!de.is_null());
            assert_eq!(_atoldbl_l(out, b"\t-1,5D1!\0".as_ptr(), de), 0);
            assert_eq!(out.cast::<u64>().read_unaligned(), 0xf000_0000_0000_0000);
            assert_eq!(out.add(8).cast::<u16>().read_unaligned(), 0xc002);
            locale::_free_locale(de);
        }
    }

    #[test]
    fn legacy_end_pointer_and_return_codes() {
        unsafe {
            let mut out = [0; 10];
            let mut end_buf = [0xccu8; 10];
            let end = end_buf.as_mut_ptr().add(1).cast::<*const u8>();
            for (input, consumed, code) in [
                ("  -inf", 0, 4),
                ("nan", 0, 4),
                ("0x10", 1, 0),
                ("  +12d-1x", 8, 0),
                (" -12e+?", 4, 0),
                ("1e99999", 7, 2),
                ("1e-99999", 8, 1),
            ] {
                let s = std::ffi::CString::new(input).unwrap();
                let p = s.as_ptr().cast::<u8>();
                assert_eq!(string_to_ldouble(out.as_mut_ptr(), end, p, 0, ptr::null_mut()), code);
                assert_eq!(end.read_unaligned(), p.add(consumed), "{input}");
                assert_eq!((end_buf[0], end_buf[9]), (0xcc, 0xcc));
            }
            assert_eq!(legacy_atoldbl(out.as_mut_ptr(), b"0x10\0".as_ptr(), ptr::null_mut()), 0);
            assert_eq!(out, [0; 10]);
            assert_eq!(_atoldbl(out.as_mut_ptr(), b"0x10\0".as_ptr()), 0);
            assert_eq!(out[7..], [0x80, 3, 0x40]);
        }
    }

    #[test]
    fn legacy_unknown_flags_reject_valid_numbers_without_consuming_input() {
        #[repr(align(8))]
        struct Aligned<const N: usize>([u8; N]);

        unsafe {
            let saved = errno::get();
            let input = b"  -12.5e3!\0".as_ptr();
            for flags in [1, i32::MIN, -1] {
                let mut value = Aligned([0xa5; 12]);
                let mut cursor = Aligned([0xcc; 10]);
                let out = value.0.as_mut_ptr().add(1);
                let end = cursor.0.as_mut_ptr().add(1).cast::<*const u8>();
                errno::set(73);
                assert_eq!(string_to_ldouble(out, end, input, flags, ptr::null_mut()), 4);
                assert_eq!(errno::get(), EINVAL);
                assert_eq!(end.read_unaligned(), input);
                assert_eq!(&value.0[1..11], &[0; 10]);
                assert_eq!((value.0[0], value.0[11]), (0xa5, 0xa5));
                assert_eq!((cursor.0[0], cursor.0[9]), (0xcc, 0xcc));
            }
            errno::set(saved);
        }
    }

    #[test]
    fn registered_calls_use_the_guest_xmm_and_stack_positions() {
        for (name, entry) in [
            ("_ecvt", crate::bridge_entry!(ecvt)),
            ("_ecvt_s", crate::bridge_entry!(ecvt_s)),
            ("_fcvt", crate::bridge_entry!(fcvt)),
            ("_fcvt_s", crate::bridge_entry!(fcvt_s)),
            ("_gcvt", crate::bridge_entry!(gcvt)),
            ("_gcvt_s", crate::bridge_entry!(gcvt_s)),
            ("_atoldbl", _atoldbl as *const ()),
            ("_atoldbl_l", _atoldbl_l as *const ()),
        ] {
            assert_eq!(crate::lookup("ucrtbase.dll", name), Some(entry), "{name}");
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            let mut out = [0xabu8; 16];
            let (mut point, mut sign) = (0i32, 0i32);
            let dp = ptr::addr_of_mut!(point) as u64;
            let sg = ptr::addr_of_mut!(sign) as u64;
            let rc = fcvt_s::bridge(
                out.as_mut_ptr() as u64,
                16,
                0,
                0xdead_beef_0000_0002,
                dp,
                sg,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                7.0,
                8.0,
                -123.25,
                9.0,
            );
            assert_eq!(rc, 0);
            assert_eq!(&out[..6], b"12325\0");
            assert_eq!((point, sign), (3, 1));
            let p = ecvt::bridge(0, 3, dp, sg, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0.125, 8.0, 9.0, 10.0);
            assert_eq!(string(p), b"125");
            assert_eq!((point, sign), (0, 0));
        }
    }
}
