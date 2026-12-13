//! Number and currency formatting adapted from Wine 12.0-rc2
//! dlls/kernelbase/locale.c and dlls/kernel32/locale.c. Copyright 1995 Martin
//! von Loewis, 1998 David Lee Lambert, 2000 Julio César Gázquez, 2003 Jon
//! Griffiths, 2005 Dmitry Timoshkov, 2002, 2019 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const NO_USER_OVERRIDE: u32 = 0x8000_0000;
const INVALID: u32 = err::ERROR_INVALID_PARAMETER;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Style {
    Number,
    Currency,
}

struct Format {
    digits: usize,
    leading_zero: bool,
    groups: Vec<usize>,
    decimal: String,
    thousands: String,
    negative_order: u32,
    positive_order: u32,
    symbol: Option<String>,
}

impl Format {
    fn for_locale(loc: &ResolvedLocale, flags: u32, style: Style) -> Option<Self> {
        let read = |field| locale_info_for(loc, field | (flags & NO_USER_OVERRIDE));
        let number = |field| read(field)?.parse::<u32>().ok();
        let currency = style == Style::Currency;
        let digits = number(if currency { 0x19 } else { 0x11 })?;
        let leading = number(0x12)?;
        let negative_order = number(if currency { 0x1c } else { 0x1010 })?;
        let positive_order = if currency { number(0x1b)? } else { 0 };
        // Registry overrides are guest-writable, including large digit
        // counts. Validate before using them as padding or order indices.
        if digits > 9 || leading > 1 || positive_order > 3 || negative_order > if currency { 15 } else { 4 } {
            return None;
        }
        Some(Self {
            digits: digits as usize,
            leading_zero: leading != 0,
            groups: parse_locale_grouping(&read(if currency { 0x18 } else { 0x10 })?),
            decimal: read(if currency { 0x16 } else { 0x0e })?,
            thousands: read(if currency { 0x17 } else { 0x0f })?,
            negative_order,
            positive_order,
            symbol: if currency { Some(read(0x14)?) } else { None },
        })
    }

    unsafe fn custom(ptr: *const c_void, cp: Option<u32>, style: Style) -> Result<Self, u32> {
        // NUMBERFMT and CURRENCYFMT have the same Win64 layout up to and
        // including NegativeOrder. PositiveOrder occupies NUMBERFMT's tail
        // padding, and lpCurrencySymbol begins just past the 40-byte struct.
        let ptr = ptr.cast::<u8>();
        let word = |offset| ptr.add(offset).cast::<u32>().read_unaligned();
        let field = |offset, max| {
            let p = ptr.add(offset).cast::<*const u8>().read_unaligned();
            if p.is_null() {
                return Err(INVALID);
            }
            let s = read_text(p, cp)?;
            if s.encode_utf16().count() > max {
                return Err(INVALID);
            }
            Ok(s)
        };
        let currency = style == Style::Currency;
        let digits = word(0);
        let leading = word(4);
        let negative_order = word(32);
        let positive_order = if currency { word(36) } else { 0 };
        if digits > 9 || leading > 1 || positive_order > 3 || negative_order > if currency { 15 } else { 4 } {
            return Err(INVALID);
        }
        Ok(Self {
            digits: digits as usize,
            leading_zero: leading != 0,
            groups: parse_numberfmt_grouping(word(8)),
            decimal: field(16, 3)?,
            thousands: field(24, 3)?,
            negative_order,
            positive_order,
            symbol: if currency { Some(field(40, 12)?) } else { None },
        })
    }

