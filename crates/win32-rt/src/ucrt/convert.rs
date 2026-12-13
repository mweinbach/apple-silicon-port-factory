//! Number <-> string conversion (`strto*`, `ato*`, `_itoa`, ...), multibyte
//! conversion (`mbstowcs` & co., following the CRT locale code page) and
//! `<stdlib.h>` utilities (qsort, bsearch, rand).

// Numeric, multibyte, and array utility behavior adapted from Wine 12.0-rc2,
// dlls/msvcrt/{string,wcs,mbcs,misc}.c and dlls/ucrtbase/ucrtbase.spec.
// Copyright 1996,1998 Marcus Meissner, 1996 Jukka Iivonen, 1997,2000 Uwe Bonnes,
// 1999 Alexandre Julliard, 2000 Jon Griffiths. LGPL-2.1-or-later.

use super::errno::{self, EILSEQ, EINVAL, ERANGE};
use super::locale::{locale_obj_cp, mb_cp};
use super::runtime::invalid_parameter;
use std::ffi::c_void;

// ---------------------------------------------------------------------------
// Integer parsing
// ---------------------------------------------------------------------------

fn is_space(c: u32) -> bool {
    c == 0x20 || (0x09..=0x0D).contains(&c)
}

/// Returns (magnitude, negative, units consumed (0 = no conversion), overflowed u64).
unsafe fn scan_int(get: &dyn Fn(usize) -> u32, mut base: u32, legacy: bool) -> (u64, bool, usize, bool) {
    let mut i = 0;
    while is_space(get(i)) {
        i += 1;
    }
    let mut neg = false;
    match get(i) {
        0x2B => i += 1,
        0x2D => {
            neg = true;
            i += 1
        }
        _ => {}
    }
    let digit = |c: u32| -> Option<u32> {
        match c {
            0x30..=0x39 => Some(c - 0x30),
            0x41..=0x5A => Some(c - 0x41 + 10),
            0x61..=0x7A => Some(c - 0x61 + 10),
            _ => None,
        }
    };
    // Older CRTs consume a hex prefix before testing for a digit. A
    // prefix with no digits is then no conversion, even for "-0x".
    if (base == 0 || base == 16) && get(i) == 0x30 && (get(i + 1) | 0x20) == 0x78
        && (legacy || digit(get(i + 2)).is_some_and(|d| d < 16))
    {
        i += 2;
        base = 16;
    } else if base == 0 {
        base = if get(i) == 0x30 { 8 } else { 10 };
    }
    if !(2..=36).contains(&base) {
        return (0, false, 0, false);
    }
    let start = i;
    let mut v: u64 = 0;
    let mut over = false;
    while let Some(d) = digit(get(i)) {
        if d >= base {
            break;
        }
        match v.checked_mul(base as u64).and_then(|x| x.checked_add(d as u64)) {
            Some(n) => v = n,
            None => over = true,
        }
        i += 1;
    }
    if i == start {
        return (0, false, 0, false);
    }
    (v, neg, i, over)
}

// Wine's wctoint accepts a fixed subset of Unicode decimal digits, including
// full-width forms. The same mapping applies to the zero in octal/hex prefixes.
// It deliberately excludes superscripts, full-width letters and Tamil digits.
fn wide_numeric_unit(c: u16) -> u32 {
    if c < 128 {
        return c.into();
    }
    const ZEROS: &[u16] = &[
        0x0660, 0x06f0, 0x0966, 0x09e6, 0x0a66, 0x0ae6, 0x0b66, 0x0c66, 0x0ce6,
        0x0d66, 0x0e50, 0x0ed0, 0x0f20, 0x1040, 0x17e0, 0x1810, 0xff10,
    ];
    for &zero in ZEROS {
        if c < zero {
            break;
        }
        if c - zero < 10 {
            return 0x30 + u32::from(c - zero);
        }
    }
    wide_space(c)
}

fn wide_space(c: u16) -> u32 {
    if c >= 0x80 && char::from_u32(c.into()).is_some_and(char::is_whitespace) {
        0x20
    } else {
        c.into()
    }
}

unsafe fn narrow_space(c: u8, locale: *mut c_void) -> u32 {
    if c >= 0x80 && super::string::_isspace_l(c.into(), locale) != 0 {
        0x20
    } else {
        c.into()
    }
}

pub(crate) unsafe fn narrow_int(c: u8, locale: *mut c_void) -> u32 {
    if c.is_ascii_uppercase() {
        super::string::_tolower_l(c.into(), locale) as u32
    } else {
        narrow_space(c, locale)
    }
}

pub(crate) unsafe fn wide_int(c: u16, _locale: *mut c_void) -> u32 {
    // Like _iswspace_l, the Windows wide classification is locale independent.
    wide_numeric_unit(c)
}

pub(crate) unsafe fn parse_integer<T: Copy>(
    src: *const T,
    end: *mut *const T,
    base: i32,
    get: impl Fn(T) -> u32,
    signed: bool,
    max: u64,
    name: &'static str,
    legacy: Option<fn(&str)>,
) -> u64 {
    if src.is_null() || (base != 0 && !(2..=36).contains(&base)) {
        // Wine msvcrt/{string,wcs}.c validates before initializing endptr.
        if legacy.is_none() && !end.is_null() {
            end.write_unaligned(src);
        }
        errno::set(EINVAL);
        legacy.unwrap_or(invalid_parameter)(name);
        return 0;
    }
    let (magnitude, negative, used, overflow) =
        scan_int(&|i| get(src.add(i).read_unaligned()), base as u32, legacy.is_some());
    if !end.is_null() {
        end.write_unaligned(src.add(used));
    }
    let limit = max + u64::from(signed && negative);
    if overflow || magnitude > limit {
        errno::set(ERANGE);
        // Wine's legacy unsigned parsers negate even a saturated maximum.
        return if negative && (signed || legacy.is_some()) { limit.wrapping_neg() } else { max };
    }
    if negative { magnitude.wrapping_neg() } else { magnitude }
}

macro_rules! strto {
    ($plain:ident, $localized:ident, $unit:ty, $get:ident, $result:ty) => {
        pub unsafe extern "win64" fn $plain(s: *const $unit, end: *mut *const $unit, base: i32) -> $result {
            $localized(s, end, base, std::ptr::null_mut())
        }
        pub unsafe extern "win64" fn $localized(
            s: *const $unit, end: *mut *const $unit, base: i32, locale: *mut c_void,
        ) -> $result {
            parse_integer(s, end, base, |c| $get(c, locale), <$result>::MIN != 0,
                          <$result>::MAX as u64, stringify!($localized), None) as $result
        }
    };
}

// LLP64: long is 32 bits, long long and intmax_t are 64 bits.
strto!(strtol, _strtol_l, u8, narrow_int, i32);
strto!(strtoll, _strtoll_l, u8, narrow_int, i64);
strto!(_strtoi64, _strtoi64_l, u8, narrow_int, i64);
strto!(strtoimax, _strtoimax_l, u8, narrow_int, i64);
strto!(strtoul, _strtoul_l, u8, narrow_int, u32);
strto!(strtoull, _strtoull_l, u8, narrow_int, u64);
strto!(_strtoui64, _strtoui64_l, u8, narrow_int, u64);
strto!(strtoumax, _strtoumax_l, u8, narrow_int, u64);
strto!(wcstol, _wcstol_l, u16, wide_int, i32);
strto!(wcstoll, _wcstoll_l, u16, wide_int, i64);
strto!(_wcstoi64, _wcstoi64_l, u16, wide_int, i64);
strto!(wcstoimax, _wcstoimax_l, u16, wide_int, i64);
strto!(wcstoul, _wcstoul_l, u16, wide_int, u32);
strto!(wcstoull, _wcstoull_l, u16, wide_int, u64);
strto!(_wcstoui64, _wcstoui64_l, u16, wide_int, u64);
strto!(wcstoumax, _wcstoumax_l, u16, wide_int, u64);
// @exports strtol wcstol strtoll wcstoll _strtoi64 _wcstoi64 strtoimax wcstoimax
// @exports strtoul wcstoul strtoull wcstoull _strtoui64 _wcstoui64 strtoumax wcstoumax
// @exports _strtol_l _wcstol_l _strtoll_l _wcstoll_l _strtoi64_l _wcstoi64_l _strtoimax_l _wcstoimax_l
// @exports _strtoul_l _wcstoul_l _strtoull_l _wcstoull_l _strtoui64_l _wcstoui64_l _strtoumax_l _wcstoumax_l

macro_rules! decimal_int {
    ($plain:ident, $localized:ident, $unit:ty, $parse:ident, $result:ty) => {
        pub unsafe extern "win64" fn $plain(s: *const $unit) -> $result {
            $localized(s, std::ptr::null_mut())
        }
        pub unsafe extern "win64" fn $localized(s: *const $unit, locale: *mut c_void) -> $result {
            $parse(s, std::ptr::null_mut(), 10, locale)
        }
    };
}

decimal_int!(atoi, _atoi_l, u8, _strtol_l, i32);
decimal_int!(atol, _atol_l, u8, _strtol_l, i32);
decimal_int!(atoll, _atoll_l, u8, _strtoll_l, i64);
decimal_int!(_atoi64, _atoi64_l, u8, _strtoi64_l, i64);
decimal_int!(_wtoi, _wtoi_l, u16, _wcstol_l, i32);
decimal_int!(_wtol, _wtol_l, u16, _wcstol_l, i32);
decimal_int!(_wtoll, _wtoll_l, u16, _wcstoll_l, i64);
decimal_int!(_wtoi64, _wtoi64_l, u16, _wcstoi64_l, i64);
// @exports atoi atol atoll _atoi64 _wtoi _wtol _wtoll _wtoi64
// @exports _atoi_l _atol_l _atoll_l _atoi64_l _wtoi_l _wtol_l _wtoll_l _wtoi64_l

// ---------------------------------------------------------------------------
// Floating point parsing
// ---------------------------------------------------------------------------

/// Parse the longest valid floating-point prefix using ASCII `'.'` as decimal separator.
pub fn scan_float(get: &dyn Fn(usize) -> u32) -> (f64, usize, bool) {
    scan_float_with_dec(get, &[b'.' as u32])
}

/// Construct an exact IEEE-754 binary64 from `(-1)^neg * (mant + sticky_eps) * 2^exp2`
/// using round-to-nearest-even. Returns `(value, range_err)`.
fn build_hex_f64(neg: bool, mant: u64, sticky: bool, exp2: i64) -> (f64, bool) {
    let sign_bit = if neg { 1u64 << 63 } else { 0 };
    if mant == 0 {
        return (f64::from_bits(sign_bit), false);
    }
    let lz = mant.leading_zeros() as i64;
    let norm = mant << lz; // bit 63 is 1
    let mut exp = exp2.saturating_add(63 - lz);
    if exp > 1023 {
        return (f64::from_bits(sign_bit | (0x7FFu64 << 52)), true);
    }
    if exp >= -1022 {
        let mut sig = norm >> 11;
        let rem = norm & 0x7FF;
        let round_up = rem > 0x400 || (rem == 0x400 && (sticky || (sig & 1) != 0));
        sig += u64::from(round_up);
        if sig == (1u64 << 53) {
            sig >>= 1;
            exp += 1;
            if exp > 1023 {
                return (f64::from_bits(sign_bit | (0x7FFu64 << 52)), true);
            }
        }
        let bits = sign_bit | (((exp + 1023) as u64) << 52) | (sig & ((1u64 << 52) - 1));
        return (f64::from_bits(bits), false);
    }
    let shift = 11u64.saturating_add((-1022 - exp) as u64);
    if shift > 64 {
        return (f64::from_bits(sign_bit), true);
    }
    let sig = if shift == 64 {
        let round_up = (norm & !(1u64 << 63)) != 0 || sticky;
        u64::from(round_up)
    } else {
        let s = shift as u32;
        let mut q = norm >> s;
        let half = 1u64 << (s - 1);
        let rem = norm & ((1u64 << s) - 1);
        let round_up = rem > half || (rem == half && (sticky || (q & 1) != 0));
        q += u64::from(round_up);
        q
    };
    if sig == 0 {
        (f64::from_bits(sign_bit), true)
    } else if sig == (1u64 << 52) {
        (f64::from_bits(sign_bit | (1u64 << 52)), false)
    } else {
        (f64::from_bits(sign_bit | sig), false)
    }
}

