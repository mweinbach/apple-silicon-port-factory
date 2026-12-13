//! printf engine (`__stdio_common_v*printf*`, msvcrt `_vsnprintf`, ...).
//!
//! Formats into a `Vec<u16>` (wide) or `Vec<u8>` (narrow) of code units.
//! Windows semantics: `long` is 32 bit; `%I64`, `%I32`, `%I`, `%z`, `%t`,
//! `%j`, `%ll`, `%w` are supported; `%p` prints 16 uppercase hex digits;
//! `%n` is refused (invalid parameter), as in the UCRT default.
//!
//! Option bits (`_CRT_INTERNAL_PRINTF_*`):
//! 1 LEGACY_VSPRINTF_NULL_TERMINATION, 2 STANDARD_SNPRINTF_BEHAVIOR,
//! 4 LEGACY_WIDE_SPECIFIERS, 8 LEGACY_MSVCRT_COMPATIBILITY,
//! 0x10 LEGACY_THREE_DIGIT_EXPONENTS.

use crate::strings::strlen;
use crate::va::VaList;
use std::ffi::c_void;

pub const LEGACY_VSPRINTF_NULL_TERMINATION: u64 = 1;
pub const STANDARD_SNPRINTF_BEHAVIOR: u64 = 2;
pub const LEGACY_WIDE_SPECIFIERS: u64 = 4;
pub const LEGACY_MSVCRT_COMPATIBILITY: u64 = 8;
pub const LEGACY_THREE_DIGIT_EXPONENTS: u64 = 0x10;
pub const STANDARD_ROUNDING: u64 = 0x20;

/// Source format string as code units.
#[derive(Clone, Copy)]
pub enum Fmt {
    Narrow(*const u8),
    Wide(*const u16),
}

impl Fmt {
    unsafe fn at(&self, i: usize) -> u32 {
        match self {
            Fmt::Narrow(p) => *p.add(i) as u32,
            Fmt::Wide(p) => std::ptr::read_unaligned(p.add(i)) as u32,
        }
    }
    fn wide(&self) -> bool {
        matches!(self, Fmt::Wide(_))
    }
}

#[derive(Default, Clone, Copy)]
struct Spec {
    left: bool,
    plus: bool,
    space: bool,
    alt: bool,
    zero: bool,
    width: usize,
    prec: Option<usize>,
}

/// Output accumulator: code units (bytes for narrow, UTF-16 for wide).
pub struct Out {
    pub wide: bool,
    pub units: Vec<u32>,
}

impl Out {
    fn push_str(&mut self, s: &str) {
        if self.wide {
            self.units.extend(s.encode_utf16().map(|c| c as u32));
        } else {
            self.units.extend(s.bytes().map(|b| b as u32));
        }
    }
    fn push_units(&mut self, u: &[u32]) {
        self.units.extend_from_slice(u);
    }
    fn pad(&mut self, n: usize, c: u32) {
        self.units.extend(std::iter::repeat(c).take(n));
    }
}

fn pad_field(out: &mut Out, sp: &Spec, body: &[u32]) {
    let n = body.len();
    if sp.width > n && !sp.left {
        out.pad(sp.width - n, ' ' as u32);
    }
    out.push_units(body);
    if sp.width > n && sp.left {
        out.pad(sp.width - n, ' ' as u32);
    }
}

fn str_units(s: &str, wide: bool) -> Vec<u32> {
    if wide {
        s.encode_utf16().map(|c| c as u32).collect()
    } else {
        s.bytes().map(|b| b as u32).collect()
    }
}

/// Integer conversion with sign/prefix/precision/zero-padding.
fn fmt_int(out: &mut Out, sp: &Spec, neg: bool, mag: u64, conv: u8) {
    let digits = match conv {
        b'o' => format!("{mag:o}"),
        b'x' => format!("{mag:x}"),
        b'X' => format!("{mag:X}"),
        _ => format!("{mag}"),
    };
    let mut digits = if sp.prec == Some(0) && mag == 0 { String::new() } else { digits };
    if let Some(p) = sp.prec {
        while digits.len() < p {
            digits.insert(0, '0');
        }
    }
    let mut prefix = String::new();
    if neg {
        prefix.push('-');
    } else if matches!(conv, b'd' | b'i') {
        if sp.plus {
            prefix.push('+');
        } else if sp.space {
            prefix.push(' ');
        }
    }
    if sp.alt && mag != 0 {
        match conv {
            b'x' => prefix.push_str("0x"),
            b'X' => prefix.push_str("0X"),
            b'o' if !digits.starts_with('0') => digits.insert(0, '0'),
            _ => {}
        }
    }
    let total = prefix.len() + digits.len();
    if sp.zero && !sp.left && sp.prec.is_none() && sp.width > total {
        let z = "0".repeat(sp.width - total);
        let s = format!("{prefix}{z}{digits}");
        out.push_str(&s);
    } else {
        pad_field(out, sp, &str_units(&format!("{prefix}{digits}"), out.wide));
    }
}

/// C-style exponent formatting of `v` (finite, non-negative) with `prec`
/// fraction digits: `d.dddde+XX`.
fn exp_string(v: f64, prec: usize, upper: bool, three: bool) -> String {
    let s = format!("{:.*e}", prec, v);
    let (m, e) = s.split_once('e').unwrap();
    let e: i32 = e.parse().unwrap();
    let mind = if three { 3 } else { 2 };
    let es = format!("{}{:0width$}", if e < 0 { '-' } else { '+' }, e.unsigned_abs(), width = mind);
    format!("{m}{}{es}", if upper { 'E' } else { 'e' })
}

fn strip_trailing_zeros(s: &mut String) {
    let (mant, exp) = match s.find(['e', 'E']) {
        Some(i) => (s[..i].to_string(), s[i..].to_string()),
        None => (s.clone(), String::new()),
    };
    if mant.contains('.') {
        let t = mant.trim_end_matches('0').trim_end_matches('.').to_string();
        *s = t + &exp;
    }
}

fn hex_float(v: f64, prec: Option<usize>, upper: bool, alt: bool, standard_rounding: bool) -> String {
    let bits = v.to_bits();
    let exp_bits = ((bits >> 52) & 0x7FF) as i32;
    let mant = bits & ((1u64 << 52) - 1);
    let (mut lead, exp) = if exp_bits == 0 {
        if mant == 0 {
            (0u32, 0)
        } else {
            (0u32, -1022)
        }
    } else {
        (1u32, exp_bits - 1023)
    };
    let p = prec.unwrap_or(13);
    let frac = if p == 0 {
        let half = 1u64 << 51;
        let round_up = if standard_rounding {
            mant > half || (mant == half && (lead & 1) != 0)
        } else {
            mant >= half
        };
        if round_up {
            lead += 1;
        }
        String::new()
    } else if p < 13 {
        let shift = (13 - p) * 4;
        let half = 1u64 << (shift - 1);
        let rem = mant & ((1u64 << shift) - 1);
        let mut q = mant >> shift;
        let round_up = if standard_rounding {
            rem > half || (rem == half && (q & 1) != 0)
        } else {
            rem >= half
        };
        if round_up {
            q += 1;
            if q >= (1u64 << (p * 4)) {
                lead += 1;
                q = 0;
            }
        }
        format!("{:0width$x}", q, width = p)
    } else if p == 13 {
        format!("{mant:013x}")
    } else {
        let mut s = format!("{mant:013x}");
        for _ in 13..p {
            s.push('0');
        }
        s
    };
    let s = if !frac.is_empty() {
        format!("0x{lead}.{frac}p{exp:+}")
    } else if alt {
        format!("0x{lead}.p{exp:+}")
    } else {
        format!("0x{lead}p{exp:+}")
    };
    if upper {
        s.to_uppercase()
    } else {
        s
    }
}