    fn render(&self, raw: &str, sign: &str) -> Option<String> {
        let (amount, negative) = format_number_string(
            raw,
            self.digits,
            self.leading_zero,
            &self.groups,
            &self.decimal,
            &self.thousands,
        )?;
        let Some(symbol) = &self.symbol else {
            if !negative {
                return Some(amount);
            }
            return Some(match self.negative_order {
                0 => format!("({amount})"),
                1 => format!("{sign}{amount}"),
                2 => format!("{sign} {amount}"),
                3 => format!("{amount}{sign}"),
                4 => format!("{amount} {sign}"),
                _ => return None,
            });
        };
        if !negative {
            return Some(match self.positive_order {
                0 => format!("{symbol}{amount}"),
                1 => format!("{amount}{symbol}"),
                2 => format!("{symbol} {amount}"),
                3 => format!("{amount} {symbol}"),
                _ => return None,
            });
        }
        Some(match self.negative_order {
            0 => format!("({symbol}{amount})"),
            1 => format!("{sign}{symbol}{amount}"),
            2 => format!("{symbol}{sign}{amount}"),
            3 => format!("{symbol}{amount}{sign}"),
            4 => format!("({amount}{symbol})"),
            5 => format!("{sign}{amount}{symbol}"),
            6 => format!("{amount}{sign}{symbol}"),
            7 => format!("{amount}{symbol}{sign}"),
            8 => format!("{sign}{amount} {symbol}"),
            9 => format!("{sign}{symbol} {amount}"),
            10 => format!("{amount} {symbol}{sign}"),
            11 => format!("{symbol} {amount}{sign}"),
            12 => format!("{symbol} {sign}{amount}"),
            13 => format!("{amount}{sign} {symbol}"),
            14 => format!("({symbol} {amount})"),
            15 => format!("({amount} {symbol})"),
            _ => return None,
        })
    }
}

// None denotes the WCHAR entry points. The A forms interpret the input,
// format strings and final byte count in the same locale code page.
unsafe fn read_text(ptr: *const u8, cp: Option<u32>) -> Result<String, u32> {
    match cp {
        None => Ok(from_wide(ptr.cast())),
        Some(cp) => Ok(String::from_utf16_lossy(&mb_to_wide(cp, 0, cstr_slice(ptr))?)),
    }
}

unsafe fn render(
    loc: &ResolvedLocale,
    flags: u32,
    value: *const u8,
    fmt: *const c_void,
    style: Style,
    cp: Option<u32>,
) -> Result<String, u32> {
    if flags & !(NO_USER_OVERRIDE | LOCALE_USE_CP_ACP) != 0 || (!fmt.is_null() && flags & NO_USER_OVERRIDE != 0) {
        return Err(err::ERROR_INVALID_FLAGS);
    }
    let format = if fmt.is_null() {
        Format::for_locale(loc, flags, style).ok_or(INVALID)?
    } else {
        Format::custom(fmt, cp, style)?
    };
    let raw = read_text(value, cp)?;
    let sign = if raw.starts_with('-') {
        locale_info_for(loc, 0x51 | (flags & NO_USER_OVERRIDE)).ok_or(INVALID)?
    } else {
        String::new()
    };
    format.render(&raw, &sign).ok_or(INVALID)
}

pub(super) unsafe fn wide(
    loc: Option<ResolvedLocale>,
    flags: u32,
    value: LPCWSTR,
    fmt: *const c_void,
    out: LPWSTR,
    cap: i32,
    style: Style,
) -> i32 {
    let Some(loc) = loc.filter(|_| !value.is_null() && cap >= 0 && (cap == 0 || !out.is_null())) else {
        set_err(INVALID);
        return 0;
    };
    let s = match render(&loc, flags, value.cast(), fmt, style, None) {
        Ok(s) => s,
        Err(e) => {
            set_err(e);
            return 0;
        }
    };
    let Ok(need) = i32::try_from(s.encode_utf16().count() + 1) else {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    };
    if cap > 0 {
        write_wide_trunc(&s, out, cap as usize);
        if cap < need {
            set_err(err::ERROR_INSUFFICIENT_BUFFER);
            return 0;
        }
    }
    need
}