/// Parse the longest valid floating-point prefix recognizing `dec` as the `LC_NUMERIC`
/// radix separator (for both decimal and hexadecimal floats). Returns `(value, consumed, range_err)`.
pub fn scan_float_with_dec(get: &dyn Fn(usize) -> u32, dec: &[u32]) -> (f64, usize, bool) {
    let matches_dec = |k: usize| -> bool {
        !dec.is_empty() && dec.iter().enumerate().all(|(idx, &u)| get(k + idx) == u)
    };
    let mut i = 0;
    while is_space(get(i)) {
        i += 1;
    }
    let start_num = i;
    let mut neg = false;
    match get(i) {
        0x2B => i += 1,
        0x2D => {
            neg = true;
            i += 1
        }
        _ => {}
    }
    let lower = |k: usize| u8::try_from(get(k)).unwrap_or(0).to_ascii_lowercase();
    let matches = |k: usize, w: &str| w.bytes().enumerate().all(|(j, b)| get(k + j) < 0x80 && lower(k + j) == b);
    let sign = if neg { -1.0 } else { 1.0 };
    if matches(i, "infinity") {
        return (sign * f64::INFINITY, i + 8, false);
    }
    if matches(i, "inf") {
        return (sign * f64::INFINITY, i + 3, false);
    }
    if matches(i, "nan") {
        let mut j = i + 3;
        if get(j) == b'(' as u32 {
            let mut k = j + 1;
            while (get(k) as u8).is_ascii_alphanumeric() && get(k) < 0x80 || get(k) == b'_' as u32 {
                k += 1;
            }
            if get(k) == b')' as u32 {
                j = k + 1;
            }
        }
        let nan = if neg { -f64::NAN } else { f64::NAN };
        return (nan, j, false);
    }
    // Hex float
    if get(i) == b'0' as u32 && lower(i + 1) == b'x' {
        let mut j = i + 2;
        let hexd = |c: u32| (c as u8 as char).to_digit(16).filter(|_| c < 0x80);
        let mut mant: u64 = 0;
        let mut sticky = false;
        let mut exp: i64 = 0;
        let mut any = false;
        let mut seen_dot = false;
        loop {
            let c = get(j);
            if let Some(d) = hexd(c) {
                any = true;
                if mant < (1u64 << 60) {
                    mant = mant * 16 + d as u64;
                    if seen_dot {
                        exp = exp.saturating_sub(4);
                    }
                } else {
                    if d != 0 {
                        sticky = true;
                    }
                    if !seen_dot {
                        exp = exp.saturating_add(4);
                    }
                }
                j += 1;
            } else if !seen_dot && matches_dec(j) {
                seen_dot = true;
                j += dec.len();
            } else {
                break;
            }
        }
        if !any {
            // "0x" without digits: just the "0" converts.
            return (0.0 * sign, i + 1, false);
        }
        if lower(j) == b'p' {
            let mut k = j + 1;
            let mut eneg = false;
            if get(k) == b'+' as u32 || get(k) == b'-' as u32 {
                eneg = get(k) == b'-' as u32;
                k += 1;
            }
            if (get(k) as u8).is_ascii_digit() && get(k) < 0x80 {
                let mut e: i64 = 0;
                while (get(k) as u8).is_ascii_digit() && get(k) < 0x80 {
                    e = (e * 10 + (get(k) - 0x30) as i64).min(1_000_000_000);
                    k += 1;
                }
                exp = exp.saturating_add(if eneg { -e } else { e });
                j = k;
            }
        }
        let (v, range) = build_hex_f64(neg, mant, sticky, exp);
        return (v, j, range);
    }
    // Decimal
    let mut s = String::new();
    if neg {
        s.push('-');
    }
    let mut j = i;
    let mut digits = 0;
    while (get(j) as u8).is_ascii_digit() && get(j) < 0x80 {
        s.push(get(j) as u8 as char);
        j += 1;
        digits += 1;
    }
    if matches_dec(j) {
        let mut k = j + dec.len();
        let mut frac = String::from(".");
        while (get(k) as u8).is_ascii_digit() && get(k) < 0x80 {
            frac.push(get(k) as u8 as char);
            k += 1;
            digits += 1;
        }
        if digits > 0 {
            s.push_str(&frac);
            j = k;
        }
    }
    if digits == 0 {
        let _ = start_num;
        return (0.0, 0, false);
    }
    if lower(j) == b'e' {
        let mut k = j + 1;
        let mut e = String::from("e");
        if get(k) == b'+' as u32 || get(k) == b'-' as u32 {
            e.push(get(k) as u8 as char);
            k += 1;
        }
        if (get(k) as u8).is_ascii_digit() && get(k) < 0x80 {
            while (get(k) as u8).is_ascii_digit() && get(k) < 0x80 {
                e.push(get(k) as u8 as char);
                k += 1;
            }
            s.push_str(&e);
            j = k;
        }
    }
    let v: f64 = s.parse().unwrap_or(0.0);
    let nonzero_digits = s.bytes().take_while(|&b| b != b'e').any(|b| (b'1'..=b'9').contains(&b));
    let range = v.is_infinite() || (v == 0.0 && nonzero_digits);
    (v, j, range)
}

unsafe fn parse_double(s: *const u8, end: *mut *const u8, loc: *mut c_void) -> (f64, bool) {
    if s.is_null() {
        errno::set(EINVAL);
        if !end.is_null() {
            end.write_unaligned(s);
        }
        invalid_parameter("strtod");
        return (0.0, false);
    }
    let dec_bytes = super::locale::numeric_decimal_narrow(loc);
    let mut dec_buf = [0u32; 8];
    let dec_len = dec_bytes.len().min(dec_buf.len());
    for (idx, &b) in dec_bytes[..dec_len].iter().enumerate() {
        dec_buf[idx] = b as u32;
    }
    let (v, n, range) = scan_float_with_dec(&|i| narrow_space(*s.add(i), loc), &dec_buf[..dec_len]);
    if !end.is_null() {
        end.write_unaligned(s.add(n));
    }
    (v, range)
}

unsafe fn strtod_impl(s: *const u8, end: *mut *const u8, loc: *mut c_void) -> f64 {
    let (value, range) = parse_double(s, end, loc);
    if range {
        errno::set(ERANGE);
    }
    value
}

unsafe fn wcstod_impl(s: *const u16, end: *mut *const u16, loc: *mut c_void) -> f64 {
    if s.is_null() {
        errno::set(EINVAL);
        if !end.is_null() {
            end.write_unaligned(s);
        }
        invalid_parameter("wcstod");
        return 0.0;
    }
    let dec_units = super::locale::numeric_decimal_wide(loc);
    let mut dec_buf = [0u32; 8];
    let dec_len = dec_units.len().min(dec_buf.len());
    for (idx, &u) in dec_units[..dec_len].iter().enumerate() {
        dec_buf[idx] = u as u32;
    }
    let (v, n, range) = scan_float_with_dec(&|i| wide_space(s.add(i).read_unaligned()), &dec_buf[..dec_len]);
    if range {
        errno::set(ERANGE);
    }
    if !end.is_null() {
        std::ptr::write_unaligned(end, s.add(n));
    }
    v
}

fn float_result(value: f64) -> f32 {
    let f = value as f32;
    if value.is_finite() && value != 0.0 && (f.is_infinite() || f == 0.0) {
        errno::set(ERANGE);
    }
    f
}

pub unsafe extern "win64" fn strtod(s: *const u8, end: *mut *const u8) -> f64 {
    strtod_impl(s, end, std::ptr::null_mut())
}
pub unsafe extern "win64" fn strtof(s: *const u8, end: *mut *const u8) -> f32 {
    float_result(strtod(s, end))
}
pub unsafe extern "win64" fn strtold(s: *const u8, end: *mut *const u8) -> f64 {
    strtod(s, end)
}
pub unsafe extern "win64" fn _strtod_l(s: *const u8, end: *mut *const u8, l: *mut c_void) -> f64 {
    strtod_impl(s, end, l)
}
pub unsafe extern "win64" fn _strtold_l(s: *const u8, end: *mut *const u8, l: *mut c_void) -> f64 {
    strtod_impl(s, end, l)
}
pub unsafe extern "win64" fn _strtof_l(s: *const u8, end: *mut *const u8, l: *mut c_void) -> f32 {
    float_result(strtod_impl(s, end, l))
}
pub unsafe extern "win64" fn atof(s: *const u8) -> f64 {
    strtod(s, std::ptr::null_mut())
}
pub unsafe extern "win64" fn _atof_l(s: *const u8, l: *mut c_void) -> f64 {
    strtod_impl(s, std::ptr::null_mut(), l)
}
pub unsafe extern "win64" fn wcstod(s: *const u16, end: *mut *const u16) -> f64 {
    wcstod_impl(s, end, std::ptr::null_mut())
}
pub unsafe extern "win64" fn wcstof(s: *const u16, end: *mut *const u16) -> f32 {
    float_result(wcstod(s, end))
}
pub unsafe extern "win64" fn wcstold(s: *const u16, end: *mut *const u16) -> f64 {
    wcstod(s, end)
}
pub unsafe extern "win64" fn _wcstod_l(s: *const u16, end: *mut *const u16, l: *mut c_void) -> f64 {
    wcstod_impl(s, end, l)
}
pub unsafe extern "win64" fn _wcstold_l(s: *const u16, end: *mut *const u16, l: *mut c_void) -> f64 {
    wcstod_impl(s, end, l)
}
pub unsafe extern "win64" fn _wcstof_l(s: *const u16, end: *mut *const u16, l: *mut c_void) -> f32 {
    float_result(wcstod_impl(s, end, l))
}
pub unsafe extern "win64" fn _wtof(s: *const u16) -> f64 {
    wcstod(s, std::ptr::null_mut())
}
pub unsafe extern "win64" fn _wtof_l(s: *const u16, l: *mut c_void) -> f64 {
    wcstod_impl(s, std::ptr::null_mut(), l)
}

// _CRT_FLOAT and _CRT_DOUBLE each contain a single scalar. These APIs report
// subnormal values and range errors via their return code, preserving errno.
const CRT_OVERFLOW: i32 = 3;
const CRT_UNDERFLOW: i32 = 4;

macro_rules! atof_into {
    ($plain:ident, $localized:ident, $ty:ty) => {
        pub unsafe extern "win64" fn $plain(out: *mut $ty, s: *const u8) -> i32 {
            $localized(out, s, std::ptr::null_mut())
        }
        pub unsafe extern "win64" fn $localized(out: *mut $ty, s: *const u8, l: *mut c_void) -> i32 {
            if out.is_null() || s.is_null() {
                errno::set(EINVAL);
                invalid_parameter(stringify!($localized));
                return EINVAL;
            }
            let (d, range) = parse_double(s, std::ptr::null_mut(), l);
            let value = d as $ty;
            out.write_unaligned(value);
            if value.is_infinite() {
                CRT_OVERFLOW
            } else if (d != 0.0 || range) && value.abs() < <$ty>::MIN_POSITIVE {
                CRT_UNDERFLOW
            } else {
                0
            }
        }
    };
}

atof_into!(_atodbl, _atodbl_l, f64);
atof_into!(_atoflt, _atoflt_l, f32);
// @exports _atodbl _atodbl_l _atoflt _atoflt_l

// ---------------------------------------------------------------------------
// Integer -> string
// ---------------------------------------------------------------------------

// Validate the radix before any division, including for the legacy APIs.
// Keep all digits on the stack. At most 64 binary digits or 20 signed decimal
// characters are required for any Win64 integer.
#[derive(Clone, Copy)]
pub(crate) enum IntegerOutput {
    Ucrt,
    Legacy(fn(&str)),
    // Wine _ultoa_s and _ultow_s report errno alone, and _ui64to*_s
    // rejects short buffers with EINVAL before writing any digits.
    LegacyUnsignedLong,
    LegacyUnsigned64(fn(&str)),
}

impl IntegerOutput {
    fn error(self, name: &str, code: i32) -> i32 {
        errno::set(code);
        match self {
            Self::Ucrt => invalid_parameter(name),
            Self::Legacy(f) | Self::LegacyUnsigned64(f) => f(name),
            Self::LegacyUnsignedLong => {}
        }
        code
    }
}

pub(crate) unsafe fn write_integer<T: From<u8>>(
    mut magnitude: u64, negative: bool, buf: *mut T, size: usize, radix: i32, name: &'static str,
    policy: IntegerOutput,
) -> i32 {
    if buf.is_null() || size == 0 {
        return policy.error(name, EINVAL);
    }
    let sign = usize::from(negative);
    if matches!(policy, IntegerOutput::Ucrt) && size <= 1 + sign {
        // UCRT convert/xtoa.cpp checks the minimum size before the radix.
        buf.write_unaligned(T::from(0));
        return policy.error(name, ERANGE);
    }
    if !(2..=36).contains(&radix) {
        buf.write_unaligned(T::from(0));
        return policy.error(name, EINVAL);
    }
    let mut digits = [0u8; 64];
    let mut len = 0;
    loop {
        let d = (magnitude % radix as u64) as u8;
        digits[len] = if d < 10 { b'0' + d } else { b'a' + d - 10 };
        len += 1;
        magnitude /= radix as u64;
        if magnitude == 0 {
            break;
        }
    }
    if negative {
        digits[len] = b'-';
        len += 1;
    }
    if len >= size {
        if matches!(policy, IntegerOutput::LegacyUnsigned64(_)) {
            return policy.error(name, EINVAL);
        }
        // The conversion builds digits least significant first and clears
        // just the first character on overflow. Preserve the observable tail
        // and stay inside the provided span, including a one-byte buffer.
        // Wine dlls/msvcrt/tests/string.c test__itoa_s covers both signs.
        for i in 1..size {
            buf.add(i).write_unaligned(T::from(digits[i - sign]));
        }
        buf.write_unaligned(T::from(0));
        return policy.error(name, ERANGE);
    }
    for (i, &digit) in digits[..len].iter().rev().enumerate() {
        buf.add(i).write_unaligned(T::from(digit));
    }
    buf.add(len).write_unaligned(T::from(0));
    0
}

