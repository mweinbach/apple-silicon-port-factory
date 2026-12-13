//! Automation number parsing, numeric VARIANT selection, and alternate month names.
//!
//! Adapted from Wine 12.0-rc2, include/oleauto.h and dlls/oleaut32/{variant.c,
//! oleaut.c,tests/vartest.c,tests/varformat.c}. Copyright 1998 Jean-Claude Cote,
//! 1999-2000 Marcus Meissner, 2003 Jon Griffiths, 2005 Daniel Remenak,
//! 2006 Google (Benjamin Arai), and the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    automation_locale, locale_value, DecVal, DEC_MAX_MANTISSA, DISP_E_OVERFLOW,
    DISP_E_TYPEMISMATCH, VT_CY, VT_DECIMAL, VT_I1, VT_I2, VT_I4, VT_I8, VT_R4, VT_R8, VT_UI1,
    VT_UI2, VT_UI4, VT_UI8,
};
use crate::misc::icu::{
    checked_wide_input, text_span, U_INDEX_OUTOFBOUNDS_ERROR, U_MEMORY_ALLOCATION_ERROR,
};
use crate::strings::to_wide_z;
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, S_OK};
use std::sync::LazyLock;

// NUMPARSE is six 32-bit words, even on Win64. The caller only initializes
// cDig and dwInFlags before VarParseNumFromStr.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct NumParse {
    count: i32,
    allowed: u32,
    flags: u32,
    used: i32,
    shift: i32,
    power: i32,
}
const _: () = assert!(std::mem::size_of::<NumParse>() == 24);

const LEADING_WHITE: u32 = 0x00001;
const TRAILING_WHITE: u32 = 0x00002;
const LEADING_PLUS: u32 = 0x00004;
const TRAILING_PLUS: u32 = 0x00008;
const LEADING_MINUS: u32 = 0x00010;
const TRAILING_MINUS: u32 = 0x00020;
const HEX_OCT: u32 = 0x00040;
const PARENS: u32 = 0x00080;
const DECIMAL: u32 = 0x00100;
const THOUSANDS: u32 = 0x00200;
const CURRENCY: u32 = 0x00400;
const EXPONENT: u32 = 0x00800;
const USE_ALL: u32 = 0x01000;
const NEG: u32 = 0x10000;
const INEXACT: u32 = 0x20000;
const MAX_DIGITS: usize = 1024;

struct Symbols {
    minus: u16,
    plus: u16,
    decimal: u16,
    group: u16,
    money_decimal: u16,
    money_group: u16,
    currency: Vec<u16>,
}

impl Symbols {
    fn new(lcid: u32, flags: u32) -> Result<Self, i32> {
        let loc = automation_locale(lcid)?;
        let nls = flags & 0x8000_0000; // LOCALE_NOUSEROVERRIDE
        let symbol = |field, fallback| {
            locale_value(&loc, nls | field, fallback)
                .encode_utf16()
                .next()
                .unwrap_or_default()
        };
        let decimal = symbol(0x0e, ".");
        let group = symbol(0x0f, "");
        Ok(Self {
            minus: symbol(0x51, "-"),
            plus: symbol(0x50, "+"),
            decimal,
            group: if decimal == group { 0 } else { group },
            money_decimal: symbol(0x16, ""),
            money_group: symbol(0x17, ","),
            currency: locale_value(&loc, nls | 0x14, "$").encode_utf16().collect(),
        })
    }

    fn decimal_flags(&self, c: u16) -> u32 {
        if c == self.decimal {
            DECIMAL
        } else if c == self.money_decimal {
            DECIMAL | CURRENCY
        } else {
            0
        }
    }

    fn group_flags(&self, c: u16) -> u32 {
        // Apple ICU uses narrow no-break spaces for some locales where
        // Windows accepts NBSP and ordinary space as the thousands separator.
        if c == self.group || (matches!(self.group, 0xa0 | 0x202f) && matches!(c, 0x20 | 0xa0)) {
            THOUSANDS
        } else if c == self.money_group {
            THOUSANDS | CURRENCY
        } else {
            0
        }
    }
}

fn whitespace(c: u16) -> bool {
    char::from_u32(c.into()).is_some_and(char::is_whitespace)
}

fn digit(c: u16, radix: u32) -> Option<u8> {
    char::from_u32(c.into())?.to_digit(radix).map(|d| d as u8)
}