pub(super) unsafe fn ansi(
    lcid: u32,
    flags: u32,
    value: LPCSTR,
    fmt: *const c_void,
    out: LPSTR,
    cap: i32,
    style: Style,
) -> i32 {
    let Some(loc) = locale_names::specific_by_id(lcid).filter(|_| !value.is_null() && cap >= 0 && (cap == 0 || !out.is_null())) else {
        set_err(INVALID);
        return 0;
    };
    let cp = locale_ansi_code_page(&loc, flags);
    let s = match render(&loc, flags, value, fmt, style, Some(cp)) {
        Ok(s) => s,
        Err(e) => {
            set_err(e);
            return 0;
        }
    };
    let w = to_wide_z(&s);
    let Ok(n) = i32::try_from(w.len()) else {
        set_err(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    };
    WideCharToMultiByte(cp, 0, w.as_ptr(), n, out, cap, std::ptr::null(), std::ptr::null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CurrencyFmt {
        digits: u32,
        leading: u32,
        grouping: u32,
        decimal: *const u8,
        thousands: *const u8,
        negative: u32,
        positive: u32,
        symbol: *const u8,
    }

    const _: () = assert!(std::mem::size_of::<CurrencyFmt>() == 48);
    const _: () = assert!(std::mem::offset_of!(CurrencyFmt, positive) == 36);

    fn ansi_format() -> CurrencyFmt {
        CurrencyFmt {
            digits: 1,
            leading: 1,
            grouping: 3,
            decimal: c".".as_ptr().cast(),
            thousands: c",".as_ptr().cast(),
            negative: 0,
            positive: 0,
            symbol: c"$".as_ptr().cast(),
        }
    }

    #[test]
    fn currency_orders_and_custom_number_groupings() {
        let mut out = [0u8; 64];
        let mut fmt = ansi_format();
        unsafe {
            for (i, expected) in [
                "($1.0)", "-$1.0", "$-1.0", "$1.0-", "(1.0$)", "-1.0$", "1.0-$", "1.0$-", "-1.0 $", "-$ 1.0", "1.0 $-",
                "$ 1.0-", "$ -1.0", "1.0- $", "($ 1.0)", "(1.0 $)",
            ]
            .iter()
            .enumerate()
            {
                fmt.negative = i as u32;
                let n = GetCurrencyFormatA(0x409, 0, c"-1".as_ptr().cast(), (&raw const fmt).cast(), out.as_mut_ptr(), 64);
                assert_eq!(n as usize, expected.len() + 1, "NegativeOrder {i}");
                assert_eq!(from_ansi(out.as_ptr()), *expected);
            }
            for (i, expected) in ["$1.0", "1.0$", "$ 1.0", "1.0 $"].iter().enumerate() {
                fmt.positive = i as u32;
                let n = GetCurrencyFormatA(0x409, 0, c"1".as_ptr().cast(), (&raw const fmt).cast(), out.as_mut_ptr(), 64);
                assert_eq!(n as usize, expected.len() + 1, "PositiveOrder {i}");
                assert_eq!(from_ansi(out.as_ptr()), *expected);
            }
            fmt.negative = 1;
            for (grouping, expected) in [
                (23, "1,234,567,89.0"),
                (230, "1234,567,89.0"),
                (203, "1,234,567,,89.0"),
                (2030, "1234,567,,89.0"),
                (2003, "1,234,567,,,89.0"),
                (1200, "123456,,78,9.0"),
            ] {
                fmt.grouping = grouping;
                let n = GetNumberFormatA(
                    0x409,
                    0,
                    c"123456789".as_ptr().cast(),
                    (&raw const fmt).cast(),
                    out.as_mut_ptr(),
                    64,
                );
                assert_eq!(n as usize, expected.len() + 1, "Grouping {grouping}");
                assert_eq!(from_ansi(out.as_ptr()), expected);
            }
        }
    }

    #[test]
    fn number_and_currency_defaults_and_locale_codepages() {
        for (name, address) in [
            ("GetNumberFormatA", GetNumberFormatA as *const ()),
            ("GetCurrencyFormatA", GetCurrencyFormatA as *const ()),
            ("GetCurrencyFormatW", GetCurrencyFormatW as *const ()),
            ("GetCurrencyFormatEx", GetCurrencyFormatEx as *const ()),
        ] {
            assert_eq!(crate::lookup("kernel32.dll", name), Some(address));
        }
        let mut out = [0xabu8; 64];
        unsafe {
            let value = c"-2353.119".as_ptr().cast();
            let len = GetCurrencyFormatA(0x409, NO_USER_OVERRIDE, value, null(), null_mut(), 0);
            assert_eq!(len, 12);
            assert_eq!(
                GetCurrencyFormatA(0x409, NO_USER_OVERRIDE, value, null(), out.as_mut_ptr(), len),
                len
            );
            assert_eq!(from_ansi(out.as_ptr()), "($2,353.12)");
            assert_eq!(out[len as usize], 0xab);
            let value = c"1234.5".as_ptr().cast();
            let len = GetCurrencyFormatA(0x407, 0, value, null(), out.as_mut_ptr(), 64);
            assert_eq!(&out[..len as usize], b"1.234,50 \x80\0");
            let utf8 = GetCurrencyFormatA(0x407, LOCALE_USE_CP_ACP, value, null(), out.as_mut_ptr(), 64);
            assert_eq!(utf8, len + 2);
            assert_eq!(from_ansi(out.as_ptr()), "1.234,50 €");
            assert_eq!(GetNumberFormatA(0x407, 0, value, null(), out.as_mut_ptr(), 64), 9);
            assert_eq!(from_ansi(out.as_ptr()), "1.234,50");
        }
    }

    #[test]
    fn unaligned_currency_format_rounds_before_grouping() {
        #[repr(align(8))]
        struct Raw([u8; 144]);
        let mut raw = Raw([0xcc; 144]);
        unsafe {
            let p = raw.0.as_mut_ptr();
            let val = p.add(51).cast::<u16>();
            let sep = p.add(71).cast::<u16>();
            let symbol = p.add(77).cast::<u16>();
            let out = p.add(85).cast::<u16>();
            write_wide_z(val, 10, "-999.995");
            write_wide_z(sep, 3, ",");
            write_wide_z(symbol, 4, "€");
            let decimal = to_wide_z(".");
            let fmt = CurrencyFmt {
                digits: 2,
                leading: 1,
                grouping: 3,
                decimal: decimal.as_ptr().cast(),
                thousands: sep.cast(),
                negative: 8,
                positive: 3,
                symbol: symbol.cast(),
            };
            let fmt_ptr = p.add(1).cast::<CurrencyFmt>();
            fmt_ptr.write_unaligned(fmt);
            let expected = "-1,000.00 €";
            let need = GetCurrencyFormatEx(null(), 0, val, fmt_ptr.cast(), null_mut(), 0);
            assert_eq!(need, expected.encode_utf16().count() as i32 + 1);
            assert_eq!(GetCurrencyFormatW(0x409, 0, val, fmt_ptr.cast(), out, need), need);
            assert_eq!(from_wide(out), expected);
            assert_eq!(GetCurrencyFormatW(0x409, 0, val, fmt_ptr.cast(), out, 2), 0);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(from_wide(out), "-");
            assert_eq!(
                (raw.0[0], raw.0[49], raw.0[84], raw.0[85 + 2 * need as usize]),
                (0xcc, 0xcc, 0xcc, 0xcc)
            );
        }
    }

    #[test]
    fn currency_rejects_invalid_text_flags_and_fields_before_writes() {
        let mut out = [0x5au8; 32];
        unsafe {
            for invalid in [c"--", c".", c"0..", c"0-", c"23,53", c" 0.1", c"+1", c"1e4"] {
                assert_eq!(
                    GetCurrencyFormatA(0x409, 0, invalid.as_ptr().cast(), null(), out.as_mut_ptr(), 32),
                    0
                );
                assert_eq!(teb::last_error(), INVALID);
            }
            let value = c"1".as_ptr().cast();
            for fmt in [
                CurrencyFmt {
                    digits: u32::MAX,
                    ..ansi_format()
                },
                CurrencyFmt {
                    negative: 16,
                    ..ansi_format()
                },
                CurrencyFmt {
                    positive: 4,
                    ..ansi_format()
                },
                CurrencyFmt {
                    symbol: null(),
                    ..ansi_format()
                },
                CurrencyFmt {
                    decimal: null(),
                    ..ansi_format()
                },
                CurrencyFmt {
                    thousands: null(),
                    ..ansi_format()
                },
            ] {
                assert_eq!(
                    GetCurrencyFormatA(0x409, 0, value, (&raw const fmt).cast(), out.as_mut_ptr(), 32),
                    0
                );
                assert_eq!(teb::last_error(), INVALID);
            }
            let fmt = ansi_format();
            assert_eq!(
                GetNumberFormatA(0x409, NO_USER_OVERRIDE, value, (&raw const fmt).cast(), out.as_mut_ptr(), 32),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            assert_eq!(GetCurrencyFormatA(0x409, 0, value, null(), null_mut(), 1), 0);
            assert_eq!(teb::last_error(), INVALID);
            assert_eq!(GetCurrencyFormatA(0x409, 0, null(), null(), out.as_mut_ptr(), 32), 0);
            assert_eq!(teb::last_error(), INVALID);
            assert_eq!(out, [0x5a; 32]);
        }
    }
}