macro_rules! integer_output {
    ($plain:ident, $secure:ident, $value:ty, $unsigned:ty, $unit:ty) => {
        pub unsafe extern "win64" fn $plain(v: $value, buf: *mut $unit, radix: i32) -> *mut $unit {
            if $secure(v, buf, usize::MAX, radix) == 0 { buf } else { std::ptr::null_mut() }
        }
        pub unsafe extern "win64" fn $secure(v: $value, buf: *mut $unit, size: usize, radix: i32) -> i32 {
            let negative = radix == 10 && (v as i128) < 0;
            let magnitude = if negative { (v as i64).unsigned_abs() } else { v as $unsigned as u64 };
            write_integer(magnitude, negative, buf, size, radix, stringify!($secure), IntegerOutput::Ucrt)
        }
    };
}

integer_output!(_itoa, _itoa_s, i32, u32, u8);
integer_output!(_ltoa, _ltoa_s, i32, u32, u8);
integer_output!(_ultoa, _ultoa_s, u32, u32, u8);
integer_output!(_i64toa, _i64toa_s, i64, u64, u8);
integer_output!(_ui64toa, _ui64toa_s, u64, u64, u8);
integer_output!(_itow, _itow_s, i32, u32, u16);
integer_output!(_ltow, _ltow_s, i32, u32, u16);
integer_output!(_ultow, _ultow_s, u32, u32, u16);
integer_output!(_i64tow, _i64tow_s, i64, u64, u16);
integer_output!(_ui64tow, _ui64tow_s, u64, u64, u16);
// @exports _itoa _ltoa _ultoa _i64toa _ui64toa _itow _ltow _ultow _i64tow _ui64tow
// @exports _itoa_s _ltoa_s _ultoa_s _i64toa_s _ui64toa_s _itow_s _ltow_s _ultow_s _i64tow_s _ui64tow_s

// ---------------------------------------------------------------------------
// Multibyte <-> wide (CRT locale code page: 0 = "C" byte mapping, 65001 = UTF-8)
// ---------------------------------------------------------------------------

/// Decode one multibyte char using `cp` (`0` = "C" 1:1 bytes, `65001` = UTF-8, else Windows code page).
/// Ok((wchar(s), bytes)) / Err(()) = EILSEQ / Ok(None) incomplete.
pub(super) fn mb_decode_cp(cp: u32, bytes: &[u8]) -> Result<Option<(Vec<u16>, usize)>, ()> {
    if bytes.is_empty() {
        return Ok(None);
    }
    if cp == 0 {
        return Ok(Some((vec![bytes[0] as u16], 1)));
    }
    if cp == 65001 {
        let b0 = bytes[0];
        let len = match b0 {
            0x00..=0x7F => 1,
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => return Err(()),
        };
        if bytes.len() < len {
            if bytes[1..].iter().all(|&b| b & 0xC0 == 0x80) {
                return Ok(None);
            }
            return Err(());
        }
        return match std::str::from_utf8(&bytes[..len]) {
            Ok(s) => Ok(Some((s.encode_utf16().collect(), len))),
            Err(_) => Err(()),
        };
    }
    let is_lead = unsafe { crate::kernel32::string::IsDBCSLeadByteEx(cp, bytes[0]) != 0 };
    let len = if is_lead { 2 } else { 1 };
    if bytes.len() < len {
        return Ok(None);
    }
    let w = crate::kernel32::string::decode_cp_to_utf16_strict(cp, &bytes[..len], true).map_err(|_| ())?;
    if w.is_empty() || w.contains(&0xFFFD) {
        return Err(());
    }
    Ok(Some((w, len)))
}

/// Decode one multibyte char using the active CRT `LC_CTYPE` code page.
/// Ok((wchar(s), bytes)) / Err(()) = EILSEQ / Ok(None) incomplete.
fn mb_decode(bytes: &[u8]) -> Result<Option<(Vec<u16>, usize)>, ()> {
    mb_decode_cp(mb_cp(), bytes)
}

pub(super) fn wc_encode_cp(cp: u32, c: u16) -> Result<Vec<u8>, ()> {
    if cp == 0 {
        if c < 256 {
            Ok(vec![c as u8])
        } else {
            Err(())
        }
    } else if cp == 65001 {
        match char::from_u32(c as u32) {
            Some(ch) => Ok(ch.to_string().into_bytes()),
            None => Err(()),
        }
    } else {
        let (bytes, used_default) =
            crate::kernel32::string::encode_utf16_to_cp(cp, &[c], None).map_err(|_| ())?;
        if used_default || bytes.is_empty() {
            Err(())
        } else {
            Ok(bytes)
        }
    }
}

pub(super) fn wc_encode(c: u16) -> Result<Vec<u8>, ()> {
    wc_encode_cp(mb_cp(), c)
}

pub(crate) fn wc_encode_slice_cp(cp: u32, units: &[u16]) -> Result<Vec<u8>, ()> {
    if units.is_empty() {
        return Ok(Vec::new());
    }
    if cp == 0 {
        let mut out = Vec::with_capacity(units.len());
        for &u in units {
            if u < 256 {
                out.push(u as u8);
            } else {
                return Err(());
            }
        }
        Ok(out)
    } else if cp == 65001 {
        let mut out = String::with_capacity(units.len());
        for r in char::decode_utf16(units.iter().copied()) {
            match r {
                Ok(ch) => out.push(ch),
                Err(_) => return Err(()),
            }
        }
        Ok(out.into_bytes())
    } else {
        let (bytes, used_default) =
            crate::kernel32::string::encode_utf16_to_cp(cp, units, None).map_err(|_| ())?;
        if used_default {
            Err(())
        } else {
            Ok(bytes)
        }
    }
}

unsafe fn mbs_to_wcs(dst: *mut u16, src: *const u8, n: usize, cp: u32) -> usize {
    if src.is_null() {
        errno::set(EINVAL);
        return usize::MAX;
    }
    if !dst.is_null() && n == 0 { return 0; }
    let bytes = crate::strings::cstr_slice(src);
    if cp == 0 {
        if dst.is_null() {
            return bytes.len();
        }
        let k = bytes.len().min(n);
        for (i, &b) in bytes[..k].iter().enumerate() {
            std::ptr::write_unaligned(dst.add(i), b as u16);
        }
        if k < n {
            std::ptr::write_unaligned(dst.add(k), 0);
        }
        return k;
    }
    if cp == 65001 {
        if let Ok(s) = std::str::from_utf8(bytes) {
            if bytes.is_ascii() {
                if dst.is_null() {
                    return bytes.len();
                }
                let k = bytes.len().min(n);
                for (i, &b) in bytes[..k].iter().enumerate() {
                    std::ptr::write_unaligned(dst.add(i), b as u16);
                }
                if k < n {
                    std::ptr::write_unaligned(dst.add(k), 0);
                }
                return k;
            }
            if dst.is_null() {
                return s.encode_utf16().count();
            }
            let mut k = 0usize;
            for u in s.encode_utf16() {
                if k >= n {
                    break;
                }
                std::ptr::write_unaligned(dst.add(k), u);
                k += 1;
            }
            if k < n {
                std::ptr::write_unaligned(dst.add(k), 0);
            }
            return k;
        }
    }
    let mut out: Vec<u16> = Vec::with_capacity(if dst.is_null() { bytes.len() } else { bytes.len().min(n) });
    let mut i = 0;
    while i < bytes.len() {
        match mb_decode_cp(cp, &bytes[i..]) {
            Ok(Some((w, k))) => {
                out.extend(w);
                i += k;
            }
            _ => {
                errno::set(EILSEQ);
                return usize::MAX;
            }
        }
        if !dst.is_null() && out.len() >= n {
            break;
        }
    }
    if dst.is_null() {
        return out.len();
    }
    let k = out.len().min(n);
    for (idx, &u) in out[..k].iter().enumerate() {
        std::ptr::write_unaligned(dst.add(idx), u);
    }
    if k < n {
        std::ptr::write_unaligned(dst.add(k), 0);
    }
    k
}

unsafe fn wcs_to_mbs(dst: *mut u8, src: *const u16, n: usize, cp: u32) -> usize {
    if src.is_null() {
        errno::set(EINVAL);
        return usize::MAX;
    }
    if !dst.is_null() && n == 0 { return 0; }
    let len = crate::strings::wcslen(src);
    if cp == 0 {
        let limit = if dst.is_null() { len } else { len.min(n) };
        for i in 0..limit {
            if src.add(i).read_unaligned() >= 256 {
                errno::set(EILSEQ);
                return usize::MAX;
            }
        }
        if dst.is_null() {
            return len;
        }
        for i in 0..limit {
            *dst.add(i) = src.add(i).read_unaligned() as u8;
        }
        if limit < n {
            *dst.add(limit) = 0;
        }
        return limit;
    }
    if cp == 65001 {
        let mut total = 0usize;
        for r in char::decode_utf16((0..len).map(|i| src.add(i).read_unaligned())) {
            match r {
                Ok(ch) => total += ch.len_utf8(),
                Err(_) => {
                    errno::set(EILSEQ);
                    return usize::MAX;
                }
            }
        }
        if dst.is_null() {
            return total;
        }
        let mut written = 0usize;
        let mut buf = [0u8; 4];
        for r in char::decode_utf16((0..len).map(|i| src.add(i).read_unaligned())) {
            let ch = r.unwrap();
            let enc = ch.encode_utf8(&mut buf).as_bytes();
            if written + enc.len() > n {
                break;
            }
            std::ptr::copy_nonoverlapping(enc.as_ptr(), dst.add(written), enc.len());
            written += enc.len();
        }
        if written < n {
            *dst.add(written) = 0;
        }
        return written;
    }
    let mut out: Vec<u8> = Vec::with_capacity(if dst.is_null() { len } else { len.min(n) });
    for i in 0..len {
        let c = src.add(i).read_unaligned();
        match wc_encode_cp(cp, c) {
            Ok(b) => {
                if !dst.is_null() && out.len() + b.len() > n {
                    break;
                }
                out.extend(b);
            }
            Err(()) => {
                errno::set(EILSEQ);
                return usize::MAX;
            }
        }
    }
    if dst.is_null() {
        return out.len();
    }
    std::ptr::copy_nonoverlapping(out.as_ptr(), dst, out.len());
    if out.len() < n {
        *dst.add(out.len()) = 0;
    }
    out.len()
}

pub unsafe extern "win64" fn _mbstowcs_l(
    dst: *mut u16, src: *const u8, n: usize, l: *mut c_void,
) -> usize {
    mbs_to_wcs(dst, src, n, locale_obj_cp(l))
}
pub unsafe extern "win64" fn mbstowcs(dst: *mut u16, src: *const u8, n: usize) -> usize {
    mbs_to_wcs(dst, src, n, mb_cp())
}
pub unsafe extern "win64" fn _wcstombs_l(
    dst: *mut u8, src: *const u16, n: usize, l: *mut c_void,
) -> usize {
    wcs_to_mbs(dst, src, n, locale_obj_cp(l))
}
pub unsafe extern "win64" fn wcstombs(dst: *mut u8, src: *const u16, n: usize) -> usize {
    wcs_to_mbs(dst, src, n, mb_cp())
}

const TRUNCATE: usize = usize::MAX;

pub unsafe extern "win64" fn mbstowcs_s(ret: *mut usize, dst: *mut u16, sz: usize, src: *const u8, count: usize) -> i32 {
    _mbstowcs_s_l(ret, dst, sz, src, count, std::ptr::null_mut())
}

pub unsafe extern "win64" fn _mbstowcs_s_l(
    ret: *mut usize, dst: *mut u16, sz: usize, src: *const u8, count: usize, l: *mut c_void,
) -> i32 {
    secure_convert(ret, dst, sz, src, count, l, None, "mbstowcs_s", mbsrtowcs_cp)
}

pub unsafe extern "win64" fn wcstombs_s(ret: *mut usize, dst: *mut u8, sz: usize, src: *const u16, count: usize) -> i32 {
    _wcstombs_s_l(ret, dst, sz, src, count, std::ptr::null_mut())
}

pub unsafe extern "win64" fn _wcstombs_s_l(
    ret: *mut usize, dst: *mut u8, sz: usize, src: *const u16, count: usize, l: *mut c_void,
) -> i32 {
    secure_convert(ret, dst, sz, src, count, l, None, "wcstombs_s", wcsrtombs_cp)
}