fn parse(
    text: &[u16],
    symbols: &Symbols,
    np: &mut NumParse,
    digits: &mut [u8],
    emit: impl FnOnce(&[u8]),
) -> Result<(), i32> {
    if text.len() > i32::MAX as usize {
        return Err(DISP_E_OVERFLOW);
    }
    let allowed = np.allowed;
    let mut i = 0;
    while let Some(&c) = text.get(i) {
        let group = symbols.group_flags(c);
        if allowed & DECIMAL != 0 && symbols.decimal_flags(c) != 0 {
            break;
        }
        if allowed & LEADING_WHITE != 0 && whitespace(c) {
            np.flags |= LEADING_WHITE;
        } else if group != 0 && allowed & group == group {
            return Err(DISP_E_TYPEMISMATCH);
        } else if allowed & !np.flags & LEADING_PLUS != 0 && c == symbols.plus {
            np.flags |= LEADING_PLUS;
        } else if allowed & !np.flags & LEADING_MINUS != 0 && c == symbols.minus {
            np.flags |= LEADING_MINUS | NEG;
        } else if allowed & !np.flags & CURRENCY != 0 && text[i..].starts_with(&symbols.currency) {
            np.flags |= CURRENCY;
            i += symbols.currency.len();
            continue;
        } else if allowed & !np.flags & PARENS != 0 && c == b'(' as u16 {
            np.flags |= PARENS;
        } else {
            break;
        }
        i += 1;
    }

    if allowed & HEX_OCT != 0 && np.flags & CURRENCY == 0 && text.get(i) == Some(&(b'&' as u16)) {
        np.shift = match text.get(i + 1) {
            Some(0x48 | 0x68) => 4, // &H
            Some(0x4f | 0x6f) => 3, // &O
            _ => 0,
        };
        if np.shift != 0 {
            np.flags |= HEX_OCT;
            i += 2;
        }
    }
    let radix = if np.shift == 0 { 10 } else { 1 << np.shift };
    let mut saw_zero = false;
    let mut truncated = false;
    let mut power = 0i64;
    while let Some(&c) = text.get(i) {
        let group = symbols.group_flags(c);
        let point = symbols.decimal_flags(c);
        if let Some(d) = digit(c, radix) {
            if np.count == 0 && d == 0 {
                saw_zero = true;
                power -= i64::from(np.flags & DECIMAL != 0);
            } else if np.count as usize == digits.len() {
                if np.shift != 0 {
                    return Err(DISP_E_OVERFLOW);
                }
                // Omitted whole digits still move the decimal point. Omitted
                // fractional digits must not rescale the retained prefix.
                truncated = true;
                power += i64::from(np.flags & DECIMAL == 0);
                if d != 0 {
                    np.flags |= INEXACT;
                }
            } else {
                digits[np.count as usize] = d;
                np.count += 1;
                power -= i64::from(np.flags & DECIMAL != 0);
            }
        } else if np.shift != 0 {
            break;
        } else if group != 0 && allowed & group == group && (np.count != 0 || saw_zero) {
            np.flags |= group;
        } else if point != 0 && allowed & !np.flags & DECIMAL != 0 {
            np.flags |= point;
        } else {
            break;
        }
        i += 1;
    }
    if np.count == 0 && saw_zero {
        digits[0] = 0;
        np.count = 1;
    }

    if allowed & EXPONENT != 0
        && np.flags & (HEX_OCT | CURRENCY) == 0
        && matches!(text.get(i), Some(0x45 | 0x65))
    {
        np.flags |= EXPONENT;
        i += 1;
        let negative = text.get(i) == Some(&symbols.minus);
        if negative || text.get(i) == Some(&symbols.plus) {
            i += 1;
        }
        let start = i;
        let mut exp = 0i64;
        while let Some(d) = text.get(i).and_then(|&c| digit(c, 10)) {
            exp = exp
                .checked_mul(10)
                .and_then(|v| v.checked_add(d.into()))
                .ok_or(DISP_E_OVERFLOW)?;
            i += 1;
        }
        if i == start {
            np.used = i as i32;
            return Err(DISP_E_TYPEMISMATCH);
        }
        power = power
            .checked_add(if negative { -exp } else { exp })
            .ok_or(DISP_E_OVERFLOW)?;
    }
    // Windows stores in-range trailing zero bytes even when normalization
    // excludes them from cDig. It never grants more space than input cDig.
    let written = np.count as usize;
    if np.shift == 0 && !truncated {
        while np.count > 1 && digits[np.count as usize - 1] == 0 {
            np.count -= 1;
            power = power.checked_add(1).ok_or(DISP_E_OVERFLOW)?;
        }
    }
    np.power = i32::try_from(power).map_err(|_| DISP_E_OVERFLOW)?;
    emit(&digits[..written]);

    let mut unclosed = np.flags & PARENS != 0;
    while let Some(&c) = text.get(i) {
        let group = symbols.group_flags(c);
        if group != 0 {
            // Even a space acts as a group separator here, taking precedence
            // over NUMPRS_TRAILING_WHITE.
            if allowed & group != group || np.shift != 0 {
                break;
            }
            np.flags |= group;
        } else if allowed & TRAILING_WHITE != 0 && whitespace(c) {
            np.flags |= TRAILING_WHITE;
        } else if allowed & TRAILING_PLUS != 0 && np.flags & LEADING_PLUS == 0 && c == symbols.plus
        {
            np.flags |= TRAILING_PLUS;
        } else if allowed & TRAILING_MINUS != 0
            && np.flags & LEADING_MINUS == 0
            && c == symbols.minus
        {
            np.flags |= TRAILING_MINUS | NEG;
        } else if unclosed && c == b')' as u16 {
            np.flags |= NEG;
            unclosed = false;
        } else if allowed & CURRENCY != 0
            && np.shift == 0
            && text[i..].starts_with(&symbols.currency)
        {
            np.flags |= CURRENCY;
            i += symbols.currency.len();
            continue;
        } else {
            break;
        }
        i += 1;
    }
    if unclosed {
        np.used = i as i32;
        return Err(DISP_E_TYPEMISMATCH);
    }
    if np.count == 0 || (allowed & USE_ALL != 0 && i != text.len()) {
        return Err(DISP_E_TYPEMISMATCH);
    }
    np.used = i as i32;
    Ok(())
}