unsafe fn fmt_float(out: &mut Out, sp: &Spec, v: f64, conv: u8, opts: u64, loc: *mut c_void) {
    let upper = conv.is_ascii_uppercase();
    let neg = v.is_sign_negative();
    let a = v.abs();
    let mut body;
    if v.is_nan() {
        body = if neg { "nan(ind)".to_string() } else { "nan".to_string() };
        if upper {
            body = body.to_uppercase();
        }
    } else if v.is_infinite() {
        body = if upper { "INF".into() } else { "inf".into() };
    } else {
        let three = opts & LEGACY_THREE_DIGIT_EXPONENTS != 0;
        let p = sp.prec.unwrap_or(6);
        body = match conv.to_ascii_lowercase() {
            b'f' => format!("{:.*}", p, a),
            b'e' => exp_string(a, p, upper, three),
            b'a' => hex_float(a, sp.prec, upper, sp.alt, opts & STANDARD_ROUNDING != 0),
            _ => {
                // %g
                let p = if p == 0 { 1 } else { p };
                let x = if a == 0.0 {
                    0
                } else {
                    let s = format!("{:.*e}", p - 1, a);
                    s.split_once('e').unwrap().1.parse::<i32>().unwrap()
                };
                let mut s = if (x as i64) < p as i64 && x >= -4 {
                    format!("{:.*}", (p as i64 - 1 - x as i64) as usize, a)
                } else {
                    exp_string(a, p - 1, upper, three)
                };
                if !sp.alt {
                    strip_trailing_zeros(&mut s);
                }
                s
            }
        };
        if sp.alt && !body.contains('.') && conv.to_ascii_lowercase() != b'a' {
            match body.find(['e', 'E']) {
                Some(i) => body.insert(i, '.'),
                None => body.push('.'),
            }
        }
    }
    let sign = if neg && !(v.is_nan()) {
        "-"
    } else if v.is_nan() && neg {
        "-"
    } else if sp.plus {
        "+"
    } else if sp.space {
        " "
    } else {
        ""
    };
    let dec_units: Vec<u32> = if out.wide {
        super::locale::numeric_decimal_wide(loc).iter().map(|&u| u as u32).collect()
    } else {
        super::locale::numeric_decimal_narrow(loc).iter().map(|&b| b as u32).collect()
    };
    let localize = |s: &str| -> Vec<u32> {
        let mut u = Vec::with_capacity(s.len() + dec_units.len());
        for b in s.bytes() {
            if b == b'.' {
                u.extend_from_slice(&dec_units);
            } else {
                u.push(b as u32);
            }
        }
        u
    };
    let (pfx, rest) = if body.starts_with("0x") || body.starts_with("0X") {
        body.split_at(2)
    } else {
        ("", body.as_str())
    };
    let rest_units = localize(rest);
    let total = sign.len() + pfx.len() + rest_units.len();
    if sp.zero && !sp.left && v.is_finite() && sp.width > total {
        out.push_str(sign);
        out.push_str(pfx);
        out.pad(sp.width - total, b'0' as u32);
        out.push_units(&rest_units);
    } else {
        let mut units = Vec::with_capacity(total);
        units.extend(sign.bytes().map(|b| b as u32));
        units.extend(pfx.bytes().map(|b| b as u32));
        units.extend_from_slice(&rest_units);
        pad_field(out, sp, &units);
    }
}

/// Core formatter using active global locale. Returns `None` on an invalid format (e.g. `%n`).
pub unsafe fn format(fmt: Fmt, out_wide: bool, opts: u64, args: &mut VaList) -> Option<Vec<u32>> {
    format_with_locale(fmt, out_wide, opts, std::ptr::null_mut(), args)
}

// Indexed printf argument validation follows Wine 12.0-rc2 dlls/msvcrt/printf.h,
// Copyright 2011 Piotr Caban for CodeWeavers, LGPL-2.1-or-later.
// Use the same parser for the type pass and for formatting. The first pass
// must reject gaps and inconsistent types before dereferencing any argument.
const ARG_MAX: usize = 100;

#[derive(Clone, Copy, PartialEq)]
enum PrintfType {
    Int,
    Int64,
    Double,
    Pointer,
    String { wide: bool, counted: bool },
}

#[derive(Default)]
struct PrintfSlots {
    indexed: Vec<Option<PrintfType>>,
    sequential: bool,
}

impl PrintfSlots {
    fn record(&mut self, index: Option<usize>, ty: PrintfType) -> Option<()> {
        let Some(index) = index else {
            self.sequential = true;
            return self.indexed.is_empty().then_some(());
        };
        if self.sequential {
            return None;
        }
        if self.indexed.len() <= index {
            self.indexed.resize(index + 1, None);
        }
        let slot = &mut self.indexed[index];
        if slot.is_some_and(|previous| previous != ty) {
            return None;
        }
        *slot = Some(ty);
        Some(())
    }
}

impl Fmt {
    // A number without a trailing '$' belongs to the ordinary width parser.
    // Return a zero-based Win64 slot only when the complete prefix is valid.
    unsafe fn index(self, cursor: &mut usize) -> Result<Option<usize>, ()> {
        let mut end = *cursor;
        let mut value = 0usize;
        while let Some(digit @ 0..=9) = self.at(end).checked_sub(u32::from(b'0')) {
            value = (value * 10 + digit as usize).min(ARG_MAX + 1);
            end += 1;
        }
        if self.at(end) != u32::from(b'$') {
            return Ok(None);
        }
        if !(1..=ARG_MAX).contains(&value) {
            return Err(());
        }
        *cursor = end + 1;
        Ok(Some(value - 1))
    }
}

unsafe fn printf_slots(fmt: Fmt, opts: u64) -> Option<PrintfSlots> {
    let mut slots = PrintfSlots::default();
    let mut unread = VaList::new(std::ptr::null());
    format_pass::<true>(fmt, fmt.wide(), opts, std::ptr::null_mut(), &mut unread, Some(&mut slots))?;
    slots.indexed.iter().all(Option::is_some).then_some(slots)
}

unsafe fn format_indexed(fmt: Fmt, opts: u64, loc: *mut c_void, va: *const u8) -> Option<Vec<u32>> {
    let null = match fmt {
        Fmt::Narrow(p) => p.is_null(),
        Fmt::Wide(p) => p.is_null(),
    };
    let slots = if null { None } else { printf_slots(fmt, opts) };
    if !slots.is_some_and(|s| !va.is_null() || (!s.sequential && s.indexed.is_empty())) {
        super::errno::set(super::errno::EINVAL);
        super::runtime::invalid_parameter("printf: invalid positional arguments");
        return None;
    }
    let mut args = VaList::new(va);
    format_pass::<true>(fmt, fmt.wide(), opts, loc, &mut args, None)
}

unsafe fn fmt_wide_indexed(opts: u64, fmt: *const u16, loc: *mut c_void, va: *const u8) -> Option<Vec<u16>> {
    format_indexed(Fmt::Wide(fmt), opts, loc, va)
        .map(|units| units.into_iter().map(|unit| unit as u16).collect())
}

unsafe fn format_with_locale(
    fmt: Fmt,
    out_wide: bool,
    opts: u64,
    loc: *mut c_void,
    args: &mut VaList,
) -> Option<Vec<u32>> {
    format_pass::<false>(fmt, out_wide, opts, loc, args, None)
}