// A finite output limit does not require a terminating source character.
// Share the restartable one-character decoders so bounded callers never
// scan beyond the final complete unit or split a multibyte character.
pub(crate) unsafe fn secure_convert<I: From<u8> + PartialEq, O: From<u8>>(
    ret: *mut usize, dst: *mut O, size: usize, src: *const I, count: usize, locale: *mut c_void,
    legacy: Option<fn(&str)>, name: &str,
    convert: unsafe fn(*mut O, *mut *const I, usize, *mut u32, u32, Option<fn(&str)>) -> usize,
) -> i32 {
    let invalid = legacy.unwrap_or(invalid_parameter);
    if dst.is_null() != (size == 0) {
        return invalid_argument(name, invalid);
    }
    if !dst.is_null() { dst.write_unaligned(O::from(0)); }
    if !ret.is_null() { ret.write_unaligned(0); }
    if legacy.is_none() && !dst.is_null() && count == 0 {
        // UCRT convert/{mbstowcs,wcstombs}.cpp skips source validation
        // when the non-null destination is asked for no data.
        if !ret.is_null() { ret.write_unaligned(1); }
        return 0;
    }
    let limit = count.min(size);
    if src.is_null() || (legacy.is_none() && limit > i32::MAX as usize) {
        return invalid_argument(name, invalid);
    }
    let cp = locale_obj_cp(locale);
    let mut next = src;
    let capacity = if count == TRUNCATE { size.saturating_sub(1) } else { limit };
    let used = convert(dst, &mut next, capacity, std::ptr::null_mut(), cp, legacy);
    if used == usize::MAX {
        if !dst.is_null() { dst.write_unaligned(O::from(0)); }
        return EILSEQ;
    }
    if !dst.is_null() {
        if used == size {
            dst.write_unaligned(O::from(0));
            errno::set(ERANGE);
            invalid(name);
            return ERANGE;
        }
        dst.add(used).write_unaligned(O::from(0));
    }
    if !ret.is_null() { ret.write_unaligned(used + 1); }
    if !dst.is_null() && count == TRUNCATE && !next.is_null() && next.read_unaligned() != I::from(0) {
        return super::errno::STRUNCATE;
    }
    0
}

// Read only bytes needed by the first character. A guest can supply
// MB_LEN_MAX as the bound for a one-byte string at the end of a page.
// Wine uses a 32-bit mbstate_t. Store pending bytes little-endian, matching
// the numeric lead-byte value for DBCS and allowing up to three UTF-8 bytes.
enum Fragment {
    Complete(Vec<u16>, usize),
    Incomplete(u32),
    Invalid,
}

unsafe fn decode_fragment(cp: u32, s: *const u8, n: usize, state: u32) -> Fragment {
    let mut bytes = state.to_le_bytes();
    let prefix = bytes.iter().position(|&b| b == 0).unwrap_or(4);
    if prefix == 4 || bytes[prefix..].iter().any(|&b| b != 0) {
        return Fragment::Invalid;
    }
    let mut used = 0;
    loop {
        let len = prefix + used;
        if len != 0 {
            match mb_decode_cp(cp, &bytes[..len]) {
                Ok(Some((wide, width))) if width == len && used != 0 => {
                    return Fragment::Complete(wide, used);
                }
                Ok(None) if len < bytes.len() => {}
                _ => return Fragment::Invalid,
            }
        }
        if used == n { return Fragment::Incomplete(u32::from_le_bytes(bytes)); }
        let b = s.add(used).read();
        if b == 0 && len != 0 { return Fragment::Invalid; }
        bytes[len] = b;
        used += 1;
    }
}

pub unsafe extern "win64" fn _mbtowc_l(
    dst: *mut u16, s: *const u8, n: usize, l: *mut c_void,
) -> i32 {
    if s.is_null() || n == 0 { return 0; }
    if *s == 0 {
        if !dst.is_null() { dst.write_unaligned(0); }
        return 0;
    }
    match decode_fragment(locale_obj_cp(l), s, n, 0) {
        Fragment::Complete(wide, used) if wide.len() == 1 => {
            if !dst.is_null() { dst.write_unaligned(wide[0]); }
            used as i32
        }
        _ => {
            errno::set(EILSEQ);
            -1
        }
    }
}

pub unsafe extern "win64" fn mbtowc(dst: *mut u16, s: *const u8, n: usize) -> i32 {
    _mbtowc_l(dst, s, n, std::ptr::null_mut())
}

pub unsafe extern "win64" fn mbrtowc(dst: *mut u16, s: *const u8, n: usize, st: *mut u32) -> usize {
    if !dst.is_null() { dst.write_unaligned(0); }
    if s.is_null() {
        if !st.is_null() { st.write_unaligned(0); }
        return 0;
    }
    if n == 0 { return 0; }
    let state = if st.is_null() { 0 } else { st.read_unaligned() };
    if *s == 0 && state == 0 { return 0; }
    let cp = mb_cp();
    let result = decode_fragment(cp, s, n, state);
    if !st.is_null() { st.write_unaligned(0); }
    match result {
        Fragment::Complete(wide, used) if wide.len() == 1 => {
            if !dst.is_null() { dst.write_unaligned(wide[0]); }
            // The Microsoft DBCS API reports the full two-byte width even
            // when the lead was supplied in the previous call.
            if state != 0 && cp != 65001 { 2 } else { used }
        }
        Fragment::Incomplete(bytes) => {
            if !st.is_null() { st.write_unaligned(bytes); }
            usize::MAX - 1
        }
        _ => {
            errno::set(EILSEQ);
            usize::MAX
        }
    }
}

pub unsafe extern "win64" fn _mblen_l(s: *const u8, n: usize, l: *mut c_void) -> i32 {
    if s.is_null() || n == 0 || *s == 0 { return 0; }
    let cp = locale_obj_cp(l);
    if cp == 65001 {
        return match decode_fragment(cp, s, n, 0) {
            Fragment::Complete(_, used) => used as i32,
            _ => -1,
        };
    }
    if !super::locale::mb_lead(cp, *s) { 1 } else if n >= 2 { 2 } else { -1 }
}
pub unsafe extern "win64" fn mblen(s: *const u8, n: usize) -> i32 {
    _mblen_l(s, n, std::ptr::null_mut())
}
pub unsafe extern "win64" fn mbrlen(s: *const u8, n: usize, st: *mut u32) -> usize {
    mbrtowc(std::ptr::null_mut(), s, n, st)
}

pub unsafe extern "win64" fn _wctomb_l(d: *mut u8, c: u16, l: *mut c_void) -> i32 {
    if d.is_null() { return 0; }
    match wc_encode_cp(locale_obj_cp(l), c) {
        Ok(b) => {
            std::ptr::copy_nonoverlapping(b.as_ptr(), d, b.len());
            b.len() as i32
        }
        Err(()) => {
            errno::set(EILSEQ);
            -1
        }
    }
}
pub unsafe extern "win64" fn wctomb(d: *mut u8, c: u16) -> i32 {
    _wctomb_l(d, c, std::ptr::null_mut())
}
pub unsafe extern "win64" fn wctomb_s(ret: *mut i32, d: *mut u8, sz: usize, c: u16) -> i32 {
    _wctomb_s_l(ret, d, sz, c, std::ptr::null_mut())
}
pub unsafe extern "win64" fn _wctomb_s_l(
    ret: *mut i32, d: *mut u8, sz: usize, c: u16, l: *mut c_void,
) -> i32 {
    wctomb_checked(ret, d, sz, c, l, invalid_parameter)
}

pub(crate) unsafe fn wctomb_checked(
    ret: *mut i32, d: *mut u8, sz: usize, c: u16, l: *mut c_void,
    invalid: fn(&str),
) -> i32 {
    if d.is_null() && sz != 0 {
        if !ret.is_null() { ret.write_unaligned(0); }
        return 0;
    }
    if !ret.is_null() { ret.write_unaligned(-1); }
    if sz > i32::MAX as usize {
        errno::set(EINVAL);
        invalid("_wctomb_s_l");
        return EINVAL;
    }
    let cp = locale_obj_cp(l);
    let Ok(b) = wc_encode_cp(cp, c) else {
        if !d.is_null() && cp == 0 { d.write_bytes(0, sz); }
        errno::set(EILSEQ);
        return EILSEQ;
    };
    if !d.is_null() {
        if b.len() > sz {
            d.write_bytes(0, sz);
            errno::set(ERANGE);
            invalid("_wctomb_s_l");
            return ERANGE;
        }
        std::ptr::copy_nonoverlapping(b.as_ptr(), d, b.len());
    }
    if !ret.is_null() { ret.write_unaligned(b.len() as i32); }
    0
}

pub unsafe extern "win64" fn wcrtomb(d: *mut u8, c: u16, _st: *mut u32) -> usize {
    if d.is_null() {
        return 1;
    }
    match wctomb(d, c) {
        -1 => usize::MAX,
        n => n as usize,
    }
}
pub unsafe extern "win64" fn wcrtomb_s(ret: *mut usize, d: *mut u8, sz: usize, c: u16, _st: *mut u32) -> i32 {
    let mut n = 0i32;
    let r = wctomb_s(&mut n, d, sz, c);
    if !ret.is_null() {
        ret.write_unaligned(n as usize);
    }
    r
}
pub unsafe extern "win64" fn btowc(c: i32) -> u16 {
    if c == -1 {
        return 0xFFFF;
    }
    let b = [c as u8];
    match mb_decode(&b) {
        Ok(Some((w, 1))) => w[0],
        _ => 0xFFFF, // WEOF
    }
}
pub unsafe extern "win64" fn wctob(c: u16) -> i32 {
    match wc_encode(c) {
        Ok(b) if b.len() == 1 => b[0] as i32,
        _ => -1,
    }
}
pub unsafe extern "win64" fn mbsinit(st: *const u32) -> i32 {
    (st.is_null() || st.read_unaligned() == 0) as i32
}

// A sizing query must not advance the guest source pointer or state. A
// bounded write consumes only complete characters, so the caller can resume
// at the first unconverted source unit. Reaching the NUL sets *src to NULL.
pub unsafe extern "win64" fn mbsrtowcs(
    dst: *mut u16, src: *mut *const u8, n: usize, st: *mut u32,
) -> usize {
    mbsrtowcs_cp(dst, src, n, st, mb_cp(), None)
}

pub(crate) unsafe fn mbsrtowcs_cp(
    dst: *mut u16, src: *mut *const u8, n: usize, st: *mut u32,
    cp: u32, legacy: Option<fn(&str)>,
) -> usize {
    if src.is_null() || src.read_unaligned().is_null() {
        errno::set(EINVAL);
        legacy.unwrap_or(invalid_parameter)("mbsrtowcs");
        return usize::MAX;
    }
    let mut p = src.read_unaligned();
    let mut done = 0;
    let mut state = if st.is_null() { 0 } else { st.read_unaligned() };
    while dst.is_null() || done < n {
        if *p == 0 && state == 0 {
            if !dst.is_null() {
                dst.add(done).write_unaligned(0);
                src.write_unaligned(std::ptr::null());
            }
            return done;
        }
        if state == 0 && (cp == 0 || (cp == 65001 && p.read().is_ascii())) {
            if !dst.is_null() { dst.add(done).write_unaligned(u16::from(p.read())); }
            p = p.add(1);
            done += 1;
            continue;
        }
        let Fragment::Complete(units, consumed) = decode_fragment(cp, p, 4, state) else {
            if !dst.is_null() { src.write_unaligned(p); }
            errno::set(EILSEQ);
            return usize::MAX;
        };
        if !dst.is_null() {
            if units.len() > n - done { break; }
            for (i, &unit) in units.iter().enumerate() {
                dst.add(done + i).write_unaligned(unit);
            }
            if !st.is_null() { st.write_unaligned(0); }
        }
        state = 0;
        done += units.len();
        p = p.add(consumed);
    }
    if !dst.is_null() { src.write_unaligned(p); }
    done
}

pub unsafe extern "win64" fn wcsrtombs(
    dst: *mut u8, src: *mut *const u16, n: usize, st: *mut u32,
) -> usize {
    wcsrtombs_cp(dst, src, n, st, mb_cp(), None)
}