pub unsafe extern "win64" fn VarParseNumFromStr(
    input: *const u16,
    lcid: u32,
    flags: u32,
    parse_info: *mut u8,
    output: *mut u8,
) -> i32 {
    let info = parse_info.cast::<NumParse>();
    if !text_span(info, 1, true) || !text_span(info, 1, false) || output.is_null() {
        return E_INVALIDARG;
    }
    let capacity = (&raw const (*info).count).read_unaligned();
    let mut np = NumParse {
        allowed: (&raw const (*info).allowed).read_unaligned(),
        ..NumParse::default()
    };
    let result = if input.is_null() {
        Err(DISP_E_TYPEMISMATCH)
    } else if capacity <= 0 {
        Err(E_INVALIDARG)
    } else {
        Symbols::new(lcid, flags).and_then(|symbols| {
            let mut digits = [0; MAX_DIGITS];
            let limit = (capacity as usize).min(MAX_DIGITS);
            if !text_span(output, limit, true) {
                return Err(E_INVALIDARG);
            }
            let input = checked_wide_input(input, -1).map_err(|code| match code {
                U_MEMORY_ALLOCATION_ERROR => E_OUTOFMEMORY,
                U_INDEX_OUTOFBOUNDS_ERROR => DISP_E_OVERFLOW,
                _ => E_INVALIDARG,
            })?;
            parse(&input, &symbols, &mut np, &mut digits[..limit], |bytes| {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
            })
        })
    };
    info.write_unaligned(np);
    result.map_or_else(|hr| hr, |()| S_OK)
}

const REAL_BITS: u32 = (1 << VT_R4) | (1 << VT_R8) | (1 << VT_CY);
const DECIMAL_BIT: u32 = 1 << VT_DECIMAL;

enum Number {
    Scalar(u16, u64),
    Decimal(DecVal),
}

impl Number {
    // VarNumFromParseNum never calls VariantClear. Preserve the unused bytes
    // of the caller's union, including the tail of a Win64 VARIANT.
    unsafe fn write(self, dst: *mut u8) {
        match self {
            Self::Decimal(d) => {
                let mut variant = [0u8; 24];
                d.write_to_variant(variant.as_mut_ptr());
                std::ptr::copy_nonoverlapping(variant.as_ptr(), dst, 16);
            }
            Self::Scalar(tag, bits) => {
                let size = match tag {
                    VT_I1 | VT_UI1 => 1,
                    VT_I2 | VT_UI2 => 2,
                    VT_I4 | VT_UI4 | VT_R4 => 4,
                    _ => 8,
                };
                dst.cast::<u16>().write_unaligned(tag);
                std::ptr::copy_nonoverlapping(bits.to_le_bytes().as_ptr(), dst.add(8), size);
            }
        }
    }
}

// Round digits * 10^power directly in base 10. This handles arbitrarily small
// fractions and exact halfway cases without a lossy conversion through f64.
fn rounded(digits: &[u8], power: i64) -> Option<u128> {
    let point = digits.len() as i64 + power;
    if point < 0 {
        return Some(0);
    }
    let (whole, fraction) = digits.split_at((point as usize).min(digits.len()));
    let n = whole
        .iter()
        .try_fold(0u128, |v, &d| v.checked_mul(10)?.checked_add(d.into()))?;
    if n != 0 && power > 0 {
        return n.checked_mul(10u128.checked_pow(power as u32)?);
    }
    if let Some((&first, rest)) = fraction.split_first() {
        if first > 5 || (first == 5 && (n & 1 != 0 || rest.iter().any(|&d| d != 0))) {
            return n.checked_add(1);
        }
    }
    Some(n)
}