unsafe fn format_pass<const INDEXED: bool>(
    fmt: Fmt,
    out_wide: bool,
    opts: u64,
    loc: *mut c_void,
    args: &mut VaList,
    mut checking: Option<&mut PrintfSlots>,
) -> Option<Vec<u32>> {
    let mut out = Out { wide: out_wide, units: Vec::new() };
    let fw = fmt.wide();
    // In wide functions, does plain %s/%c mean wide? (legacy MS behaviour)
    let wide_default = fw && opts & LEGACY_WIDE_SPECIFIERS != 0;
    let mut i = 0usize;
    loop {
        let c = fmt.at(i);
        if c == 0 {
            break;
        }
        if c != '%' as u32 {
            if checking.is_none() {
                out.units.push(c);
            }
            i += 1;
            continue;
        }
        i += 1;
        if INDEXED && fmt.at(i) == '%' as u32 {
            if checking.is_none() {
                out.units.push('%' as u32);
            }
            i += 1;
            continue;
        }
        let index = if INDEXED { fmt.index(&mut i).ok()? } else { None };
        let mut sp = Spec::default();
        // Flags
        loop {
            let unit = fmt.at(i);
            if INDEXED && unit > 0x7f {
                return None;
            }
            match unit as u8 {
                b'-' => sp.left = true,
                b'+' => sp.plus = true,
                b' ' => sp.space = true,
                b'#' => sp.alt = true,
                b'0' => sp.zero = true,
                _ => break,
            }
            i += 1;
        }
        // Width and precision consume independent int arguments. Indexed
        // reads leave the base of the va_list unchanged for repeated uses.
        let mut field_int = |cursor: &mut usize| -> Option<i32> {
            *cursor += 1;
            let slot = if INDEXED { fmt.index(cursor).ok()? } else { None };
            if let Some(types) = checking.as_deref_mut() {
                types.record(slot, PrintfType::Int)?;
                return Some(0);
            }
            Some(match slot {
                Some(n) => args.as_ptr().add(n * 8).cast::<i32>().read_unaligned(),
                None => args.next_i32(),
            })
        };
        // Width
        if fmt.at(i) == '*' as u32 {
            let w = field_int(&mut i)?;
            if w < 0 {
                sp.left = true;
            }
            if INDEXED && w == i32::MIN {
                super::errno::set(super::errno::ERANGE);
                return None;
            }
            sp.width = w.unsigned_abs() as usize;
        } else {
            while let Some(d) = char::from_u32(fmt.at(i)).and_then(|c| c.to_digit(10)) {
                sp.width = sp.width * 10 + d as usize;
                // The indexed APIs validate fields as CRT int values before
                // formatting. Stop here before a longer field can overflow.
                if INDEXED && sp.width > i32::MAX as usize {
                    return None;
                }
                i += 1;
            }
        }
        // Precision
        if fmt.at(i) == '.' as u32 {
            i += 1;
            if fmt.at(i) == '*' as u32 {
                let p = field_int(&mut i)?;
                sp.prec = if p < 0 { None } else { Some(p as usize) };
            } else {
                let mut p = 0usize;
                while let Some(d) = char::from_u32(fmt.at(i)).and_then(|c| c.to_digit(10)) {
                    p = p * 10 + d as usize;
                    if INDEXED && p > i32::MAX as usize {
                        return None;
                    }
                    i += 1;
                }
                sp.prec = Some(p);
            }
        }
        // Length: size in bytes of the integer argument; `wide_arg` for s/c.
        let mut size = 4usize;
        let mut wide_arg: Option<bool> = None;
        loop {
            let unit = fmt.at(i);
            if INDEXED && unit > 0x7f {
                return None;
            }
            match unit as u8 {
                b'h' => {
                    if fmt.at(i + 1) == 'h' as u32 {
                        size = 1;
                        i += 1;
                    } else {
                        size = 2;
                    }
                    wide_arg = Some(false);
                }
                b'l' => {
                    if fmt.at(i + 1) == 'l' as u32 {
                        size = 8;
                        i += 1;
                    } else {
                        size = 4;
                        wide_arg = Some(true);
                    }
                }
                b'w' => wide_arg = Some(true),
                b'L' | b'q' => size = 8,
                b'j' | b'z' | b't' => size = 8,
                b'I' => {
                    if fmt.at(i + 1) == '6' as u32 && fmt.at(i + 2) == '4' as u32 {
                        size = 8;
                        i += 2;
                    } else if fmt.at(i + 1) == '3' as u32 && fmt.at(i + 2) == '2' as u32 {
                        size = 4;
                        i += 2;
                    } else {
                        size = 8;
                    }
                }
                b'T' => wide_arg = Some(fw),
                _ => break,
            }
            i += 1;
        }
        let conv = fmt.at(i);
        i += 1;
        let conv8 = if conv < 0x80 { conv as u8 } else { 0 };
        if let Some(types) = checking.as_deref_mut() {
            let ty = match conv8 {
                b'd' | b'i' | b'u' | b'o' | b'x' | b'X' if size == 8 => PrintfType::Int64,
                b'd' | b'i' | b'u' | b'o' | b'x' | b'X' | b'c' | b'C' => PrintfType::Int,
                b'e' | b'E' | b'f' | b'F' | b'g' | b'G' | b'a' | b'A' => PrintfType::Double,
                b'p' => PrintfType::Pointer,
                b's' | b'S' | b'Z' => PrintfType::String {
                    wide: wide_arg.unwrap_or(if conv8 == b's' { wide_default } else { !wide_default }),
                    counted: conv8 == b'Z',
                },
                _ => return None,
            };
            types.record(index, ty)?;
            continue;
        }
        let mut selected;
        let args = if let Some(n) = index {
            selected = VaList::new(args.as_ptr().add(n * 8));
            &mut selected
        } else {
            &mut *args
        };
        match conv8 {
            b'%' => out.units.push('%' as u32),
            b'd' | b'i' => {
                let raw = args.next_u64();
                let v: i64 = match size {
                    1 => raw as i8 as i64,
                    2 => raw as i16 as i64,
                    4 => raw as i32 as i64,
                    _ => raw as i64,
                };
                fmt_int(&mut out, &sp, v < 0, v.unsigned_abs(), b'd');
            }
            b'u' | b'o' | b'x' | b'X' => {
                let raw = args.next_u64();
                let v: u64 = match size {
                    1 => raw as u8 as u64,
                    2 => raw as u16 as u64,
                    4 => raw as u32 as u64,
                    _ => raw,
                };
                fmt_int(&mut out, &sp, false, v, conv8);
            }
            b'p' => {
                let v = args.next_u64();
                let s = format!("{v:016X}");
                let u = str_units(&s, out.wide);
                pad_field(&mut out, &Spec { zero: false, ..sp }, &u);
            }
            b'c' | b'C' => {
                let v = args.next_u64();
                let is_wide = wide_arg.unwrap_or(if conv8 == b'c' { wide_default } else { !wide_default });
                let cp = super::locale::locale_obj_cp(loc);
                let unit: Vec<u32> = if is_wide {
                    let ch = v as u16;
                    if out.wide {
                        vec![ch as u32]
                    } else {
                        match super::convert::wc_encode_cp(cp, ch) {
                            Ok(bytes) => bytes.into_iter().map(|b| b as u32).collect(),
                            Err(()) => {
                                super::errno::set(super::errno::EILSEQ);
                                return None;
                            }
                        }
                    }
                } else if out.wide {
                    let b = v as u8;
                    match super::convert::mb_decode_cp(cp, &[b]) {
                        Ok(Some((w, _))) => w.into_iter().map(|u| u as u32).collect(),
                        Ok(None) | Err(()) => {
                            super::errno::set(super::errno::EILSEQ);
                            return None;
                        }
                    }
                } else {
                    vec![v as u8 as u32]
                };
                pad_field(&mut out, &sp, &unit);
            }
            b's' | b'S' | b'Z' => {
                let p = args.next_u64() as usize;
                let is_wide = match wide_arg {
                    Some(w) => w,
                    None => {
                        if conv8 == b's' {
                            wide_default
                        } else {
                            // %S is the "other" width.
                            !wide_default
                        }
                    }
                };
                let cp = super::locale::locale_obj_cp(loc);
                let units: Vec<u32> = if conv8 == b'Z' {
                    // ANSI_STRING/UNICODE_STRING*: Length(u16), MaxLength, Buffer.
                    if p == 0 {
                        let null_u = str_units("(null)", out.wide);
                        match sp.prec {
                            Some(pr) if null_u.len() > pr => null_u[..pr].to_vec(),
                            _ => null_u,
                        }
                    } else {
                        let len = std::ptr::read_unaligned(p as *const u16) as usize;
                        let buf = std::ptr::read_unaligned((p + 8) as *const usize);
                        let res = if buf == 0 {
                            let null_u = str_units("(null)", out.wide);
                            Ok(match sp.prec {
                                Some(pr) if null_u.len() > pr => null_u[..pr].to_vec(),
                                _ => null_u,
                            })
                        } else if is_wide {
                            let s = read_wide_exact_unaligned(buf as *const u16, len / 2);
                            conv_wide(&s, out.wide, cp, sp.prec)
                        } else {
                            let s = std::slice::from_raw_parts(buf as *const u8, len);
                            conv_narrow(s, out.wide, cp, sp.prec)
                        };
                        match res {
                            Ok(u) => u,
                            Err(()) => {
                                super::errno::set(super::errno::EILSEQ);
                                return None;
                            }
                        }
                    }
                } else if p == 0 {
                    let null_u = str_units("(null)", out.wide);
                    match sp.prec {
                        Some(pr) if null_u.len() > pr => null_u[..pr].to_vec(),
                        _ => null_u,
                    }
                } else if is_wide {
                    let res = if out.wide {
                        Ok(read_wide_unaligned(p as *const u16, sp.prec)
                            .into_iter()
                            .map(|c| c as u32)
                            .collect())
                    } else {
                        conv_wide_ptr(p as *const u16, cp, sp.prec)
                    };
                    match res {
                        Ok(u) => u,
                        Err(()) => {
                            super::errno::set(super::errno::EILSEQ);
                            return None;
                        }
                    }
                } else {
                    let res = if !out.wide {
                        let np = p as *const u8;
                        let n = match sp.prec {
                            Some(pr) => (0..pr).take_while(|&k| *np.add(k) != 0).count(),
                            None => strlen(np),
                        };
                        Ok(std::slice::from_raw_parts(np, n).iter().map(|&b| b as u32).collect())
                    } else {
                        conv_narrow_ptr(p as *const u8, cp, sp.prec)
                    };
                    match res {
                        Ok(u) => u,
                        Err(()) => {
                            super::errno::set(super::errno::EILSEQ);
                            return None;
                        }
                    }
                };
                pad_field(&mut out, &sp, &units);
            }
            b'e' | b'E' | b'f' | b'F' | b'g' | b'G' | b'a' | b'A' => {
                let v = args.next_f64();
                fmt_float(&mut out, &sp, v, conv8, opts, loc);
            }
            b'n' => {
                let _ = args.next_u64();
                log::warn!("printf: %n is disabled (UCRT default) -> invalid parameter");
                super::runtime::invalid_parameter("printf %n");
                return None;
            }
            _ => {
                log::warn!("printf: unsupported conversion {:?}", char::from_u32(conv));
                super::runtime::invalid_parameter("printf: bad format");
                return None;
            }
        }
    }
    Some(out.units)
}