pub(crate) unsafe fn wcsrtombs_cp(
    dst: *mut u8, src: *mut *const u16, n: usize, st: *mut u32,
    cp: u32, legacy: Option<fn(&str)>,
) -> usize {
    if src.is_null() || src.read_unaligned().is_null() {
        errno::set(EINVAL);
        legacy.unwrap_or(invalid_parameter)("wcsrtombs");
        return usize::MAX;
    }
    let mut p = src.read_unaligned();
    if legacy.is_some() && cp == 0 && dst.is_null() {
        // Wine tests/string.c test__wcstombs_s_l counts C-locale units
        // without checking representability until a write is requested.
        return crate::strings::wcslen(p);
    }
    let mut done = 0;
    if !st.is_null() && !dst.is_null() { st.write_unaligned(0); }
    while dst.is_null() || done < n {
        let c = p.read_unaligned();
        if c == 0 {
            if !dst.is_null() {
                dst.add(done).write(0);
                src.write_unaligned(std::ptr::null());
            }
            return done;
        }
        if (cp == 0 && c <= 0xff) || (cp == 65001 && c < 0x80) {
            if !dst.is_null() { dst.add(done).write(c as u8); }
            p = p.add(1);
            done += 1;
            continue;
        }
        let pair = cp == 65001 && (0xd800..=0xdbff).contains(&c);
        let encoded = if pair {
            wc_encode_slice_cp(cp, &[c, p.add(1).read_unaligned()])
        } else {
            wc_encode_cp(cp, c)
        };
        let Ok(bytes) = encoded else {
            if !dst.is_null() { src.write_unaligned(p); }
            errno::set(EILSEQ);
            return usize::MAX;
        };
        if !dst.is_null() {
            if bytes.len() > n - done { break; }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst.add(done), bytes.len());
        }
        done += bytes.len();
        p = p.add(if pair { 2 } else { 1 });
    }
    if !dst.is_null() { src.write_unaligned(p); }
    done
}

pub unsafe extern "win64" fn mbsrtowcs_s(
    ret: *mut usize, dst: *mut u16, size: usize, src: *mut *const u8, count: usize, st: *mut u32,
) -> i32 {
    mbsrtowcs_checked(ret, dst, size, src, count, st, None)
}

pub(crate) unsafe fn mbsrtowcs_checked(
    ret: *mut usize, dst: *mut u16, size: usize, src: *mut *const u8, count: usize, st: *mut u32,
    legacy: Option<fn(&str)>,
) -> i32 {
    if !ret.is_null() { ret.write_unaligned(usize::MAX); }
    if dst.is_null() != (size == 0) {
        errno::set(EINVAL);
        legacy.unwrap_or(invalid_parameter)("mbsrtowcs_s");
        return EINVAL;
    }
    let converted = mbsrtowcs_cp(dst, src, count.min(size), st, mb_cp(), legacy);
    if converted == usize::MAX {
        if !dst.is_null() { dst.write_unaligned(0); }
        return errno::get();
    }
    if !ret.is_null() { ret.write_unaligned(converted + 1); }
    if !dst.is_null() {
        // Wine's msvcrt/tests/string.c checks this exact no-room case. The
        // length includes the missing NUL, *src advances, and dst is cleared.
        dst.add(if converted == size { 0 } else { converted }).write_unaligned(0);
    }
    0
}

pub unsafe extern "win64" fn wcsrtombs_s(
    ret: *mut usize, dst: *mut u8, size: usize, src: *mut *const u16, count: usize, st: *mut u32,
) -> i32 {
    wcsrtombs_checked(ret, dst, size, src, count, st, None)
}

pub(crate) unsafe fn wcsrtombs_checked(
    ret: *mut usize, dst: *mut u8, size: usize, src: *mut *const u16, count: usize, st: *mut u32,
    legacy: Option<fn(&str)>,
) -> i32 {
    if !ret.is_null() { ret.write_unaligned(0); }
    if dst.is_null() != (size == 0) {
        errno::set(EINVAL);
        legacy.unwrap_or(invalid_parameter)("wcsrtombs_s");
        return EINVAL;
    }
    let capacity = if count == TRUNCATE { size.saturating_sub(1) } else { count.min(size) };
    let converted = wcsrtombs_cp(dst, src, capacity, st, mb_cp(), legacy);
    if converted == usize::MAX {
        if !dst.is_null() { dst.write(0); }
        return errno::get();
    }
    if !dst.is_null() && converted >= size {
        dst.write(0);
        errno::set(ERANGE);
        legacy.unwrap_or(invalid_parameter)("wcsrtombs_s");
        return ERANGE;
    }
    if !ret.is_null() { ret.write_unaligned(converted + 1); }
    if !dst.is_null() {
        dst.add(converted).write(0);
        if count == TRUNCATE {
            let next = src.read_unaligned();
            if !next.is_null() && next.read_unaligned() != 0 { return super::errno::STRUNCATE; }
            src.write_unaligned(std::ptr::null());
        }
    }
    0
}

// ---------------------------------------------------------------------------
// Utility
// ---------------------------------------------------------------------------

// The CRTs share search and sort implementations but keep different invalid
// parameter handlers. Dispatch before returning an error to a continuing caller.
fn invalid_argument(name: &str, invalid: fn(&str)) -> i32 {
    errno::set(EINVAL);
    invalid(name);
    EINVAL
}

fn checked_span(base: *const u8, count: usize, width: usize) -> Option<usize> {
    let bytes = count.checked_mul(width)?;
    (bytes <= isize::MAX as usize && (base as usize).checked_add(bytes).is_some()).then_some(bytes)
}

fn checked_array(
    name: &str, base: *const u8, count: usize, width: usize, compare: usize, invalid: fn(&str),
) -> Option<usize> {
    if (base.is_null() && count != 0) || width == 0 || compare == 0 {
        invalid_argument(name, invalid);
        return None;
    }
    let span = checked_span(base, count, width);
    if span.is_none() {
        errno::set(ERANGE);
    }
    span
}

// search.h and sec_api/search_s.h keep counts at 32 bits on Win64, but
// the secure forms take size_t for the element width. A secure comparator
// receives its context in RCX, including when that context is NULL.
pub(crate) unsafe fn linear_search(
    key: *const u8,
    base: *const u8,
    count: *mut u32,
    width: usize,
    compare: usize,
    context: Option<*mut c_void>,
    append: bool,
    invalid: fn(&str),
) -> *mut u8 {
    let name = match (append, context.is_some()) {
        (false, false) => "_lfind",
        (false, true) => "_lfind_s",
        (true, false) => "_lsearch",
        (true, true) => "_lsearch_s",
    };
    if key.is_null() || count.is_null() || (append && base.is_null()) {
        invalid_argument(name, invalid);
        return std::ptr::null_mut();
    }
    let n = count.read_unaligned();
    let Some(bytes) = checked_array(name, base, n as usize, width, compare, invalid) else {
        return std::ptr::null_mut();
    };
    for i in 0..n as usize {
        let slot = base.add(i * width);
        let r = match context {
            Some(ctx) => crate::call_guest8(compare, ctx as u64, key as u64, slot as u64, 0, 0, 0, 0, 0),
            None => crate::call_guest8(compare, key as u64, slot as u64, 0, 0, 0, 0, 0, 0),
        };
        if r as i32 == 0 {
            return slot.cast_mut();
        }
    }
    if !append {
        return std::ptr::null_mut();
    }
    if n == u32::MAX || checked_span(base, n as usize + 1, width).is_none()
        || checked_span(key, 1, width).is_none()
    {
        errno::set(ERANGE);
        return std::ptr::null_mut();
    }
    let slot = base.add(bytes).cast_mut();
    // The caller owns storage for the extra element.
    std::ptr::copy(key, slot, width);
    count.write_unaligned(n + 1);
    slot
}

pub unsafe extern "win64" fn _lfind(
    key: *const u8, base: *const u8, count: *mut u32, width: u32, compare: usize,
) -> *mut u8 {
    linear_search(key, base, count, width as usize, compare, None, false, invalid_parameter)
}

pub unsafe extern "win64" fn _lfind_s(
    key: *const u8, base: *const u8, count: *mut u32, width: usize, compare: usize, ctx: *mut c_void,
) -> *mut u8 {
    linear_search(key, base, count, width, compare, Some(ctx), false, invalid_parameter)
}

pub unsafe extern "win64" fn _lsearch(
    key: *const u8, base: *mut u8, count: *mut u32, width: u32, compare: usize,
) -> *mut u8 {
    linear_search(key, base, count, width as usize, compare, None, true, invalid_parameter)
}

pub unsafe extern "win64" fn _lsearch_s(
    key: *const u8, base: *mut u8, count: *mut u32, width: usize, compare: usize, ctx: *mut c_void,
) -> *mut u8 {
    linear_search(key, base, count, width, compare, Some(ctx), true, invalid_parameter)
}

// Win64 function addresses are guest integers. They may be null at entry,
// and only call_guest8 can dispatch a valid comparator. NTDLL already has
// the in-place CRT partitioning, tie order and lower-midpoint search. Keep
// its errno-free behavior separate from the validation required by UCRT.
pub(crate) unsafe fn sort_with(
    base: *mut c_void, n: usize, width: usize, compare: usize, context: Option<*mut c_void>, invalid: fn(&str),
) {
    let name = if context.is_some() { "qsort_s" } else { "qsort" };
    if checked_array(name, base.cast(), n, width, compare, invalid).is_none() {
        return;
    }
    match context {
        Some(ctx) => crate::ntdll::qsort_s(base, n, width, compare, ctx),
        None => crate::ntdll::qsort(base, n, width, compare),
    }
}

pub unsafe extern "win64" fn qsort(base: *mut c_void, n: usize, width: usize, compare: usize) {
    sort_with(base, n, width, compare, None, invalid_parameter);
}
pub unsafe extern "win64" fn qsort_s(
    base: *mut c_void, n: usize, width: usize, compare: usize, ctx: *mut c_void,
) {
    sort_with(base, n, width, compare, Some(ctx), invalid_parameter);
}

pub(crate) unsafe fn binary_search(
    key: *const c_void, base: *const c_void, n: usize, width: usize, compare: usize,
    context: Option<*mut c_void>, invalid: fn(&str),
) -> *mut c_void {
    let name = if context.is_some() { "bsearch_s" } else { "bsearch" };
    if checked_array(name, base.cast(), n, width, compare, invalid).is_none() {
        return std::ptr::null_mut();
    }
    // As in Wine and the UCRT, only the comparator interprets the key.
    // Existing callers may use a null key as an opaque comparison value.
    match context {
        Some(ctx) => crate::ntdll::bsearch_s(key, base, n, width, compare, ctx),
        None => crate::ntdll::bsearch(key, base, n, width, compare),
    }
}

pub unsafe extern "win64" fn bsearch(
    key: *const c_void, base: *const c_void, n: usize, width: usize, compare: usize,
) -> *mut c_void {
    binary_search(key, base, n, width, compare, None, invalid_parameter)
}
pub unsafe extern "win64" fn bsearch_s(
    key: *const c_void, base: *const c_void, n: usize, width: usize, compare: usize, ctx: *mut c_void,
) -> *mut c_void {
    binary_search(key, base, n, width, compare, Some(ctx), invalid_parameter)
}

/// MSVC's LCG: per-thread state, 15-bit output.
pub unsafe extern "win64" fn rand() -> i32 {
    crate::msvcrt::ptd::PTD.with(|ptd| {
        let n = ptd.seed.get().wrapping_mul(214013).wrapping_add(2531011);
        ptd.seed.set(n);
        ((n >> 16) & 0x7FFF) as i32
    })
}
pub unsafe extern "win64" fn srand(seed: u32) {
    crate::msvcrt::ptd::PTD.with(|ptd| ptd.seed.set(seed));
}
pub(crate) unsafe fn rand_s_with(out: *mut u32, invalid: fn(&str)) -> i32 {
    if out.is_null() {
        return invalid_argument("rand_s", invalid);
    }
    if !crate::det_entropy::fill(out.cast(), 4) {
        out.write_unaligned(libc::arc4random());
    }
    0
}
pub unsafe extern "win64" fn rand_s(out: *mut u32) -> i32 {
    rand_s_with(out, invalid_parameter)
}

pub unsafe extern "win64" fn abs(v: i32) -> i32 {
    v.wrapping_abs()
}
pub unsafe extern "win64" fn labs(v: i32) -> i32 {
    v.wrapping_abs()
}
pub unsafe extern "win64" fn llabs(v: i64) -> i64 {
    v.wrapping_abs()
}
pub unsafe extern "win64" fn _abs64(v: i64) -> i64 {
    v.wrapping_abs()
}
pub unsafe extern "win64" fn imaxabs(v: i64) -> i64 {
    v.wrapping_abs()
}
// The x86 IDIV fault covers both zero divisors and a quotient too large for
// its register. Windows NT distinguishes those two cases (Raymond Chen,
// The Old New Thing, 2014-10-02). The builtin has no instruction to retry:
// use the same catchable exception path as other native-backed exports,
// whose continuation is the guest return site. A successful dispatch never
// returns here. Native callers have no guest context, so the dispatcher
// warns and we report a domain error without touching a hidden result.
#[cold]
unsafe fn divide_fault(host: usize, name: &str, zero: bool) {
    const STATUS_INTEGER_OVERFLOW: u32 = 0xc000_0095;
    let code = if zero {
        crate::unwind::STATUS_INTEGER_DIVIDE_BY_ZERO
    } else {
        STATUS_INTEGER_OVERFLOW
    };
    crate::unwind::raise_export_exception(host, "ucrtbase.dll", name, code, &[]);
    errno::set(errno::EDOM);
}