fn integer(mag: u128, negative: bool, bit_pattern: bool, types: u32) -> Option<Number> {
    let negative = negative && mag != 0;
    for (signed, unsigned, width) in [
        (VT_I1, VT_UI1, 8),
        (VT_I2, VT_UI2, 16),
        (VT_I4, VT_UI4, 32),
        (VT_I8, VT_UI8, 64),
    ] {
        let limit = 1u128 << width;
        if mag >= limit {
            continue;
        }
        // A VB hexadecimal or octal literal may set the high bit of a
        // signed type. For decimal input the same bit denotes a sign.
        if types & (1 << signed) != 0 && (bit_pattern || mag < limit / 2 + u128::from(negative)) {
            let n = mag as u64;
            return Some(Number::Scalar(
                signed,
                if negative { n.wrapping_neg() } else { n },
            ));
        }
        if !negative && types & (1 << unsigned) != 0 {
            return Some(Number::Scalar(unsigned, mag as u64));
        }
    }
    None
}

fn real(value: f64, types: u32) -> Option<Number> {
    if !value.is_finite() {
        return None;
    }
    if types & (1 << VT_R4) != 0
        && (value == 0.0 || (f32::from_bits(1) as f64..=f32::MAX as f64).contains(&value.abs()))
    {
        return Some(Number::Scalar(VT_R4, (value as f32).to_bits().into()));
    }
    (types & (1 << VT_R8) != 0).then_some(Number::Scalar(VT_R8, value.to_bits()))
}

fn from_radix(digits: &[u8], shift: i32, types: u32) -> Option<Number> {
    let n = digits.iter().try_fold(0u64, |v, &d| {
        v.checked_mul(1 << shift)?.checked_add(d.into())
    })?;
    if let Some(value) = integer(n.into(), false, true, types) {
        return Some(value);
    }
    if types & DECIMAL_BIT != 0 {
        return Some(Number::Decimal(DecVal::from_u64(n)));
    }
    // Wine's radix path only offers floating point after DECIMAL and
    // only for an input that fits in the signed LONG range.
    let value = if n <= i32::MAX as u64 {
        n as f64
    } else if n == 1 << 31 {
        i32::MIN as f64
    } else {
        return None;
    };
    real(value, types)
}

fn from_decimal(digits: &[u8], power: i64, negative: bool, types: u32) -> Option<Number> {
    if power >= 0 || types & (REAL_BITS | DECIMAL_BIT) == 0 {
        if let Some(value) =
            rounded(digits, power).and_then(|mag| integer(mag, negative, false, types))
        {
            return Some(value);
        }
    }
    if types & ((1 << VT_R4) | (1 << VT_R8)) != 0 {
        // The standard decimal reader scales before conversion, even for
        // mantissas longer than the printable range of a double.
        let mut text = String::with_capacity(digits.len() + 13);
        if negative {
            text.push('-');
        }
        text.extend(digits.iter().map(|&d| char::from(b'0' + d)));
        text.push('e');
        text.push_str(&power.to_string());
        if let Some(value) = text.parse().ok().and_then(|v| real(v, types)) {
            return Some(value);
        }
    }
    if types & (1 << VT_CY) != 0 {
        if let Some(Number::Scalar(_, bits)) =
            rounded(digits, power + 4).and_then(|mag| integer(mag, negative, false, 1 << VT_I8))
        {
            return Some(Number::Scalar(VT_CY, bits));
        }
    }
    if types & DECIMAL_BIT != 0 {
        // A valid DECIMAL has a 96-bit magnitude and scale 0..28. Always
        // round from the original digits to avoid rounding a tail twice.
        for scale in (0..=(-power).clamp(0, 28)).rev() {
            if let Some(mantissa) =
                rounded(digits, power + scale).filter(|&n| n <= DEC_MAX_MANTISSA)
            {
                return Some(Number::Decimal(DecVal {
                    neg: negative,
                    scale: scale as u8,
                    mantissa,
                }));
            }
        }
    }
    None
}