unsafe fn read_wide_unaligned(p: *const u16, max_units: Option<usize>) -> Vec<u16> {
    let mut v = Vec::new();
    let limit = max_units.unwrap_or(usize::MAX);
    let mut k = 0usize;
    while k < limit {
        let c = std::ptr::read_unaligned(p.add(k));
        if c == 0 {
            break;
        }
        v.push(c);
        k += 1;
    }
    v
}

unsafe fn read_wide_exact_unaligned(p: *const u16, count: usize) -> Vec<u16> {
    let mut v = Vec::with_capacity(count);
    for k in 0..count {
        v.push(std::ptr::read_unaligned(p.add(k)));
    }
    v
}

/// Incrementally convert a wide string pointer to narrow bytes under `cp`, stopping on NUL or
/// as soon as `max_out` output bytes are satisfied without reading past the precision boundary.
unsafe fn conv_wide_ptr(p: *const u16, cp: u32, max_out: Option<usize>) -> Result<Vec<u32>, ()> {
    if max_out == Some(0) {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut idx = 0usize;
    loop {
        if max_out.is_some_and(|lim| out.len() >= lim) {
            break;
        }
        let u0 = p.add(idx).read_unaligned();
        if u0 == 0 {
            break;
        }
        let (bytes, step) = if (0xD800..=0xDBFF).contains(&u0) {
            let u1 = p.add(idx + 1).read_unaligned();
            if (0xDC00..=0xDFFF).contains(&u1) {
                (super::convert::wc_encode_slice_cp(cp, &[u0, u1])?, 2)
            } else {
                (super::convert::wc_encode_cp(cp, u0)?, 1)
            }
        } else {
            (super::convert::wc_encode_cp(cp, u0)?, 1)
        };
        if max_out.is_some_and(|lim| out.len() + bytes.len() > lim) {
            break;
        }
        out.extend(bytes.into_iter().map(|b| b as u32));
        idx += step;
    }
    Ok(out)
}

/// Incrementally convert a narrow string pointer to wide UTF-16 units under `cp`, stopping on NUL
/// or as soon as `max_out` output UTF-16 units are satisfied without reading past the boundary.
unsafe fn conv_narrow_ptr(p: *const u8, cp: u32, max_out: Option<usize>) -> Result<Vec<u32>, ()> {
    if max_out == Some(0) {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        if max_out.is_some_and(|lim| out.len() >= lim) {
            break;
        }
        let b0 = *p.add(pos);
        if b0 == 0 {
            break;
        }
        let mut seq = [b0, 0, 0, 0];
        let need = if cp == 0 {
            1usize
        } else if cp == 65001 {
            match b0 {
                0x00..=0x7F => 1,
                0xC2..=0xDF => 2,
                0xE0..=0xEF => 3,
                0xF0..=0xF4 => 4,
                _ => return Err(()),
            }
        } else if crate::kernel32::string::IsDBCSLeadByteEx(cp, b0) != 0 {
            2
        } else {
            1
        };
        for k in 1..need {
            let bk = *p.add(pos + k);
            if bk == 0 {
                return Err(());
            }
            seq[k] = bk;
        }
        match super::convert::mb_decode_cp(cp, &seq[..need]) {
            Ok(Some((w, used))) => {
                if max_out.is_some_and(|lim| out.len() + w.len() > lim) {
                    break;
                }
                out.extend(w.into_iter().map(|u| u as u32));
                pos += used;
            }
            Ok(None) | Err(()) => return Err(()),
        }
    }
    Ok(out)
}

fn conv_wide(s: &[u16], out_wide: bool, cp: u32, max_out: Option<usize>) -> Result<Vec<u32>, ()> {
    if out_wide {
        let len = max_out.map_or(s.len(), |pr| pr.min(s.len()));
        return Ok(s[..len].iter().map(|&c| c as u32).collect());
    }
    if max_out == Some(0) {
        return Ok(Vec::new());
    }
    let Some(lim) = max_out else {
        return super::convert::wc_encode_slice_cp(cp, s)
            .map(|bytes| bytes.into_iter().map(|b| b as u32).collect());
    };
    let mut out = Vec::with_capacity(lim.min(s.len() * 2));
    let mut idx = 0usize;
    while idx < s.len() && out.len() < lim {
        let step = if (0xD800..=0xDBFF).contains(&s[idx])
            && idx + 1 < s.len()
            && (0xDC00..=0xDFFF).contains(&s[idx + 1])
        {
            2
        } else {
            1
        };
        let bytes = super::convert::wc_encode_slice_cp(cp, &s[idx..idx + step])?;
        if out.len() + bytes.len() > lim {
            break;
        }
        out.extend(bytes.into_iter().map(|b| b as u32));
        idx += step;
    }
    Ok(out)
}

fn conv_narrow(s: &[u8], out_wide: bool, cp: u32, max_out: Option<usize>) -> Result<Vec<u32>, ()> {
    if !out_wide {
        let len = max_out.map_or(s.len(), |pr| pr.min(s.len()));
        return Ok(s[..len].iter().map(|&b| b as u32).collect());
    }
    if max_out == Some(0) {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(max_out.map_or(s.len(), |pr| pr.min(s.len())));
    let mut pos = 0usize;
    while pos < s.len() {
        if max_out.is_some_and(|lim| out.len() >= lim) {
            break;
        }
        match super::convert::mb_decode_cp(cp, &s[pos..]) {
            Ok(Some((w, used))) => {
                if max_out.is_some_and(|lim| out.len() + w.len() > lim) {
                    break;
                }
                out.extend(w.into_iter().map(|u| u as u32));
                pos += used;
            }
            Ok(None) | Err(()) => return Err(()),
        }
    }
    Ok(out)
}

/// Narrow output as bytes.
pub fn units_to_bytes(u: &[u32]) -> Vec<u8> {
    u.iter().map(|&c| c as u8).collect()
}

// ---------------------------------------------------------------------------
// Buffer variants
// ---------------------------------------------------------------------------

/// Copy `res` into `buf[..count]` with `vsnprintf`-style semantics without assuming alignment.
unsafe fn store<T: Copy + From<u8>>(res: &[T], buf: *mut T, count: usize, opts: u64) -> i32 {
    let n = res.len();
    let zero: T = T::from(0u8);
    if buf.is_null() {
        return if count == 0 { n as i32 } else { -1 };
    }
    if n < count {
        std::ptr::copy_nonoverlapping(res.as_ptr() as *const u8, buf as *mut u8, n * std::mem::size_of::<T>());
        std::ptr::write_unaligned(buf.add(n), zero);
        return n as i32;
    }
    // Truncation (n >= count).
    std::ptr::copy_nonoverlapping(res.as_ptr() as *const u8, buf as *mut u8, count * std::mem::size_of::<T>());
    if opts & STANDARD_SNPRINTF_BEHAVIOR != 0 {
        if count > 0 {
            std::ptr::write_unaligned(buf.add(count - 1), zero);
        }
        return n as i32;
    }
    if opts & LEGACY_VSPRINTF_NULL_TERMINATION != 0 {
        return if n == count { n as i32 } else { -1 };
    }
    if count > 0 {
        std::ptr::write_unaligned(buf.add(count - 1), zero);
        return -2;
    }
    -1
}

unsafe fn fmt_narrow(opts: u64, fmt: *const u8, loc: *mut c_void, va: *const u8) -> Option<Vec<u8>> {
    if fmt.is_null() {
        super::runtime::invalid_parameter("printf: format is NULL");
        super::errno::set(super::errno::EINVAL);
        return None;
    }
    let mut a = VaList::new(va);
    format_with_locale(Fmt::Narrow(fmt), false, opts, loc, &mut a).map(|u| units_to_bytes(&u))
}

unsafe fn fmt_wide(opts: u64, fmt: *const u16, loc: *mut c_void, va: *const u8) -> Option<Vec<u16>> {
    if fmt.is_null() {
        super::runtime::invalid_parameter("wprintf: format is NULL");
        super::errno::set(super::errno::EINVAL);
        return None;
    }
    let mut a = VaList::new(va);
    format_with_locale(Fmt::Wide(fmt), true, opts, loc, &mut a).map(|u| u.iter().map(|&c| c as u16).collect())
}

/// Format a narrow Win32 printf format string using `va_list` without triggering
/// CRT invalid-parameter handlers (used by `user32!wsprintfA`).
pub(crate) unsafe fn format_narrow_va(fmt: *const u8, va: *const u8) -> Option<Vec<u8>> {
    if fmt.is_null() {
        return None;
    }
    let mut a = VaList::new(va);
    format(Fmt::Narrow(fmt), false, 0, &mut a).map(|u| units_to_bytes(&u))
}

/// Format a wide Win32 printf format string using `va_list` without triggering
/// CRT invalid-parameter handlers (used by `user32!wsprintfW`, where `%s`/`%c`
/// are wide and `%S`/`%C` are narrow).
pub(crate) unsafe fn format_wide_va(fmt: *const u16, va: *const u8) -> Option<Vec<u16>> {
    if fmt.is_null() {
        return None;
    }
    let mut a = VaList::new(va);
    format(Fmt::Wide(fmt), true, LEGACY_WIDE_SPECIFIERS, &mut a)
        .map(|u| u.iter().map(|&c| c as u16).collect())
}

pub unsafe extern "win64" fn __stdio_common_vsprintf(
    opts: u64,
    buf: *mut u8,
    count: usize,
    fmt: *const u8,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    match fmt_narrow(opts, fmt, loc, va) {
        Some(r) => store(&r, buf, count, opts),
        None => -1,
    }
}

pub unsafe extern "win64" fn __stdio_common_vswprintf_p(
    opts: u64,
    buf: *mut u16,
    count: usize,
    fmt: *const u16,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    match fmt_wide_indexed(opts, fmt, loc, va) {
        Some(r) => store(&r, buf, count, opts),
        None => -1,
    }
}

pub unsafe extern "win64" fn __stdio_common_vswprintf(
    opts: u64,
    buf: *mut u16,
    count: usize,
    fmt: *const u16,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    match fmt_wide(opts, fmt, loc, va) {
        Some(r) => store(&r, buf, count, opts),
        None => -1,
    }
}

unsafe fn store_s<T: Copy + From<u8>>(res: &[T], buf: *mut T, size: usize) -> i32 {
    if buf.is_null() || size == 0 {
        super::runtime::invalid_parameter("sprintf_s: buffer");
        super::errno::set(super::errno::EINVAL);
        return -1;
    }
    if res.len() >= size {
        std::ptr::write_unaligned(buf, T::from(0u8));
        super::errno::set(super::errno::ERANGE);
        super::runtime::invalid_parameter("sprintf_s: buffer too small");
        return -1;
    }
    std::ptr::copy_nonoverlapping(res.as_ptr() as *const u8, buf as *mut u8, res.len() * std::mem::size_of::<T>());
    std::ptr::write_unaligned(buf.add(res.len()), T::from(0u8));
    res.len() as i32
}

pub unsafe extern "win64" fn __stdio_common_vsprintf_s(
    opts: u64,
    buf: *mut u8,
    size: usize,
    fmt: *const u8,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    match fmt_narrow(opts, fmt, loc, va) {
        Some(r) => store_s(&r, buf, size),
        None => -1,
    }
}

pub unsafe extern "win64" fn __stdio_common_vswprintf_s(
    opts: u64,
    buf: *mut u16,
    size: usize,
    fmt: *const u16,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    match fmt_wide(opts, fmt, loc, va) {
        Some(r) => store_s(&r, buf, size),
        None => -1,
    }
}

const TRUNCATE: usize = usize::MAX;

unsafe fn store_sn<T: Copy + From<u8>>(res: &[T], buf: *mut T, size: usize, count: usize) -> i32 {
    if buf.is_null() || size == 0 {
        super::runtime::invalid_parameter("_vsnprintf_s: buffer");
        super::errno::set(super::errno::EINVAL);
        return -1;
    }
    let n = res.len();
    let limit = if count == TRUNCATE { size - 1 } else { count.min(size - 1) };
    if n <= limit {
        std::ptr::copy_nonoverlapping(res.as_ptr() as *const u8, buf as *mut u8, n * std::mem::size_of::<T>());
        std::ptr::write_unaligned(buf.add(n), T::from(0u8));
        return n as i32;
    }
    if count == TRUNCATE || count < size {
        std::ptr::copy_nonoverlapping(res.as_ptr() as *const u8, buf as *mut u8, limit * std::mem::size_of::<T>());
        std::ptr::write_unaligned(buf.add(limit), T::from(0u8));
        if count == TRUNCATE {
            super::errno::set(80); // STRUNCATE
        }
        return -1;
    }
    std::ptr::write_unaligned(buf, T::from(0u8));
    super::errno::set(super::errno::ERANGE);
    super::runtime::invalid_parameter("_vsnprintf_s: buffer too small");
    -1
}

pub unsafe extern "win64" fn __stdio_common_vsnprintf_s(
    opts: u64,
    buf: *mut u8,
    size: usize,
    count: usize,
    fmt: *const u8,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    match fmt_narrow(opts, fmt, loc, va) {
        Some(r) => store_sn(&r, buf, size, count),
        None => -1,
    }
}

pub unsafe extern "win64" fn __stdio_common_vsnwprintf_s(
    opts: u64,
    buf: *mut u16,
    size: usize,
    count: usize,
    fmt: *const u16,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    match fmt_wide(opts, fmt, loc, va) {
        Some(r) => store_sn(&r, buf, size, count),
        None => -1,
    }
}

/// Stream printf (used by stdio.rs and msvcrt).
pub unsafe fn vfprintf_impl(opts: u64, stream: *mut c_void, fmt: *const u8, va: *const u8) -> i32 {
    match fmt_narrow(opts, fmt, std::ptr::null_mut(), va) {
        Some(r) => super::stdio::write_stream_bytes(stream, &r),
        None => -1,
    }
}

pub unsafe extern "win64" fn __stdio_common_vfprintf(
    opts: u64,
    stream: *mut c_void,
    fmt: *const u8,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    match fmt_narrow(opts, fmt, loc, va) {
        Some(r) => super::stdio::write_stream_bytes(stream, &r),
        None => -1,
    }
}

pub unsafe extern "win64" fn __stdio_common_vfprintf_s(
    opts: u64,
    stream: *mut c_void,
    fmt: *const u8,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    __stdio_common_vfprintf(opts, stream, fmt, loc, va)
}

pub unsafe extern "win64" fn __stdio_common_vfwprintf(
    opts: u64,
    stream: *mut c_void,
    fmt: *const u16,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    let cp = super::locale::locale_obj_cp(loc);
    match fmt_wide(opts, fmt, loc, va) {
        Some(r) => super::stdio::write_stream_wide_cp(stream, &r, cp),
        None => -1,
    }
}

pub unsafe extern "win64" fn __stdio_common_vfwprintf_s(
    opts: u64,
    stream: *mut c_void,
    fmt: *const u16,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    __stdio_common_vfwprintf(opts, stream, fmt, loc, va)
}

pub unsafe extern "win64" fn __stdio_common_vfprintf_p(
    opts: u64,
    stream: *mut c_void,
    fmt: *const u8,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    match format_indexed(Fmt::Narrow(fmt), opts, loc, va).map(|u| units_to_bytes(&u)) {
        Some(r) => super::stdio::write_stream_bytes(stream, &r),
        None => -1,
    }
}

pub unsafe extern "win64" fn __stdio_common_vfwprintf_p(
    opts: u64,
    stream: *mut c_void,
    fmt: *const u16,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    match fmt_wide_indexed(opts, fmt, loc, va) {
        Some(r) => super::stdio::write_stream_wide_cp(stream, &r, super::locale::locale_obj_cp(loc)),
        None => -1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn f(fmt: &str, args: &[u64]) -> String {
        let z = std::ffi::CString::new(fmt).unwrap();
        let mut a = VaList::new(args.as_ptr() as *const u8);
        String::from_utf8(units_to_bytes(&format(Fmt::Narrow(z.as_ptr() as *const u8), false, 0, &mut a).unwrap())).unwrap()
    }

    #[test]
    fn positional_wide_unaligned_and_streams() {
        use crate::ucrt::stdio;
        let text: Vec<u16> = "%2$d %1$ls\0".encode_utf16().collect();
        let word: Vec<u16> = "foo\0".encode_utf16().collect();
        let mut raw_fmt = vec![0u8; text.len() * 2 + 1];
        let mut va = [0u8; 17];
        let mut raw_out = [0xccu8; 16];
        unsafe {
            let format = raw_fmt.as_mut_ptr().add(1).cast::<u16>();
            for (i, &unit) in text.iter().enumerate() {
                format.add(i).write_unaligned(unit);
            }
            let slots = va.as_mut_ptr().add(1).cast::<u64>();
            slots.write_unaligned(word.as_ptr() as u64);
            slots.add(1).write_unaligned(42);
            let out = raw_out.as_mut_ptr().add(1).cast::<u16>();
            let loc = std::ptr::null_mut();
            assert_eq!(__stdio_common_vswprintf_p(0, out, 7, format, loc, slots.cast()), 6);
            for (i, unit) in "42 foo\0".encode_utf16().enumerate() {
                assert_eq!(out.add(i).read_unaligned(), unit);
            }
            assert_eq!((raw_out[0], raw_out[15]), (0xcc, 0xcc));

            let fp = stdio::tmpfile();
            assert!(!fp.is_null());
            assert_eq!(__stdio_common_vfwprintf_p(0, fp.cast(), format, loc, slots.cast()), 6);
            let fmt = b"/%2$d %1$ls\0";
            assert_eq!(__stdio_common_vfprintf_p(0, fp.cast(), fmt.as_ptr(), loc, slots.cast()), 7);
            stdio::rewind(fp);
            let mut bytes = [0u8; 13];
            assert_eq!(stdio::fread(bytes.as_mut_ptr().cast(), 1, bytes.len(), fp), 13);
            assert_eq!(stdio::fclose(fp), 0);
            assert_eq!(&bytes, b"42 foo/42 foo");
        }
    }

    #[test]
    fn indexed_fields_validate_before_using_the_win64_slots() {
        unsafe {
            for bad in [
                "%1$d/%u", "%u/%1$d", "%2$d", "%0$d", "%101$d", "%1$*d",
                "%1$d/%1$ls", "%1$lld/%1$d", "%1$*1$f", "%1$n", "%1$", "%*1$%",
                "%1$184467440737095516160d", "%1$.184467440737095516160d",
            ] {
                let z = std::ffi::CString::new(bad).unwrap();
                assert!(printf_slots(Fmt::Narrow(z.as_ptr().cast()), 0).is_none(), "{bad}");
            }
            // The low byte of U+012D is '-', but it is not a format flag.
            let bad: Vec<u16> = "%1$\u{12d}d\0".encode_utf16().collect();
            assert!(printf_slots(Fmt::Wide(bad.as_ptr()), 0).is_none());
            let va = [0xfeed_face_0000_002au64, 6, 3];
            let loc = std::ptr::null_mut();
            let text = format_indexed(
                Fmt::Narrow(b"%1$*2$.*3$d %% %1$x\0".as_ptr()), 0, loc, va.as_ptr().cast(),
            ).unwrap();
            assert_eq!(units_to_bytes(&text), b"   042 % 2a");
            let literal = [0x0125, 0xd800, 0x25, 0x64, 0x24, 0u16];
            let wide = fmt_wide_indexed(0, literal.as_ptr(), loc, va.as_ptr().cast()).unwrap();
            assert_eq!(wide, [0x0125, 0xd800, 0x34, 0x32, 0x24]);
        }
    }

    #[test]
    fn integers_and_strings() {
        unsafe {
            assert_eq!(f("%d|%5d|%-5d|%05d", &[(-12i64) as u64, 42, 7, 3]), "-12|   42|7    |00003");
            assert_eq!(f("%x %X %#x %o", &[255, 255, 255, 8]), "ff FF 0xff 10");
            assert_eq!(f("%ld %lld %I64u", &[0xFFFF_FFFF, u64::MAX, u64::MAX]), "-1 -1 18446744073709551615");
            assert_eq!(f("%u", &[0xFFFF_FFFF_FFFF_FFFF]), "4294967295");
            let s = b"hello\0";
            assert_eq!(f("[%s] [%.3s] [%7s]", &[s.as_ptr() as u64, s.as_ptr() as u64, s.as_ptr() as u64]), "[hello] [hel] [  hello]");
            let w: Vec<u16> = "wide\0".encode_utf16().collect();
            assert_eq!(f("%ls %S", &[w.as_ptr() as u64, w.as_ptr() as u64]), "wide wide");
            assert_eq!(f("%s", &[0]), "(null)");
            assert_eq!(f("%p", &[0x1234]), "0000000000001234");
            assert_eq!(f("%c%%", &[b'A' as u64]), "A%");
            assert_eq!(f("%*d", &[(-4i64) as u64, 1]), "1   ");
        }
    }

    #[test]
    fn floats() {
        unsafe {
            let b = |v: f64| v.to_bits();
            assert_eq!(f("%f %.2f %e", &[b(1.5), b(3.14159), b(12345.678)]), "1.500000 3.14 1.234568e+04");
            assert_eq!(f("%g %g %g %g", &[b(0.0001), b(100000.0), b(1e6), b(1.5)]), "0.0001 100000 1e+06 1.5");
            assert_eq!(f("%G", &[b(1e-10)]), "1E-10");
            assert_eq!(f("%08.3f|%+.1f", &[b(-3.5), b(2.0)]), "-003.500|+2.0");
            assert_eq!(f("%f %f", &[b(f64::INFINITY), b(f64::NAN)]), "inf nan");
            assert_eq!(f("%a", &[b(1.0)]), "0x1.0000000000000p+0");
            assert_eq!(f("%.0f %#.0f", &[b(2.5), b(2.0)]), "2 2.");

            // LC_NUMERIC = de-DE formats floats with ',' via both global locale and explicit _locale_t.
            let loc_de = crate::ucrt::locale::_create_locale(4 /* LC_NUMERIC */, b"de-DE\0".as_ptr());
            assert!(!loc_de.is_null());
            let mut buf = [0u8; 32];
            let args = [b(1.5)];
            let n = __stdio_common_vsprintf(
                STANDARD_SNPRINTF_BEHAVIOR,
                buf.as_mut_ptr(),
                buf.len(),
                b"%.2f\0".as_ptr(),
                loc_de,
                args.as_ptr() as *const u8,
            );
            assert_eq!(n, 4);
            assert_eq!(&buf[..4], b"1,50");
            crate::ucrt::locale::_free_locale(loc_de);
        }
    }

    #[test]
    fn snprintf_semantics() {
        unsafe {
            let fmt = b"abcdef\0";
            let mut buf = [0xAAu8; 4];
            // UCRT opts==0 (swprintf style) returns -2 on truncation with non-zero buffer, -1 with count==0.
            assert_eq!(__stdio_common_vsprintf(0, buf.as_mut_ptr(), 4, fmt.as_ptr(), std::ptr::null_mut(), std::ptr::null()), -2);
            assert_eq!(&buf, b"abc\0");
            assert_eq!(__stdio_common_vsprintf(0, buf.as_mut_ptr(), 0, fmt.as_ptr(), std::ptr::null_mut(), std::ptr::null()), -1);
            assert_eq!(
                __stdio_common_vsprintf(STANDARD_SNPRINTF_BEHAVIOR, buf.as_mut_ptr(), 4, fmt.as_ptr(), std::ptr::null_mut(), std::ptr::null()),
                6
            );
            assert_eq!(__stdio_common_vsprintf(0, std::ptr::null_mut(), 0, fmt.as_ptr(), std::ptr::null_mut(), std::ptr::null()), 6);
        }
    }

    #[test]
    fn natural_string_hex_float_and_unaligned_vsnwprintf_s() {
        unsafe {
            // 1. %Ts uses natural character width (wide in vswprintf even when opts==0).
            let narrow = b"abcd\0";
            let wide: Vec<u16> = "WXYZ\0".encode_utf16().collect();
            let wfmt: Vec<u16> = "%s %Ts\0".encode_utf16().collect();
            let args = [narrow.as_ptr() as u64, wide.as_ptr() as u64];
            let mut wout = [0u16; 32];
            let n = __stdio_common_vswprintf(0, wout.as_mut_ptr(), wout.len(), wfmt.as_ptr(), std::ptr::null_mut(), args.as_ptr() as *const u8);
            assert_eq!(n, 9);
            assert_eq!(String::from_utf16_lossy(&wout[..9]), "abcd WXYZ");

            // 2. %a / %A rounding, carry into lead digit, prec > 13, and '#' flag.
            let b = |v: f64| v.to_bits();
            assert_eq!(f("%a %A", &[b(0.0), b(0.0)]), "0x0.0000000000000p+0 0X0.0000000000000P+0");
            assert_eq!(f("%.0a %#.0a", &[b(1.5), b(1.5)]), "0x2p+0 0x2.p+0");
            assert_eq!(f("%.1a", &[b(1.99)]), "0x2.0p+0");
            assert_eq!(f("%.20a", &[b(0.1)]), "0x1.999999999999a0000000p-4");
            assert_eq!(f("%#.1a", &[b(1.03125)]), "0x1.1p+0");
            let mut rbuf = [0u8; 32];
            let rargs = [b(1.03125)];
            let rn = __stdio_common_vsprintf(
                STANDARD_ROUNDING,
                rbuf.as_mut_ptr(),
                rbuf.len(),
                b"%#.1a\0".as_ptr(),
                std::ptr::null_mut(),
                rargs.as_ptr() as *const u8,
            );
            assert_eq!(rn, 8);
            assert_eq!(&rbuf[..8], b"0x1.0p+0");

            // 3. __stdio_common_vsnwprintf_s writes safely to odd-aligned UTF-16 output buffers.
            let mut raw = [0xEEu8; 32];
            let odd_w = raw.as_mut_ptr().add(1) as *mut u16;
            let fmt_w: Vec<u16> = "AB%uC\0".encode_utf16().collect();
            let a_u = [123u64];
            let written = __stdio_common_vsnwprintf_s(0, odd_w, 8, TRUNCATE, fmt_w.as_ptr(), std::ptr::null_mut(), a_u.as_ptr() as *const u8);
            assert_eq!(written, 6);
            let got: Vec<u16> = (0..7).map(|k| odd_w.add(k).read_unaligned()).collect();
            assert_eq!(got, "AB123C\0".encode_utf16().collect::<Vec<u16>>());
        }
    }

    #[test]
    fn lc_ctype_string_and_char_conversions() {
        unsafe {
            let wide_ae_euro: Vec<u16> = "ä€\0".encode_utf16().collect();
            let wide_ja: Vec<u16> = "あい\0".encode_utf16().collect();
            let cp1252_ae_euro: [u8; 3] = [0xE4, 0x80, 0];
            let cp932_a: [u8; 3] = [0x82, 0xA0, 0];

            // 1. Global setlocale(LC_CTYPE, "de-DE") selects CP1252.
            assert!(!crate::ucrt::locale::setlocale(2 /* LC_CTYPE */, b"de-DE\0".as_ptr()).is_null());
            let mut nbuf = [0u8; 32];
            let args_w = [wide_ae_euro.as_ptr() as u64];
            let n = __stdio_common_vsprintf(
                STANDARD_SNPRINTF_BEHAVIOR,
                nbuf.as_mut_ptr(),
                nbuf.len(),
                b"%ls\0".as_ptr(),
                std::ptr::null_mut(),
                args_w.as_ptr() as *const u8,
            );
            assert_eq!(n, 2);
            assert_eq!(&nbuf[..2], &[0xE4, 0x80]);

            // %lc encodes L'€' -> 0x80 in CP1252.
            let args_lc = [0x20ACu64];
            let n = __stdio_common_vsprintf(
                STANDARD_SNPRINTF_BEHAVIOR,
                nbuf.as_mut_ptr(),
                nbuf.len(),
                b"%lc\0".as_ptr(),
                std::ptr::null_mut(),
                args_lc.as_ptr() as *const u8,
            );
            assert_eq!(n, 1);
            assert_eq!(nbuf[0], 0x80);

            // Wide %hs decodes CP1252 [0xE4, 0x80] -> L"ä€" (not U+FFFD).
            let mut wbuf = [0u16; 32];
            let fmt_hs: Vec<u16> = "%hs\0".encode_utf16().collect();
            let args_n = [cp1252_ae_euro.as_ptr() as u64];
            let n = __stdio_common_vswprintf(
                STANDARD_SNPRINTF_BEHAVIOR,
                wbuf.as_mut_ptr(),
                wbuf.len(),
                fmt_hs.as_ptr(),
                std::ptr::null_mut(),
                args_n.as_ptr() as *const u8,
            );
            assert_eq!(n, 2);
            assert_eq!(&wbuf[..2], &[0x00E4, 0x20AC]);

            // Wide %hc decodes CP1252 0x80 -> L'€'.
            let fmt_hc: Vec<u16> = "%hc\0".encode_utf16().collect();
            let args_hc = [0x80u64];
            let n = __stdio_common_vswprintf(
                STANDARD_SNPRINTF_BEHAVIOR,
                wbuf.as_mut_ptr(),
                wbuf.len(),
                fmt_hc.as_ptr(),
                std::ptr::null_mut(),
                args_hc.as_ptr() as *const u8,
            );
            assert_eq!(n, 1);
            assert_eq!(wbuf[0], 0x20AC);

            // Unrepresentable wide char in CP1252 fails with -1 + EILSEQ.
            crate::ucrt::errno::set(0);
            let args_ja = [wide_ja.as_ptr() as u64];
            assert_eq!(
                __stdio_common_vsprintf(
                    STANDARD_SNPRINTF_BEHAVIOR,
                    nbuf.as_mut_ptr(),
                    nbuf.len(),
                    b"%ls\0".as_ptr(),
                    std::ptr::null_mut(),
                    args_ja.as_ptr() as *const u8,
                ),
                -1
            );
            assert_eq!(crate::ucrt::errno::get(), crate::ucrt::errno::EILSEQ);

            // Restore global C locale, then verify explicit _locale_t overrides.
            assert!(!crate::ucrt::locale::setlocale(0 /* LC_ALL */, b"C\0".as_ptr()).is_null());

            let loc_de = crate::ucrt::locale::_create_locale(2 /* LC_CTYPE */, b"de-DE\0".as_ptr());
            assert!(!loc_de.is_null());
            let n = __stdio_common_vsprintf(
                STANDARD_SNPRINTF_BEHAVIOR,
                nbuf.as_mut_ptr(),
                nbuf.len(),
                b"%ls\0".as_ptr(),
                loc_de,
                args_w.as_ptr() as *const u8,
            );
            assert_eq!(n, 2);
            assert_eq!(&nbuf[..2], &[0xE4, 0x80]);
            let n = __stdio_common_vswprintf(
                STANDARD_SNPRINTF_BEHAVIOR,
                wbuf.as_mut_ptr(),
                wbuf.len(),
                fmt_hs.as_ptr(),
                loc_de,
                args_n.as_ptr() as *const u8,
            );
            assert_eq!(n, 2);
            assert_eq!(&wbuf[..2], &[0x00E4, 0x20AC]);
            crate::ucrt::locale::_free_locale(loc_de);

            // Explicit ja-JP (CP932) DBCS roundtrip, precision boundary, and strict invalid rejection.
            let loc_ja = crate::ucrt::locale::_create_locale(2 /* LC_CTYPE */, b"ja-JP\0".as_ptr());
            assert!(!loc_ja.is_null());
            let n = __stdio_common_vsprintf(
                STANDARD_SNPRINTF_BEHAVIOR,
                nbuf.as_mut_ptr(),
                nbuf.len(),
                b"%.2ls\0".as_ptr(),
                loc_ja,
                args_ja.as_ptr() as *const u8,
            );
            assert_eq!(n, 2);
            assert_eq!(&nbuf[..2], &[0x82, 0xA0]);
            let n = __stdio_common_vsprintf(
                STANDARD_SNPRINTF_BEHAVIOR,
                nbuf.as_mut_ptr(),
                nbuf.len(),
                b"%.1ls\0".as_ptr(),
                loc_ja,
                args_ja.as_ptr() as *const u8,
            );
            assert_eq!(n, 0);
            let args_ja_n = [cp932_a.as_ptr() as u64];
            let n = __stdio_common_vswprintf(
                STANDARD_SNPRINTF_BEHAVIOR,
                wbuf.as_mut_ptr(),
                wbuf.len(),
                fmt_hs.as_ptr(),
                loc_ja,
                args_ja_n.as_ptr() as *const u8,
            );
            assert_eq!(n, 1);
            assert_eq!(wbuf[0], 0x3042);
            let bad_cp932: [u8; 3] = [0x81, 0x20, 0];
            let args_bad = [bad_cp932.as_ptr() as u64];
            crate::ucrt::errno::set(0);
            assert_eq!(
                __stdio_common_vswprintf(
                    STANDARD_SNPRINTF_BEHAVIOR,
                    wbuf.as_mut_ptr(),
                    wbuf.len(),
                    fmt_hs.as_ptr(),
                    loc_ja,
                    args_bad.as_ptr() as *const u8,
                ),
                -1
            );
            assert_eq!(crate::ucrt::errno::get(), crate::ucrt::errno::EILSEQ);
            crate::ucrt::locale::_free_locale(loc_ja);

            // Explicit UTF-8 locale handles multi-byte precision on wide-output %hs cleanly.
            let loc_u8 = crate::ucrt::locale::_create_locale(2 /* LC_CTYPE */, b"de-DE.utf8\0".as_ptr());
            assert!(!loc_u8.is_null());
            let fmt_prec_hs: Vec<u16> = "%.2hs\0".encode_utf16().collect();
            let utf8_src = "ää\0";
            let args_u8 = [utf8_src.as_ptr() as u64];
            let n = __stdio_common_vswprintf(
                STANDARD_SNPRINTF_BEHAVIOR,
                wbuf.as_mut_ptr(),
                wbuf.len(),
                fmt_prec_hs.as_ptr(),
                loc_u8,
                args_u8.as_ptr() as *const u8,
            );
            assert_eq!(n, 2);
            assert_eq!(&wbuf[..2], &[0x00E4, 0x00E4]);
            crate::ucrt::locale::_free_locale(loc_u8);

            // Precision-bounded cross-width reads must stop before touching a protected guard page
            // when the input buffer is not NUL-terminated.
            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            let mem = libc::mmap(
                std::ptr::null_mut(),
                page * 2,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            assert_ne!(mem, libc::MAP_FAILED);
            let guard = (mem as *mut u8).add(page);
            assert_eq!(libc::mprotect(guard as *mut libc::c_void, page, libc::PROT_NONE), 0);

            // 1. Non-NUL-terminated 1-char wide array immediately before guard page with "%.1ls".
            let w_edge = guard.sub(2) as *mut u16;
            w_edge.write_unaligned(b'A' as u16);
            let args_edge_w = [w_edge as u64];
            let n = __stdio_common_vsprintf(
                STANDARD_SNPRINTF_BEHAVIOR,
                nbuf.as_mut_ptr(),
                nbuf.len(),
                b"%.1ls\0".as_ptr(),
                std::ptr::null_mut(),
                args_edge_w.as_ptr() as *const u8,
            );
            assert_eq!(n, 1);
            assert_eq!(nbuf[0], b'A');

            // 2. Non-NUL-terminated 1-byte CP1252 array immediately before guard page with L"%.1hs".
            let loc_de2 = crate::ucrt::locale::_create_locale(2 /* LC_CTYPE */, b"de-DE\0".as_ptr());
            assert!(!loc_de2.is_null());
            let n_edge = guard.sub(1);
            *n_edge = 0xE4;
            let fmt_prec1_hs: Vec<u16> = "%.1hs\0".encode_utf16().collect();
            let args_edge_n = [n_edge as u64];
            let n = __stdio_common_vswprintf(
                STANDARD_SNPRINTF_BEHAVIOR,
                wbuf.as_mut_ptr(),
                wbuf.len(),
                fmt_prec1_hs.as_ptr(),
                loc_de2,
                args_edge_n.as_ptr() as *const u8,
            );
            assert_eq!(n, 1);
            assert_eq!(wbuf[0], 0x00E4);
            crate::ucrt::locale::_free_locale(loc_de2);

            // 3. Non-NUL-terminated 4-byte UTF-8 array ("ää") immediately before guard page with L"%.2hs".
            let loc_u8_2 = crate::ucrt::locale::_create_locale(2 /* LC_CTYPE */, b"de-DE.utf8\0".as_ptr());
            assert!(!loc_u8_2.is_null());
            let u8_edge = guard.sub(4);
            std::ptr::copy_nonoverlapping("ää".as_ptr(), u8_edge, 4);
            let args_edge_u8 = [u8_edge as u64];
            let n = __stdio_common_vswprintf(
                STANDARD_SNPRINTF_BEHAVIOR,
                wbuf.as_mut_ptr(),
                wbuf.len(),
                fmt_prec_hs.as_ptr(),
                loc_u8_2,
                args_edge_u8.as_ptr() as *const u8,
            );
            assert_eq!(n, 2);
            assert_eq!(&wbuf[..2], &[0x00E4, 0x00E4]);
            crate::ucrt::locale::_free_locale(loc_u8_2);

            // 4. Non-NUL-terminated 1-char wide array ('あ') immediately before guard page with CP932 "%.2ls".
            let loc_ja2 = crate::ucrt::locale::_create_locale(2 /* LC_CTYPE */, b"ja-JP\0".as_ptr());
            assert!(!loc_ja2.is_null());
            w_edge.write_unaligned(0x3042);
            let n = __stdio_common_vsprintf(
                STANDARD_SNPRINTF_BEHAVIOR,
                nbuf.as_mut_ptr(),
                nbuf.len(),
                b"%.2ls\0".as_ptr(),
                loc_ja2,
                args_edge_w.as_ptr() as *const u8,
            );
            assert_eq!(n, 2);
            assert_eq!(&nbuf[..2], &[0x82, 0xA0]);
            crate::ucrt::locale::_free_locale(loc_ja2);

            // 5. Precision 0 never dereferences the guard page pointer.
            let args_guard = [guard as u64];
            let fmt_prec0_hs: Vec<u16> = "%.0hs\0".encode_utf16().collect();
            assert_eq!(
                __stdio_common_vsprintf(
                    STANDARD_SNPRINTF_BEHAVIOR,
                    nbuf.as_mut_ptr(),
                    nbuf.len(),
                    b"%.0ls\0".as_ptr(),
                    std::ptr::null_mut(),
                    args_guard.as_ptr() as *const u8,
                ),
                0
            );
            assert_eq!(
                __stdio_common_vswprintf(
                    STANDARD_SNPRINTF_BEHAVIOR,
                    wbuf.as_mut_ptr(),
                    wbuf.len(),
                    fmt_prec0_hs.as_ptr(),
                    std::ptr::null_mut(),
                    args_guard.as_ptr() as *const u8,
                ),
                0
            );

            assert_eq!(libc::munmap(mem, page * 2), 0);

            // 6. Explicit _locale_t is preserved through wide stream encoding (__stdio_common_vfwprintf{,_s}).
            //    With global C locale and explicit de-DE (CP1252), L"€" encodes as 0x80 instead of EILSEQ.
            crate::ucrt::locale::setlocale(0 /* LC_ALL */, b"C\0".as_ptr());
            let dir = std::env::temp_dir().join(format!(
                "win32rt_vfwprintf_loc_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            ));
            let _ = std::fs::create_dir_all(&dir);
            crate::path::add_mount("V:\\", &dir);
            let fp = crate::ucrt::stdio::fopen(b"V:\\euro.txt\0".as_ptr(), b"wb\0".as_ptr());
            assert!(!fp.is_null());
            let loc_de_stream = crate::ucrt::locale::_create_locale(2 /* LC_CTYPE */, b"de-DE\0".as_ptr());
            assert!(!loc_de_stream.is_null());
            let fmt_euro: Vec<u16> = "€\0".encode_utf16().collect();
            let empty_va = [0u64; 1];
            assert_eq!(
                __stdio_common_vfwprintf(
                    0,
                    fp as *mut c_void,
                    fmt_euro.as_ptr(),
                    loc_de_stream,
                    empty_va.as_ptr() as *const u8,
                ),
                1
            );
            assert_eq!(
                __stdio_common_vfwprintf_s(
                    0,
                    fp as *mut c_void,
                    fmt_euro.as_ptr(),
                    loc_de_stream,
                    empty_va.as_ptr() as *const u8,
                ),
                1
            );
            // Global C locale (loc = null) still rejects U+20AC with EILSEQ.
            crate::ucrt::errno::set(0);
            assert_eq!(
                __stdio_common_vfwprintf(
                    0,
                    fp as *mut c_void,
                    fmt_euro.as_ptr(),
                    std::ptr::null_mut(),
                    empty_va.as_ptr() as *const u8,
                ),
                -1
            );
            assert_eq!(crate::ucrt::errno::get(), crate::ucrt::errno::EILSEQ);
            assert_eq!(crate::ucrt::stdio::fclose(fp), 0);
            crate::ucrt::locale::_free_locale(loc_de_stream);
            assert_eq!(std::fs::read(dir.join("euro.txt")).unwrap(), vec![0x80, 0x80]);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