unsafe fn divide_int(host: usize, name: &str, a: i32, b: i32) -> u64 {
    let Some(q) = a.checked_div(b) else {
        divide_fault(host, name, b == 0);
        return 0;
    };
    (q as u32 as u64) | (((a % b) as u32 as u64) << 32)
}

/// Both Win64 div_t and ldiv_t pack two signed 32-bit fields in RAX.
pub unsafe extern "win64" fn div(a: i32, b: i32) -> u64 {
    divide_int(div as *const () as usize, "div", a, b)
}
pub unsafe extern "win64" fn ldiv(a: i32, b: i32) -> u64 {
    divide_int(ldiv as *const () as usize, "ldiv", a, b)
}
/// `lldiv_t` (16 bytes) is returned via hidden pointer in RCX.
pub unsafe extern "win64" fn lldiv(ret: *mut i64, a: i64, b: i64) -> *mut i64 {
    let Some(q) = a.checked_div(b) else {
        divide_fault(lldiv as *const () as usize, "lldiv", b == 0);
        return std::ptr::null_mut();
    };
    if ret.is_null() {
        errno::set(EINVAL);
        return std::ptr::null_mut();
    }
    ret.write_unaligned(q);
    ret.add(1).write_unaligned(a % b);
    ret
}
// Both quotients and remainders are int64_t in the Win64 intmax_t ABI.
// @exports imaxdiv
pub use self::lldiv as imaxdiv;