pub unsafe extern "win64" fn VarNumFromParseNum(
    parse_info: *const u8,
    input: *const u8,
    types: u32,
    dst: *mut u8,
) -> i32 {
    let info = parse_info.cast::<NumParse>();
    if !text_span(info, 1, false) || input.is_null() || !text_span(dst, 24, true) {
        return E_INVALIDARG;
    }
    let count = (&raw const (*info).count).read_unaligned();
    let shift = (&raw const (*info).shift).read_unaligned();
    if count <= 0 || !matches!(shift, 0 | 3 | 4) {
        return E_INVALIDARG;
    }
    if count as usize > MAX_DIGITS {
        return DISP_E_OVERFLOW;
    }
    if !text_span(input, count as usize, false) {
        return E_INVALIDARG;
    }
    let digits = std::slice::from_raw_parts(input, count as usize);
    let radix = if shift == 0 { 10 } else { 1 << shift };
    if digits.iter().any(|&d| d >= radix) {
        return E_INVALIDARG;
    }
    let value = if shift == 0 {
        let power = (&raw const (*info).power).read_unaligned();
        let flags = (&raw const (*info).flags).read_unaligned();
        from_decimal(digits, power.into(), flags & NEG != 0, types)
    } else {
        from_radix(digits, shift, types)
    };
    match value {
        Some(n) => {
            n.write(dst);
            S_OK
        }
        None => DISP_E_OVERFLOW,
    }
}

// These are borrowed process-lifetime tables, not allocated BSTRs. Each
// table has twelve NUL-terminated strings followed by a null pointer.
fn month_table(names: [&str; 12]) -> usize {
    let mut table = Box::new([std::ptr::null_mut::<u16>(); 13]);
    for (slot, name) in table.iter_mut().zip(names) {
        *slot = Box::into_raw(to_wide_z(name).into_boxed_slice()).cast::<u16>();
    }
    Box::into_raw(table) as usize
}