pub unsafe extern "win64" fn _rotl(v: u32, s: i32) -> u32 {
    v.rotate_left(s as u32 & 31)
}
pub unsafe extern "win64" fn _rotr(v: u32, s: i32) -> u32 {
    v.rotate_right(s as u32 & 31)
}
pub unsafe extern "win64" fn _rotl64(v: u64, s: i32) -> u64 {
    v.rotate_left(s as u32 & 63)
}
pub unsafe extern "win64" fn _rotr64(v: u64, s: i32) -> u64 {
    v.rotate_right(s as u32 & 63)
}
pub unsafe extern "win64" fn _lrotl(v: u32, s: i32) -> u32 {
    v.rotate_left(s as u32 & 31)
}
pub unsafe extern "win64" fn _lrotr(v: u32, s: i32) -> u32 {
    v.rotate_right(s as u32 & 31)
}
pub unsafe extern "win64" fn _byteswap_ushort(v: u16) -> u16 {
    v.swap_bytes()
}
pub unsafe extern "win64" fn _byteswap_ulong(v: u32) -> u32 {
    v.swap_bytes()
}
pub unsafe extern "win64" fn _byteswap_uint64(v: u64) -> u64 {
    v.swap_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn array_callbacks_preserve_secure_slots_and_windows_tie_order() {
        unsafe fn value(p: u64) -> i32 {
            if p == 0 { 0 } else { i32::from((p as *const u16).read_unaligned() % 1000) }
        }
        unsafe extern "win64" fn plain(a: u64, b: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64) -> u64 {
            (value(a) - value(b)) as u32 as u64
        }
        unsafe extern "win64" fn secure(ctx: u64, a: u64, b: u64, _: u64, _: u64, _: u64, _: u64, _: u64) -> u64 {
            if ctx == 0 {
                return (value(b) - value(a)) as u32 as u64;
            }
            let calls = ctx as *mut u32;
            calls.write_unaligned(calls.read_unaligned() + 1);
            (value(a) - value(b)) as u32 as u64
        }
        unsafe {
            type P = *mut c_void;
            type C = *const c_void;
            let sort: unsafe extern "win64" fn(P, usize, usize, usize) =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "qsort").unwrap());
            let sort_s: unsafe extern "win64" fn(P, usize, usize, usize, P) =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "qsort_s").unwrap());
            let find: unsafe extern "win64" fn(C, C, usize, usize, usize) -> P =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "bsearch").unwrap());
            let find_s: unsafe extern "win64" fn(C, C, usize, usize, usize, P) -> P =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "bsearch_s").unwrap());
            let mut storage = [0xccu8; 20];
            let items = storage.as_mut_ptr().add(1).cast::<u16>();
            let base = items.cast();
            let cmp = plain as *const () as usize;
            let cmp_s = secure as *const () as usize;
            // Wine dlls/msvcrt/tests/misc.c exercises the two distinct records with key 3.
            for (i, item) in [1003, 2007, 3006, 4005, 5004, 6003, 7002, 8001, 9000].into_iter().enumerate() {
                items.add(i).write_unaligned(item);
            }
            sort(base, 9, 2, cmp);
            for (i, item) in [9000, 8001, 7002, 6003, 1003, 5004, 4005, 3006, 2007].into_iter().enumerate() {
                assert_eq!(items.add(i).read_unaligned(), item);
            }
            // A null key is passed to the comparator, which treats it as zero.
            assert_eq!(find(std::ptr::null(), base, 9, 2, cmp), base);
            let mut calls = 0u32;
            let ctx = (&mut calls as *mut u32).cast();
            let key = 3u16;
            let key = (&key as *const u16).cast();
            assert_eq!(find_s(key, base, 8, 2, cmp_s, ctx), items.add(3).cast());
            assert_eq!(calls, 1);
            sort_s(base, 8, 2, cmp_s, ctx);
            assert_eq!(calls, 29);
            sort_s(base, 9, 2, cmp_s, std::ptr::null_mut());
            assert_eq!(items.read_unaligned(), 2007);
            assert_eq!(items.add(8).read_unaligned(), 9000);
            let found = find_s(key, base, 9, 2, cmp_s, std::ptr::null_mut());
            assert_eq!(value(found as u64), 3);
            assert_eq!((storage[0], storage[19]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn invalid_array_and_random_arguments_dispatch_before_guest_access() {
        use crate::ucrt::runtime::_set_thread_local_invalid_parameter_handler as set_handler;
        use std::cell::Cell;
        use std::ptr::null_mut;
        thread_local! {
            static INVALID: Cell<u32> = const { Cell::new(0) };
            static COMPARED: Cell<u32> = const { Cell::new(0) };
        }
        unsafe extern "win64" fn invalid(_: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64) -> u64 {
            INVALID.set(INVALID.get() + 1);
            0
        }
        unsafe extern "win64" fn compare(_: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64) -> u64 {
            COMPARED.set(COMPARED.get() + 1);
            0
        }
        struct Restore(usize, i32);
        impl Drop for Restore {
            fn drop(&mut self) {
                unsafe { set_handler(self.0); }
                errno::set(self.1);
            }
        }
        unsafe {
            INVALID.set(0);
            COMPARED.set(0);
            let _restore = Restore(set_handler(invalid as *const () as usize), errno::get());
            let mut data = [7u8, 2, 5];
            let base = data.as_mut_ptr().cast::<c_void>();
            let cmp = compare as *const () as usize;
            let mut n = 0;
            errno::set(73);
            qsort(null_mut(), 0, 1, cmp);
            assert!(bsearch(base, null_mut(), 0, 1, cmp).is_null());
            assert!(_lfind_s(base.cast(), null_mut(), &mut n, 1, cmp, null_mut()).is_null());
            assert_eq!((errno::get(), INVALID.get()), (73, 0));
            qsort(base, 3, 1, 0);
            qsort_s(null_mut(), 3, 1, cmp, null_mut());
            assert!(bsearch(base, base, 3, 0, cmp).is_null());
            assert!(bsearch_s(base, base, 3, 1, 0, null_mut()).is_null());
            assert_eq!((errno::get(), INVALID.get()), (EINVAL, 4));
            assert!(_lfind(null_mut(), base.cast(), &mut n, 1, cmp).is_null());
            assert!(_lsearch_s(base.cast(), null_mut(), &mut n, 1, cmp, null_mut()).is_null());
            assert_eq!(rand_s(null_mut()), EINVAL);
            assert_eq!((errno::get(), INVALID.get()), (EINVAL, 7));
            // Reject multiplication, pointer-offset and address overflow before any comparison.
            let last = (usize::MAX - 1) as *mut c_void;
            for (p, count, width) in [(base, usize::MAX, 2), (base, 2, isize::MAX as usize), (last, 2, 1)] {
                errno::set(73);
                qsort_s(p, count, width, cmp, null_mut());
                assert_eq!(errno::get(), ERANGE);
                errno::set(73);
                assert!(bsearch(base, p, count, width, cmp).is_null());
                assert_eq!(errno::get(), ERANGE);
            }
            assert!(_lsearch(last.cast(), base.cast(), &mut n, 2, cmp).is_null());
            assert_eq!((errno::get(), n, COMPARED.get(), INVALID.get()), (ERANGE, 0, 0, 7));
            assert_eq!(data, [7, 2, 5]);
        }
    }

    #[test]
    fn rand_s_accepts_an_unaligned_word_and_leaves_the_lcg_untouched() {
        unsafe {
            let random: unsafe extern "win64" fn(*mut u32) -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "rand_s").unwrap());
            let mut storage = [0xabu8; 6];
            let out = storage.as_mut_ptr().add(1).cast::<u32>();
            let seed = crate::msvcrt::ptd::PTD.with(|ptd| ptd.seed.get());
            let saved = errno::get();
            assert_eq!(random(out), 0);
            assert_eq!((storage[0], storage[5]), (0xab, 0xab));
            crate::det_entropy::reset(7);
            let rc = random(out);
            crate::det_entropy::reset(0);
            assert_eq!(rc, 0);
            assert_eq!(out.read_unaligned(), 0x5932_0dd7);
            assert_eq!((storage[0], storage[5]), (0xab, 0xab));
            assert_eq!((crate::msvcrt::ptd::PTD.with(|ptd| ptd.seed.get()), errno::get()), (seed, saved));
        }
    }

    #[test]
    fn invalid_native_division_preserves_the_hidden_result_without_guest_context() {
        unsafe {
            let old = errno::get();
            for f in [div, ldiv] {
                for (a, b) in [(11, 0), (i32::MIN, -1)] {
                    errno::set(0);
                    assert_eq!(f(a, b), 0);
                    assert_eq!(errno::get(), errno::EDOM);
                }
            }
            for f in [lldiv, imaxdiv] {
                let mut slot = [0xa5u8; 18];
                let out = slot.as_mut_ptr().add(1).cast::<i64>();
                for (a, b) in [(11, 0), (i64::MIN, -1)] {
                    errno::set(0);
                    assert!(f(out, a, b).is_null());
                    assert_eq!(errno::get(), errno::EDOM);
                    assert_eq!(slot, [0xa5; 18]);
                }
                assert!(f(std::ptr::null_mut(), 1, 2).is_null());
                assert_eq!(errno::get(), EINVAL);
                assert_eq!(f(out, i64::MIN, 1), out);
                assert_eq!(out.read_unaligned(), i64::MIN);
                assert_eq!(out.add(1).read_unaligned(), 0);
                assert_eq!((slot[0], slot[17]), (0xa5, 0xa5));
            }
            errno::set(old);
        }
    }

    #[test]
    fn signed_division_packs_quotient_and_remainder_in_rax() {
        unsafe {
            assert_eq!(div(-17, 5), 0xffff_fffe_ffff_fffd);
            assert_eq!(ldiv(17, -5), 0x0000_0002_ffff_fffd);
            assert_eq!(div(i32::MIN, 1), 0x0000_0000_8000_0000);
        }
    }

    #[test]
    fn imaxdiv_returns_unaligned_sret_and_signed_remainder() {
        unsafe {
            let mut slot = [0xa5u8; 18];
            let out = slot.as_mut_ptr().add(1).cast::<i64>();
            assert_eq!(imaxdiv(out, -17, 5), out);
            assert_eq!(out.read_unaligned(), -3);
            assert_eq!(out.add(1).read_unaligned(), -2);
            assert_eq!((slot[0], slot[17]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn explicit_locale_conversions_use_ctype_and_unaligned_outputs() {
        unsafe {
            let ja = super::super::locale::_create_locale(2, b"ja-JP\0".as_ptr());
            let c = super::super::locale::_create_locale(2, b"C\0".as_ptr());
            assert!(!ja.is_null() && !c.is_null());
            let bytes = [0x82, 0xa0, b'Z', 0];
            let mut out = [0xccu8; 8];
            let wide = out.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(_mblen_l(bytes.as_ptr(), 1, ja), -1);
            assert_eq!(_mblen_l(bytes.as_ptr(), 2, ja), 2);
            assert_eq!(_mblen_l(bytes.as_ptr(), 2, c), 1);
            assert_eq!(_mbtowc_l(wide, bytes.as_ptr(), 2, ja), 2);
            assert_eq!(wide.read_unaligned(), 0x3042);
            assert_eq!(_mbstowcs_l(std::ptr::null_mut(), bytes.as_ptr(), 0, ja), 2);
            let mut count_bytes = [0xccu8; 10];
            let count = count_bytes.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(_mbstowcs_s_l(count, wide, 3, bytes.as_ptr(), TRUNCATE, ja), 0);
            assert_eq!(count.read_unaligned(), 3);
            assert_eq!(out, [0xcc, 0x42, 0x30, b'Z', 0, 0, 0, 0xcc]);
            let mut back = [0x55u8; 5];
            assert_eq!(_wcstombs_l(std::ptr::null_mut(), wide, 0, ja), 3);
            assert_eq!(_wcstombs_s_l(count, back.as_mut_ptr(), 4, wide, TRUNCATE, ja), 0);
            assert_eq!(count.read_unaligned(), 4);
            assert_eq!(back, [0x82, 0xa0, b'Z', 0, 0x55]);
            assert_eq!(_wctomb_s_l(count.cast(), back.as_mut_ptr(), 2, 0x3042, ja), 0);
            assert_eq!(count.cast::<i32>().read_unaligned(), 2);
            assert_eq!((count_bytes[0], count_bytes[9]), (0xcc, 0xcc));
            assert_eq!(_wctomb_l(back.as_mut_ptr(), 0x3042, c), -1);
            assert_eq!(errno::get(), EILSEQ);
            super::super::locale::_free_locale(ja);
            super::super::locale::_free_locale(c);
        }
    }

    #[test]
    fn restartable_dbcs_conversions_preserve_queries_and_resume_at_complete_characters() {
        unsafe {
            use crate::ucrt::locale::setlocale;
            assert!(!setlocale(2, b"ja-JP\0".as_ptr()).is_null());
            let text = [0x82u8, 0xa0, 0x82, 0xa2, 0];
            let mut buf = [0xccu8; 8];
            let dst = buf.as_mut_ptr().add(1).cast::<u16>();
            let mut raw = [0u8; 6];
            let state = raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(mbrtowc(dst, text.as_ptr(), 1, state), usize::MAX - 1);
            assert_eq!(state.read_unaligned(), 0x82);
            assert_eq!(mbsinit(state), 0);
            assert_eq!(mbrtowc(dst, text.as_ptr().add(1), 1, state), 2);
            assert_eq!(dst.read_unaligned(), 0x3042);
            assert_eq!(mbsinit(state), 1);
            let mut cursor = [0xddu8; 10];
            let src = cursor.as_mut_ptr().add(1).cast::<*const u8>();
            src.write_unaligned(text.as_ptr());
            let mut converted = 0;
            assert_eq!(mbsrtowcs_s(&mut converted, std::ptr::null_mut(), 0, src, 6, state), 0);
            assert_eq!((converted, src.read_unaligned()), (3, text.as_ptr()));
            assert_eq!(mbsrtowcs_s(&mut converted, dst, 1, src, 6, state), 0);
            assert_eq!((converted, dst.read_unaligned()), (2, 0));
            assert_eq!(src.read_unaligned(), text.as_ptr().add(2));
            assert_eq!(mbsrtowcs(dst, src, 2, state), 1);
            assert_eq!(dst.read_unaligned(), 0x3044);
            assert!(src.read_unaligned().is_null());
            let wide = [0x3042u16, 0x3044, 0];
            let wide_src = src.cast::<*const u16>();
            wide_src.write_unaligned(wide.as_ptr());
            let mut back = [0x55u8; 6];
            assert_eq!(wcsrtombs(back.as_mut_ptr(), wide_src, 3, state), 2);
            assert_eq!(wide_src.read_unaligned(), wide.as_ptr().add(1));
            assert_eq!(&back[..3], &[0x82, 0xa0, 0x55]);
            assert_eq!(wcsrtombs_s(&mut converted, back.as_mut_ptr().add(2), 3, wide_src, TRUNCATE, state), 0);
            assert_eq!(converted, 3);
            assert!(wide_src.read_unaligned().is_null());
            assert_eq!(back, [0x82, 0xa0, 0x82, 0xa2, 0, 0x55]);
            assert_eq!((cursor[0], cursor[9], buf[0], buf[7]), (0xdd, 0xdd, 0xcc, 0xcc));
            assert!(!setlocale(2, b"C\0".as_ptr()).is_null());
        }
    }

    #[test]
    fn linear_search_honors_callback_context_and_inserts_only_on_miss() {
        // Direct native tests enter through call_guest8's eight-integer fallback.
        unsafe extern "win64" fn cmp(key: u64, entry: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64) -> u64 {
            (i32::from(*(key as *const u8)) - i32::from(*(entry as *const u8))) as u32 as u64
        }
        unsafe extern "win64" fn cmp_ctx(ctx: u64, key: u64, entry: u64, _: u64, _: u64, _: u64, _: u64, _: u64) -> u64 {
            *(ctx as *mut u8) += 1;
            cmp(key, entry, 0, 0, 0, 0, 0, 0)
        }
        unsafe {
            let mut count_bytes = [0xccu8; 6];
            let count = count_bytes.as_mut_ptr().add(1).cast::<u32>();
            count.write_unaligned(2);
            let mut storage = [1u8, 10, 2, 20, 0, 0, 0xff];
            let base = storage.as_mut_ptr();
            let cmp = cmp as *const () as usize;
            let key = [3u8, 30];
            assert!(_lfind(key.as_ptr(), base, count, 2, cmp).is_null());
            assert_eq!(_lsearch(key.as_ptr(), base, count, 2, cmp), base.add(4));
            assert_eq!(_lsearch(key.as_ptr(), base, count, 2, cmp), base.add(4));
            assert_eq!(count.read_unaligned(), 3);
            assert_eq!(storage, [1, 10, 2, 20, 3, 30, 0xff]);
            let mut calls = 0u8;
            let found = _lfind_s(key.as_ptr(), base, count, 2, cmp_ctx as *const () as usize,
                                 (&mut calls as *mut u8).cast());
            assert_eq!(found, base.add(4));
            assert_eq!(calls, 3);
            let search: unsafe extern "win64" fn(
                *const u8, *mut u8, *mut u32, usize, usize, *mut c_void,
            ) -> *mut u8 = std::mem::transmute(crate::lookup("ucrtbase.dll", "_lsearch_s").unwrap());
            let cmp = cmp_ctx as *const () as usize;
            let ctx = (&mut calls as *mut u8).cast();
            count.write_unaligned(2);
            storage[4] = 0;
            storage[5] = 0;
            assert_eq!(search(key.as_ptr(), base, count, 2, cmp, ctx), base.add(4));
            assert_eq!(calls, 5);
            assert_eq!(search(key.as_ptr(), base, count, 2, cmp, ctx), base.add(4));
            assert_eq!((calls, count.read_unaligned()), (8, 3));
            let saved = errno::get();
            assert!(search(key.as_ptr(), base, count, usize::MAX, cmp, ctx).is_null());
            assert_eq!(errno::get(), ERANGE);
            errno::set(saved);
            assert_eq!((calls, count.read_unaligned()), (8, 3));
            assert_eq!(storage, [1, 10, 2, 20, 3, 30, 0xff]);
            assert_eq!((count_bytes[0], count_bytes[5]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn win64_integer_widths_and_unaligned_locale_outputs() {
        unsafe {
            let locale = std::ptr::null_mut();
            let mut storage = [0xccu8; 28];
            let wide = storage.as_mut_ptr().add(1).cast::<u16>();
            for (i, c) in "-１２３x\0".encode_utf16().enumerate() {
                wide.add(i).write_unaligned(c);
            }
            let mut end_buf = [0xccu8; 10];
            let end = end_buf.as_mut_ptr().add(1).cast::<*const u16>();
            assert_eq!(_wcstoimax_l(wide, end, 10, locale), -123);
            assert_eq!(end.read_unaligned(), wide.add(4).cast_const());
            assert_eq!((end_buf[0], end_buf[9]), (0xcc, 0xcc));
            assert_eq!(_ltow_s(i32::MIN, wide, 12, 10), 0);
            for (i, c) in "-2147483648\0".encode_utf16().enumerate() {
                assert_eq!(wide.add(i).read_unaligned(), c);
            }
            assert_eq!(_ultow_s(u32::MAX, wide, 9, 16), 0);
            assert_eq!(_wcstoul_l(wide, end, 16, locale), u32::MAX);
            assert_eq!(end.read_unaligned(), wide.add(8).cast_const());
            assert_eq!((storage[0], storage[25]), (0xcc, 0xcc));
            errno::set(0);
            assert_eq!(_strtol_l(b"-2147483649\0".as_ptr(), std::ptr::null_mut(), 10, locale), i32::MIN);
            assert_eq!(errno::get(), ERANGE);
            errno::set(0);
            let decimal = b"18446744073709551616000!\0";
            let mut stop = std::ptr::null();
            assert_eq!(_strtoumax_l(decimal.as_ptr(), &mut stop, 10, locale), u64::MAX);
            assert_eq!(stop.read(), b'!');
            assert_eq!(errno::get(), ERANGE);
        }
    }

    #[test]
    fn atof_outputs_report_range_without_overwriting_errno() {
        unsafe {
            let mut storage = [0xddu8; 10];
            let out = storage.as_mut_ptr().add(1).cast::<f64>();
            errno::set(123);
            assert_eq!(_atodbl(out, b"12.25\0".as_ptr()), 0);
            assert_eq!(out.read_unaligned(), 12.25);
            assert_eq!(_atodbl(out, b"1e400\0".as_ptr()), 3);
            assert_eq!(out.read_unaligned(), f64::INFINITY);
            assert_eq!(_atodbl(out, b"-1e-400\0".as_ptr()), 4);
            assert_eq!(out.read_unaligned().to_bits(), (-0.0f64).to_bits());
            assert_eq!(_atoflt(out.cast(), b"1e100\0".as_ptr()), 3);
            assert_eq!(out.cast::<f32>().read_unaligned(), f32::INFINITY);
            assert_eq!(errno::get(), 123);
            assert_eq!((storage[0], storage[9]), (0xdd, 0xdd));
        }
    }

    #[test]
    fn strtol_family() {
        unsafe {
            let mut e = std::ptr::null();
            assert_eq!(strtol(b"  -0x1Fz\0".as_ptr(), &mut e, 0), -31);
            assert_eq!(*e, b'z');
            assert_eq!(strtol(b"99999999999\0".as_ptr(), std::ptr::null_mut(), 10), i32::MAX);
            assert_eq!(errno::get(), ERANGE);
            assert_eq!(strtoul(b"-1\0".as_ptr(), std::ptr::null_mut(), 10), u32::MAX);
            assert_eq!(strtoull(b"0777\0".as_ptr(), std::ptr::null_mut(), 0), 0o777);
            assert_eq!(strtol(b"xyz\0".as_ptr(), &mut e, 10), 0);
            assert_eq!(_strtoi64_l(b"-9223372036854775807x\0".as_ptr(), &mut e, 10, std::ptr::null_mut()), -9223372036854775807);
            assert_eq!(*e, b'x');
            assert_eq!(_strtoui64_l(b"0xDEADBEEFCAFEy\0".as_ptr(), &mut e, 16, std::ptr::null_mut()), 0xDEADBEEFCAFE);
            assert_eq!(*e, b'y');
        }
    }
    #[test]
    fn strtod_family() {
        unsafe {
            let mut e = std::ptr::null();
            let s = b"  3.25e2abc\0";
            assert_eq!(strtod(s.as_ptr(), &mut e), 325.0);
            assert_eq!(e.offset_from(s.as_ptr()), 8);
            assert_eq!(strtod(b"0x1.8p1\0".as_ptr(), std::ptr::null_mut()), 3.0);
            assert!(strtod(b"-inf\0".as_ptr(), std::ptr::null_mut()).is_infinite());
            assert!(strtod(b"nan(ind)\0".as_ptr(), std::ptr::null_mut()).is_nan());
            assert_eq!(strtod(b"1.\0".as_ptr(), &mut e), 1.0);
            assert_eq!(strtod(b".5\0".as_ptr(), std::ptr::null_mut()), 0.5);

            // LC_NUMERIC = de-DE uses ',' as decimal point for strtod/strtof/atof/wcstod/_wtof.
            assert!(!crate::ucrt::locale::setlocale(4 /* LC_NUMERIC */, b"de-DE\0".as_ptr()).is_null());
            let de = b"1,5rest\0";
            assert_eq!(strtod(de.as_ptr(), &mut e), 1.5);
            assert_eq!(e.offset_from(de.as_ptr()), 3);
            assert_eq!(strtod(b"0x1,8p1\0".as_ptr(), std::ptr::null_mut()), 3.0);
            assert_eq!(strtof(b"2,25\0".as_ptr(), std::ptr::null_mut()), 2.25);
            assert_eq!(atof(b"3,5\0".as_ptr()), 3.5);
            // Under de-DE, '.' is no longer the decimal separator.
            let dot = b"1.5\0";
            assert_eq!(strtod(dot.as_ptr(), &mut e), 1.0);
            assert_eq!(e.offset_from(dot.as_ptr()), 1);
            let wde: Vec<u16> = "1,5x\0".encode_utf16().collect();
            let mut we = std::ptr::null();
            assert_eq!(wcstod(wde.as_ptr(), &mut we), 1.5);
            assert_eq!(we.offset_from(wde.as_ptr()), 3);
            let whalf: Vec<u16> = ",5\0".encode_utf16().collect();
            assert_eq!(_wtof(whalf.as_ptr()), 0.5);
            // Restore global "C" and verify explicit _locale_t honors LC_NUMERIC independently.
            assert!(!crate::ucrt::locale::setlocale(4, b"C\0".as_ptr()).is_null());
            let loc_de = crate::ucrt::locale::_create_locale(4, b"de-DE\0".as_ptr());
            assert!(!loc_de.is_null());
            assert_eq!(_strtod_l(de.as_ptr(), &mut e, loc_de), 1.5);
            assert_eq!(e.offset_from(de.as_ptr()), 3);
            assert_eq!(_strtof_l(b"2,5\0".as_ptr(), std::ptr::null_mut(), loc_de), 2.5);
            assert_eq!(_atof_l(b"4,25\0".as_ptr(), loc_de), 4.25);
            assert_eq!(strtod(b"1.5\0".as_ptr(), std::ptr::null_mut()), 1.5);
            crate::ucrt::locale::_free_locale(loc_de);

            // Strict multibyte decoding under ja-JP (CP932): invalid lead+trail [0x81, 0x20]
            // must fail with EILSEQ in mbtowc / mbstowcs rather than silently substituting U+001A.
            assert!(!crate::ucrt::locale::setlocale(2 /* LC_CTYPE */, b"ja-JP\0".as_ptr()).is_null());
            let mut wc = 0u16;
            let valid_sjis = [0x82u8, 0xA0, 0]; // 'あ'
            assert_eq!(mbtowc(&mut wc, valid_sjis.as_ptr(), 2), 2);
            assert_eq!(wc, 'あ' as u16);
            let bad_sjis = [0x81u8, 0x20, 0];
            errno::set(0);
            assert_eq!(mbtowc(&mut wc, bad_sjis.as_ptr(), 2), -1);
            assert_eq!(errno::get(), EILSEQ);
            let mut wout = [0u16; 8];
            errno::set(0);
            assert_eq!(mbstowcs(wout.as_mut_ptr(), bad_sjis.as_ptr(), wout.len()), usize::MAX);
            assert_eq!(errno::get(), EILSEQ);
            assert!(!crate::ucrt::locale::setlocale(2, b"C\0".as_ptr()).is_null());
        }
    }
    #[test]
    fn itoa_and_rand() {
        unsafe {
            let mut b = [0u8; 40];
            _itoa(-255, b.as_mut_ptr(), 16);
            assert_eq!(crate::strings::from_ansi(b.as_ptr()), "ffffff01");
            _itoa(-255, b.as_mut_ptr(), 10);
            assert_eq!(crate::strings::from_ansi(b.as_ptr()), "-255");
            srand(1);
            assert_eq!(rand(), 41); // MSVC's first rand() after srand(1)
        }
    }

    #[test]
    fn mbstowcs_and_wcstombs_fast_paths_handle_c_utf8_unaligned_and_errors() {
        unsafe extern "win64" fn noop_invalid_param(
            _e: *const u16,
            _f: *const u16,
            _file: *const u16,
            _line: u32,
            _r: usize,
        ) {
        }
        unsafe {
            assert!(!crate::ucrt::locale::setlocale(2 /* LC_CTYPE */, b"C\0".as_ptr()).is_null());

            // Unaligned buffers for C locale fast path.
            let mut raw_w = [0xAAu8; 32];
            let unaligned_w = raw_w.as_mut_ptr().add(1) as *mut u16;
            let mut raw_ret = [0u8; 16];
            let unaligned_ret = raw_ret.as_mut_ptr().add(3) as *mut usize;

            assert_eq!(mbstowcs_s(unaligned_ret, std::ptr::null_mut(), 0, b"hello\0".as_ptr(), TRUNCATE), 0);
            assert_eq!(std::ptr::read_unaligned(unaligned_ret), 6);

            assert_eq!(mbstowcs_s(unaligned_ret, unaligned_w, 8, b"hello\0".as_ptr(), TRUNCATE), 0);
            assert_eq!(std::ptr::read_unaligned(unaligned_ret), 6);
            let got_w: Vec<u16> = (0..6).map(|i| unaligned_w.add(i).read_unaligned()).collect();
            assert_eq!(got_w, [b'h' as u16, b'e' as u16, b'l' as u16, b'l' as u16, b'o' as u16, 0]);

            // Truncation returns STRUNCATE and NUL-terminates within sz.
            assert_eq!(mbstowcs_s(unaligned_ret, unaligned_w, 4, b"hello\0".as_ptr(), TRUNCATE), super::errno::STRUNCATE);
            assert_eq!(std::ptr::read_unaligned(unaligned_ret), 4);
            let trunc_w: Vec<u16> = (0..4).map(|i| unaligned_w.add(i).read_unaligned()).collect();
            assert_eq!(trunc_w, [b'h' as u16, b'e' as u16, b'l' as u16, 0]);

            // Round-trip wide -> C narrow from unaligned u16 input.
            let mut mb_buf = [0u8; 8];
            assert_eq!(wcstombs_s(unaligned_ret, mb_buf.as_mut_ptr(), 8, unaligned_w, TRUNCATE), 0);
            assert_eq!(std::ptr::read_unaligned(unaligned_ret), 4);
            assert_eq!(&mb_buf[..4], b"hel\0");

            // UCRT convert/{mbstowcs,wcstombs}.cpp validates the destination and
            // capacity pair before resetting the result count or either buffer.
            let prev = crate::ucrt::runtime::_set_invalid_parameter_handler(noop_invalid_param as *const () as usize);
            unaligned_ret.write_unaligned(99);
            let mb_error = mbstowcs_s(unaligned_ret, unaligned_w, 0, b"hi\0".as_ptr(), 2);
            let mb_count = unaligned_ret.read_unaligned();
            let wc_error = wcstombs_s(unaligned_ret, mb_buf.as_mut_ptr(), 0, unaligned_w, TRUNCATE);
            let _ = crate::ucrt::runtime::_set_invalid_parameter_handler(prev);
            assert_eq!((mb_error, mb_count, unaligned_w.read_unaligned()), (EINVAL, 99, b'h' as u16));
            assert_eq!((wc_error, unaligned_ret.read_unaligned(), mb_buf[0]), (EINVAL, 99, b'h'));

            // UTF-8 locale: ASCII fast path + non-ASCII + surrogate pair + EILSEQ invalid UTF-8.
            assert!(!crate::ucrt::locale::setlocale(2, b".UTF8\0".as_ptr()).is_null());
            let utf8_src = "café😀\0";
            let mut w_utf8 = [0u16; 16];
            let mut conv = 0usize;
            assert_eq!(mbstowcs_s(&mut conv, w_utf8.as_mut_ptr(), w_utf8.len(), utf8_src.as_ptr(), TRUNCATE), 0);
            let want_w: Vec<u16> = "café😀\0".encode_utf16().collect();
            assert_eq!(conv, want_w.len());
            assert_eq!(&w_utf8[..conv], &want_w[..]);

            let mut back = [0u8; 32];
            assert_eq!(wcstombs_s(&mut conv, back.as_mut_ptr(), back.len(), w_utf8.as_ptr(), TRUNCATE), 0);
            assert_eq!(conv, utf8_src.len());
            assert_eq!(&back[..conv], utf8_src.as_bytes());

            let bad_utf8 = [0xFFu8, 0xFE, 0];
            errno::set(0);
            assert_eq!(mbstowcs_s(&mut conv, w_utf8.as_mut_ptr(), w_utf8.len(), bad_utf8.as_ptr(), TRUNCATE), EILSEQ);
            assert_eq!(errno::get(), EILSEQ);

            let bad_utf16 = [0xD800u16, 0]; // lone surrogate
            errno::set(0);
            assert_eq!(wcstombs_s(&mut conv, back.as_mut_ptr(), back.len(), bad_utf16.as_ptr(), TRUNCATE), EILSEQ);
            assert_eq!(errno::get(), EILSEQ);

            assert!(!crate::ucrt::locale::setlocale(2, b"C\0".as_ptr()).is_null());
        }
    }

    #[test]
    fn strto_invalid_base_unaligned_and_hex_float_rounding() {
        unsafe extern "win64" fn noop_invalid_param(
            _e: *const u16,
            _f: *const u16,
            _file: *const u16,
            _line: u32,
            _r: usize,
        ) {
        }
        unsafe {
            let prev = crate::ucrt::runtime::_set_invalid_parameter_handler(
                noop_invalid_param as *const () as usize,
            );
            // Invalid bases (1, -1, 37) must set *end = s, errno = EINVAL, and return 0.
            let num = b"123\0";
            for bad_base in [1, -1, 37] {
                let mut end: *const u8 = std::ptr::null();
                errno::set(0);
                assert_eq!(strtol(num.as_ptr(), &mut end, bad_base), 0);
                assert_eq!(end, num.as_ptr());
                assert_eq!(errno::get(), EINVAL);

                let mut uend: *const u8 = std::ptr::null();
                errno::set(0);
                assert_eq!(strtoul(num.as_ptr(), &mut uend, bad_base), 0);
                assert_eq!(uend, num.as_ptr());
                assert_eq!(errno::get(), EINVAL);
            }
            let _ = crate::ucrt::runtime::_set_invalid_parameter_handler(prev);

            // Unaligned wide input & endptr must not panic on ARM64 / debug alignment checks.
            let units: Vec<u16> = "  -0x2aZ\0".encode_utf16().collect();
            let mut raw_w = vec![0xAAu8; units.len() * 2 + 3];
            let odd_w = raw_w.as_mut_ptr().add(1) as *mut u16;
            assert!(!odd_w.is_aligned());
            for (i, &u) in units.iter().enumerate() {
                odd_w.add(i).write_unaligned(u);
            }
            let mut raw_end = [0u8; 16];
            let odd_end = raw_end.as_mut_ptr().add(3) as *mut *const u16;
            assert!(!odd_end.is_aligned());
            assert_eq!(wcstol(odd_w, odd_end, 0), -42);
            assert_eq!(std::ptr::read_unaligned(odd_end), odd_w.add(7));

            // Hex float zero with huge exponent must be +0.0/-0.0 (never NaN, no ERANGE).
            errno::set(0);
            let z = strtod(b"0x0p2000\0".as_ptr(), std::ptr::null_mut());
            assert_eq!(z.to_bits(), 0.0f64.to_bits());
            assert_eq!(errno::get(), 0);

            errno::set(0);
            let nz = strtod(b"-0x0.000p9999\0".as_ptr(), std::ptr::null_mut());
            assert_eq!(nz.to_bits(), (-0.0f64).to_bits());
            assert_eq!(errno::get(), 0);

            // Leading fractional zeros in hex float must shift exponent accurately.
            assert_eq!(strtod(b"0x0.001p0\0".as_ptr(), std::ptr::null_mut()), 1.0 / 4096.0);

            // Trailing fractional zeros must not overflow mantissa or underflow to 0.
            errno::set(0);
            let min_norm = strtod(b"0x1.000000000000000000p-1022\0".as_ptr(), std::ptr::null_mut());
            assert_eq!(min_norm.to_bits(), f64::MIN_POSITIVE.to_bits());
            assert_eq!(errno::get(), 0);

            // Exact IEEE-754 round-to-nearest-even with sticky bits beyond 60-bit mantissa.
            let even_tie = strtod(
                b"0x1.0000000000000800000000000p0\0".as_ptr(),
                std::ptr::null_mut(),
            );
            assert_eq!(even_tie, 1.0);
            let even_sticky = strtod(
                b"0x1.0000000000000800000000001p0\0".as_ptr(),
                std::ptr::null_mut(),
            );
            assert_eq!(even_sticky, 1.0 + f64::EPSILON);
            let odd_tie = strtod(
                b"0x1.0000000000001800000000000p0\0".as_ptr(),
                std::ptr::null_mut(),
            );
            assert_eq!(odd_tie, 1.0 + 2.0 * f64::EPSILON);

            // Non-zero subnormals must NOT set ERANGE; true underflow to 0.0 must set ERANGE.
            errno::set(0);
            let sub = strtod(b"0x1p-1074\0".as_ptr(), std::ptr::null_mut());
            assert_eq!(sub.to_bits(), 1u64);
            assert_eq!(errno::get(), 0);

            errno::set(0);
            let sub_dec = strtod(b"4.9406564584124654e-324\0".as_ptr(), std::ptr::null_mut());
            assert_eq!(sub_dec.to_bits(), 1u64);
            assert_eq!(errno::get(), 0);

            errno::set(0);
            let uf_hex = strtod(b"0x1p-1075\0".as_ptr(), std::ptr::null_mut());
            assert_eq!(uf_hex, 0.0);
            assert_eq!(errno::get(), ERANGE);

            errno::set(0);
            let uf_dec = strtod(b"1e-400\0".as_ptr(), std::ptr::null_mut());
            assert_eq!(uf_dec, 0.0);
            assert_eq!(errno::get(), ERANGE);
        }
    }
}