pub unsafe extern "win64" fn GetAltMonthNames(lcid: u32, out: *mut *mut *mut u16) -> i32 {
    static ARABIC: LazyLock<usize> = LazyLock::new(|| {
        month_table([
            "محرم",
            "صفر",
            "ربيع الاول",
            "ربيع الثاني",
            "جمادى الاولى",
            "جمادى الثانية",
            "رجب",
            "شعبان",
            "رمضان",
            "شواك",
            "ذو القعدة",
            "ذو الحجة",
        ])
    });
    static POLISH: LazyLock<usize> = LazyLock::new(|| {
        month_table([
            "stycznia",
            "lutego",
            "marca",
            "kwietnia",
            "maja",
            "czerwca",
            "lipca",
            "sierpnia",
            "września",
            "października",
            "listopada",
            "grudnia",
        ])
    });
    static RUSSIAN: LazyLock<usize> = LazyLock::new(|| {
        month_table([
            "января",
            "февраля",
            "марта",
            "апреля",
            "мая",
            "июня",
            "июля",
            "августа",
            "сентября",
            "октября",
            "ноября",
            "декабря",
        ])
    });
    if !text_span(out, 1, true) {
        return E_INVALIDARG;
    }
    let table = match lcid & 0x3ff {
        0x01 => *ARABIC,
        0x15 => *POLISH,
        0x19 => *RUSSIAN,
        _ => 0,
    };
    out.write_unaligned(table as *mut *mut u16);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    const STD: u32 = 0x1fff;
    const INTS: u32 = (1 << VT_I1)
        | (1 << VT_UI1)
        | (1 << VT_I2)
        | (1 << VT_UI2)
        | (1 << VT_I4)
        | (1 << VT_UI4)
        | (1 << VT_I8)
        | (1 << VT_UI8);

    fn parse_str(text: &str, lcid: u32, flags: u32, cap: i32) -> (i32, NumParse, [u8; 64]) {
        assert!(cap <= 64);
        let mut buf = [0xa5u8; 26];
        let mut digits = [0xffu8; 64];
        let mut input = vec![0u8];
        input.extend(to_wide_z(text).into_iter().flat_map(u16::to_le_bytes));
        unsafe {
            let p = buf.as_mut_ptr().add(1);
            p.cast::<i32>().write_unaligned(cap);
            p.add(4).cast::<u32>().write_unaligned(flags);
            let hr = VarParseNumFromStr(
                input.as_ptr().add(1).cast(),
                lcid,
                0x8000_0000,
                p,
                digits.as_mut_ptr(),
            );
            let np = p.cast::<NumParse>().read_unaligned();
            assert_eq!(np.allowed, flags);
            assert_eq!((buf[0], buf[25]), (0xa5, 0xa5));
            assert!(digits[cap.max(0) as usize..].iter().all(|&d| d == 0xff));
            (hr, np, digits)
        }
    }

    #[test]
    fn numparse_registered_abi_and_unaligned_month_tables() {
        let parse: unsafe extern "win64" fn(*const u16, u32, u32, *mut u8, *mut u8) -> i32 =
            VarParseNumFromStr;
        let convert: unsafe extern "win64" fn(*const u8, *const u8, u32, *mut u8) -> i32 =
            VarNumFromParseNum;
        let months: unsafe extern "win64" fn(u32, *mut *mut *mut u16) -> i32 = GetAltMonthNames;
        for (ordinal, name, ptr) in [
            (46, "VarParseNumFromStr", parse as *const ()),
            (47, "VarNumFromParseNum", convert as *const ()),
            (332, "GetAltMonthNames", months as *const ()),
        ] {
            assert_eq!(crate::lookup("oleaut32.dll", name), Some(ptr));
            assert_eq!(crate::lookup_ordinal("oleaut32.dll", ordinal), Some(ptr));
        }
        unsafe {
            let mut buf = [0xa5u8; 10];
            let out = buf.as_mut_ptr().add(1).cast::<*mut *mut u16>();
            assert_eq!(months(0x409, null_mut()), E_INVALIDARG);
            for (lcid, index, word) in [
                (0x0c01, 0, "محرم"),
                (0x0415, 9, "października"),
                (0x0419, 11, "декабря"),
            ] {
                assert_eq!(months(lcid, out), S_OK);
                let table = out.read_unaligned();
                assert!(!table.is_null());
                assert_eq!(
                    crate::strings::from_wide(table.add(index).read_unaligned()),
                    word
                );
                assert!(table.add(12).read_unaligned().is_null());
                assert_eq!(months(lcid & 0x3ff, out), S_OK);
                assert_eq!(table, out.read_unaligned());
            }
            for lcid in [0, 0x409] {
                assert_eq!(months(lcid, out), S_OK);
                assert!(out.read_unaligned().is_null());
            }
            assert_eq!((buf[0], buf[9]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn numparse_syntax_locales_precision_and_truncation() {
        for (text, lcid, input, cap, flags, used, shift, power, expected) in [
            (
                "  +10.50e-1 ",
                0x409,
                STD,
                8,
                LEADING_WHITE | TRAILING_WHITE | LEADING_PLUS | DECIMAL | EXPONENT,
                12,
                0,
                -2,
                &[1, 0, 5][..],
            ),
            (
                "($1,234.50)",
                0x409,
                STD,
                8,
                PARENS | NEG | THOUSANDS | DECIMAL | CURRENCY,
                11,
                0,
                -1,
                &[1, 2, 3, 4, 5],
            ),
            (
                "1 234,5 €",
                0x40c,
                STD,
                8,
                THOUSANDS | DECIMAL | CURRENCY,
                9,
                0,
                -1,
                &[1, 2, 3, 4, 5],
            ),
            (
                "1.234,5-",
                0x407,
                STD,
                8,
                THOUSANDS | DECIMAL | TRAILING_MINUS | NEG,
                8,
                0,
                -1,
                &[1, 2, 3, 4, 5],
            ),
            ("zł2złzł", 0x415, STD, 8, CURRENCY, 7, 0, 0, &[2]),
            ("&h0aF0", 0x409, STD, 4, HEX_OCT, 6, 4, 0, &[10, 15, 0]),
            ("&o128", 0x409, HEX_OCT, 4, HEX_OCT, 4, 3, 0, &[1, 2]),
            ("0100", 0x409, HEX_OCT, 4, 0, 4, 0, 2, &[1]),
            ("0x11", 0x409, HEX_OCT, 4, 0, 1, 0, 0, &[0]),
            ("1,,00,0", 0x409, STD, 4, THOUSANDS, 7, 0, 3, &[1]),
            ("0.00120", 0x409, STD, 4, DECIMAL, 7, 0, -4, &[1, 2]),
            (".000", 0x409, STD, 1, DECIMAL, 4, 0, -3, &[0]),
            ("11", 0x409, 0, 1, INEXACT, 2, 0, 1, &[1]),
            ("10", 0x409, 0, 1, 0, 2, 0, 1, &[1]),
            (
                "1.239",
                0x409,
                STD,
                3,
                DECIMAL | INEXACT,
                5,
                0,
                -2,
                &[1, 2, 3],
            ),
            (
                "-0-",
                0x409,
                LEADING_MINUS | TRAILING_MINUS,
                2,
                NEG | LEADING_MINUS,
                2,
                0,
                0,
                &[0],
            ),
        ] {
            let (hr, np, digits) = parse_str(text, lcid, input, cap);
            assert_eq!(hr, S_OK, "{text}");
            assert_eq!(
                (np.flags, np.used, np.shift, np.power),
                (flags, used, shift, power),
                "{text}"
            );
            assert_eq!(&digits[..np.count as usize], expected, "{text}");
        }
    }

    #[test]
    fn numparse_invalid_inputs_and_incomplete_consumption() {
        for text in [
            "", ".", "()", "(1", "1e+", "x", "٠", "&h", "&o8", "1.2.3", "$&h1", ",1",
        ] {
            assert_eq!(
                parse_str(text, 0x409, STD, 8).0,
                DISP_E_TYPEMISMATCH,
                "{text}"
            );
        }
        let (hr, np, digits) = parse_str("0 ", 0x409, USE_ALL, 1);
        assert_eq!((hr, np.used, digits[0]), (DISP_E_TYPEMISMATCH, 0, 0));
        assert_eq!(
            parse_str("1 ", 0x40c, TRAILING_WHITE | USE_ALL, 1).0,
            DISP_E_TYPEMISMATCH
        );
        for text in [
            "&h10",
            "&o77",
            "1e2147483648",
            "10e9223372036854775807",
            "1e-99999999999999999999",
        ] {
            assert_eq!(parse_str(text, 0x409, STD, 1).0, DISP_E_OVERFLOW, "{text}");
        }
        assert_eq!(parse_str("1", 0x409, STD, 0).0, E_INVALIDARG);
        assert_eq!(parse_str("1", 0x409, STD, -1).0, E_INVALIDARG);
        unsafe {
            let mut np = NumParse {
                allowed: STD,
                count: 1,
                flags: 0xffff,
                ..NumParse::default()
            };
            let p = (&raw mut np).cast::<u8>();
            let mut d = 0xff;
            assert_eq!(
                VarParseNumFromStr(null(), 0, 0, p, &mut d),
                DISP_E_TYPEMISMATCH
            );
            assert_eq!(
                np,
                NumParse {
                    allowed: STD,
                    ..NumParse::default()
                }
            );
            assert_eq!(d, 0xff);
            assert_eq!(
                VarParseNumFromStr(null(), 0, 0, null_mut(), &mut d),
                E_INVALIDARG
            );
            assert_eq!(
                VarParseNumFromStr(null(), 0, 0, p, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(VarNumFromParseNum(p, &d, INTS, null_mut()), E_INVALIDARG);
            assert_eq!(VarNumFromParseNum(p, null(), INTS, p), E_INVALIDARG);
            assert_eq!(VarNumFromParseNum(null(), &d, INTS, p), E_INVALIDARG);
            let mut out = [0xa5; 24];
            for (digit, count, shift) in [(0xff, 1, 0), (1, 1, 31), (1, 0, 0), (8, 1, 3)] {
                np.count = count;
                np.shift = shift;
                let info = (&raw const np).cast::<u8>();
                assert_eq!(
                    VarNumFromParseNum(info, &digit, INTS, out.as_mut_ptr()),
                    E_INVALIDARG
                );
            }
            assert_eq!(out, [0xa5; 24]);
        }
    }

    #[test]
    fn numparse_rejects_unmapped_buffers_before_access() {
        let bad = std::ptr::dangling_mut::<u8>();
        let mut np = NumParse {
            count: 1,
            allowed: STD,
            ..NumParse::default()
        };
        let p = (&raw mut np).cast::<u8>();
        let mut dst = [0xa5; 24];
        let input = to_wide_z("1");
        let mut digit = 7;
        unsafe {
            assert_eq!(GetAltMonthNames(0x0419, bad.cast()), E_INVALIDARG);
            assert_eq!(
                VarNumFromParseNum(bad, &digit, INTS, dst.as_mut_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                VarNumFromParseNum(p, bad, INTS, dst.as_mut_ptr()),
                E_INVALIDARG
            );
            assert_eq!(VarNumFromParseNum(p, &digit, INTS, bad), E_INVALIDARG);
            assert_eq!(
                VarParseNumFromStr(input.as_ptr(), 0x409, 0, bad, &mut digit),
                E_INVALIDARG
            );
            assert_eq!(
                VarParseNumFromStr(input.as_ptr(), 0x409, 0, p, bad),
                E_INVALIDARG
            );
            np.count = 1;
            assert_eq!(
                VarParseNumFromStr(bad.cast(), 0x409, 0, (&raw mut np).cast(), &mut digit),
                E_INVALIDARG
            );
        }
        assert_eq!(np.count, 0);
        assert_eq!(digit, 7);
        assert_eq!(dst, [0xa5; 24]);
    }

    fn convert(text: &str, types: u32) -> Result<[u8; 24], i32> {
        let (hr, np, digits) = parse_str(text, 0x409, STD, 64);
        assert_eq!(hr, S_OK, "{text}");
        let mut info = [0u8; 25];
        let mut out = [0xa5u8; 26];
        unsafe {
            let p = info.as_mut_ptr().add(1);
            p.cast::<NumParse>().write_unaligned(np);
            let hr = VarNumFromParseNum(p, digits.as_ptr(), types, out.as_mut_ptr().add(1));
            assert_eq!(p.cast::<NumParse>().read_unaligned(), np);
            assert_eq!((out[0], out[25]), (0xa5, 0xa5));
            if hr != S_OK {
                assert_eq!(out, [0xa5; 26]);
                return Err(hr);
            }
        }
        Ok(out[1..25].try_into().unwrap())
    }

    #[test]
    fn numparse_selects_smallest_permitted_integer_and_rounds_ties_even() {
        for (input, types, tag, bytes, bits) in [
            ("127", INTS, VT_I1, 1, 127u64),
            ("128", INTS, VT_UI1, 1, 128),
            ("256", INTS, VT_I2, 2, 256),
            ("-128", INTS, VT_I1, 1, 128),
            ("-129", INTS, VT_I2, 2, 0xff7f),
            ("32768", INTS, VT_UI2, 2, 32768),
            ("-32769", INTS, VT_I4, 4, 0xffff7fff),
            ("4294967295", INTS, VT_UI4, 4, u32::MAX as u64),
            ("-9223372036854775808", INTS, VT_I8, 8, i64::MIN as u64),
            ("18446744073709551615", INTS, VT_UI8, 8, u64::MAX),
            ("&h82", INTS, VT_I1, 1, 0x82),
            ("&h8002", INTS, VT_I2, 2, 0x8002),
            ("&hFFFFFFFFFFFFFFFF", INTS, VT_I8, 8, u64::MAX),
            ("&o377", INTS, VT_I1, 1, 0xff),
            ("-0.5", 1 << VT_UI1, VT_UI1, 1, 0),
            ("0.09", INTS, VT_I1, 1, 0),
            ("2.5", INTS, VT_I1, 1, 2),
            ("2.5001", INTS, VT_I1, 1, 3),
            ("3.5", INTS, VT_I1, 1, 4),
            ("1e-2147483648", INTS, VT_I1, 1, 0),
        ] {
            let out = convert(input, types).unwrap();
            let mut expected = [0xa5; 24];
            expected[..2].copy_from_slice(&tag.to_le_bytes());
            expected[8..8 + bytes].copy_from_slice(&bits.to_le_bytes()[..bytes]);
            assert_eq!(out, expected, "{input}");
        }
        for (text, types) in [
            ("-0.6", 1 << VT_UI1),
            ("127.5", 1 << VT_I1),
            ("18446744073709551615.5", INTS),
            ("&H10000000000000000", INTS),
            ("1e2147483647", INTS | REAL_BITS | DECIMAL_BIT),
            ("42", 0),
            ("79228162514264337593543950336", DECIMAL_BIT),
            ("922337203685477.5808", 1 << VT_CY),
        ] {
            assert_eq!(convert(text, types), Err(DISP_E_OVERFLOW), "{text}");
        }
    }

    #[test]
    fn numparse_real_currency_decimal_priority_and_limits() {
        for (text, types, tag, bits) in [
            ("1.25", INTS | REAL_BITS, VT_R4, 1.25f32.to_bits() as u64),
            ("1e40", REAL_BITS, VT_R8, 1e40f64.to_bits()),
            (
                "-0.125",
                (1 << VT_R8) | (1 << VT_CY),
                VT_R8,
                (-0.125f64).to_bits(),
            ),
            ("1e-94938484", REAL_BITS, VT_R4, 0),
            ("1.23445", (1 << VT_CY) | DECIMAL_BIT, VT_CY, 12344),
            ("1.23455", 1 << VT_CY, VT_CY, 12346),
            ("-922337203685477.5808", 1 << VT_CY, VT_CY, 1 << 63),
        ] {
            let out = convert(text, types).unwrap();
            assert_eq!(&out[..2], tag.to_le_bytes());
            let len = if tag == VT_R4 { 4 } else { 8 };
            assert_eq!(&out[8..8 + len], &bits.to_le_bytes()[..len], "{text}");
        }
        for (text, sign, scale, mag) in [
            ("-1.25", 0x80, 2, 125u128),
            ("&hFF", 0, 0, 255),
            ("79228162514264337593543950335", 0, 0, DEC_MAX_MANTISSA),
            ("15e-29", 0, 28, 2),
        ] {
            let out = convert(text, DECIMAL_BIT).unwrap();
            assert_eq!(&out[..4], &[VT_DECIMAL as u8, 0, scale, sign]);
            assert_eq!(&out[4..8], ((mag >> 64) as u32).to_le_bytes());
            assert_eq!(&out[8..16], (mag as u64).to_le_bytes());
            assert_eq!(&out[16..], &[0xa5; 8]);
        }
    }
}
