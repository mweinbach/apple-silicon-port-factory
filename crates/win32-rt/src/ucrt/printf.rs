//! printf engine (`__stdio_common_v*printf*`, msvcrt `_vsnprintf`, ...).
//!
//! Count all formatted units while retaining only the prefix a caller can store.
//! Windows semantics: `long` is 32 bit; `%I64`, `%I32`, `%I`, `%z`, `%t`,
//! `%j`, `%ll`, `%w` are supported; `%p` prints 16 uppercase hex digits;
//! `%n` starts disabled and can be enabled by `_set_printf_count_output`.
//!
//! Option bits (`_CRT_INTERNAL_PRINTF_*`):
//! 1 LEGACY_VSPRINTF_NULL_TERMINATION, 2 STANDARD_SNPRINTF_BEHAVIOR,
//! 4 LEGACY_WIDE_SPECIFIERS, 8 LEGACY_MSVCRT_COMPATIBILITY,
//! 0x10 LEGACY_THREE_DIGIT_EXPONENTS, 0x20 STANDARD_ROUNDING.

use crate::strings::strlen;
use crate::va::VaList;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

// Wine 12.0-rc2 dlls/msvcrt/{wcs,main}.c and printf.h, LGPL-2.1-or-later.
// Copyright 1999 Alexandre Julliard, 2000 Jon Griffiths and
// 2011 Piotr Caban for CodeWeavers. The UCRT starts with %n disabled.
static PRINTF_COUNT_OUTPUT: AtomicBool = AtomicBool::new(false);

pub unsafe extern "win64" fn _get_printf_count_output() -> i32 {
    i32::from(PRINTF_COUNT_OUTPUT.load(Ordering::Relaxed))
}

pub unsafe extern "win64" fn _set_printf_count_output(enable: i32) -> i32 {
    i32::from(PRINTF_COUNT_OUTPUT.swap(enable != 0, Ordering::Relaxed))
}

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
            Fmt::Narrow(p) => p.add(i).read_unaligned() as u32,
            Fmt::Wide(p) => std::ptr::read_unaligned(p.add(i)) as u32,
        }
    }
    fn wide(&self) -> bool {
        matches!(self, Fmt::Wide(_))
    }
    fn is_null(self) -> bool {
        match self {
            Fmt::Narrow(p) => p.is_null(),
            Fmt::Wide(p) => p.is_null(),
        }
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
    limit: usize,
    total: usize,
}

impl Out {
    // A null destination is a counting sink. Do not use limit as a Vec
    // capacity: unbounded sprintf and _TRUNCATE callers pass SIZE_MAX.
    fn new(wide: bool, limit: usize) -> Self {
        Self { wide, units: Vec::new(), limit, total: 0 }
    }

    fn advance(&mut self, n: usize) -> usize {
        self.total = self.total.saturating_add(n);
        if self.total > i32::MAX as usize {
            return 0;
        }
        n.min(self.limit - self.units.len())
    }

    fn push(&mut self, unit: u32) {
        if self.advance(1) != 0 {
            self.units.push(unit);
        }
    }

    fn push_str(&mut self, s: &str) {
        if self.wide && !s.is_ascii() {
            for unit in s.encode_utf16() {
                self.push(u32::from(unit));
            }
        } else {
            let n = self.advance(s.len());
            self.units.extend(s.bytes().take(n).map(u32::from));
        }
    }
    fn push_units(&mut self, u: &[u32]) {
        let n = self.advance(u.len());
        self.units.extend_from_slice(&u[..n]);
    }
    fn pad(&mut self, n: usize, c: u32) {
        let keep = self.advance(n);
        self.units.resize(self.units.len() + keep, c);
    }
}

fn pad_field(out: &mut Out, sp: &Spec, body: &[u32]) {
    pad_counted_field(out, sp, body, body.len());
}

// For a counting or clipped destination, the converted string may retain
// only a prefix. The complete length still determines alignment and %n.
fn pad_counted_field(out: &mut Out, sp: &Spec, prefix: &[u32], n: usize) {
    if sp.width > n && !sp.left {
        out.pad(sp.width - n, if sp.zero { '0' as u32 } else { ' ' as u32 });
    }
    let kept = out.advance(n);
    out.units.extend_from_slice(&prefix[..kept]);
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
    let digits = if sp.prec == Some(0) && mag == 0 { String::new() } else { digits };
    let precision_zeros = sp.prec.unwrap_or(0).saturating_sub(digits.len());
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
    if sp.alt {
        match conv {
            b'x' if mag != 0 => prefix.push_str("0x"),
            b'X' if mag != 0 => prefix.push_str("0X"),
            b'o' if precision_zeros == 0 && !digits.starts_with('0') => prefix.push('0'),
            _ => {}
        }
    }
    // Write precision and field padding directly, avoiding a string insertion
    // per leading zero on large guest-supplied precisions.
    let pad = sp.width.saturating_sub(prefix.len() + precision_zeros + digits.len());
    let zero_pad = sp.zero && !sp.left && sp.prec.is_none();
    if !sp.left && !zero_pad {
        out.pad(pad, b' ' as u32);
    }
    out.push_str(&prefix);
    out.pad(if zero_pad { pad } else { precision_zeros }, b'0' as u32);
    out.push_str(&digits);
    if sp.left {
        out.pad(pad, b' ' as u32);
    }
}

// Binary64 values are integer multiples of 2^-1074. Beyond this many
// decimal places the exact fraction only has zeroes left. Rust's formatter
// rejects a dynamic precision above u16::MAX, while the CRT takes an int.
const EXACT_DECIMALS: usize = 1074;

// The CRT rounds ties away from zero unless STANDARD_ROUNDING is set.
// Rust already returns the nearest even result. For an exact halfway
// value with an even lower neighbor the last digit alone needs adjusting.
// Factor v = odd * 2^power, then examine v * 10^places without rounding.
// A halfway value has one denominator bit left and no factors of five
// in the denominator. Powers of five are all 1 mod 4, so odd mod 4 gives
// the parity of the integer below that half.
fn round_decimal_tie(text: &mut String, v: f64, places: i32) {
    if v == 0.0 {
        return;
    }
    let bits = v.to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i32;
    let significand = (bits & ((1u64 << 52) - 1)) | (u64::from(exponent != 0) << 52);
    let shift = significand.trailing_zeros();
    let odd = significand >> shift;
    let power = exponent.max(1) - 1023 - 52 + shift as i32;
    if power + places != -1 || odd % 4 != 1 {
        return;
    }
    if places < 0 && !5u64.checked_pow(places.unsigned_abs()).is_some_and(|p| odd % p == 0) {
        return;
    }
    let digit = text.pop().unwrap();
    debug_assert!(matches!(digit, '0' | '2' | '4' | '6' | '8'));
    text.push(char::from(digit as u8 + 1));
}

fn fixed_string(v: f64, precision: usize, round_away: bool) -> String {
    let exact = precision.min(EXACT_DECIMALS);
    let mut s = format!("{:.*}", exact, v);
    if round_away {
        round_decimal_tie(&mut s, v, exact as i32);
    }
    s.extend(std::iter::repeat_n('0', precision - exact));
    s
}

/// C-style exponent formatting of `v` (finite, non-negative) with `prec`
/// fraction digits: `d.dddde+XX`.
fn exp_string(v: f64, prec: usize, upper: bool, three: bool, round_away: bool) -> String {
    let exact = prec.min(EXACT_DECIMALS);
    let s = format!("{:.*e}", exact, v);
    let (m, e) = s.split_once('e').unwrap();
    let e: i32 = e.parse().unwrap();
    let mind = if three { 3 } else { 2 };
    let es = format!("{}{:0width$}", if e < 0 { '-' } else { '+' }, e.unsigned_abs(), width = mind);
    let mut result = m.to_owned();
    if round_away {
        round_decimal_tie(&mut result, v, exact as i32 - e);
    }
    result.extend(std::iter::repeat_n('0', prec - exact));
    result.push(if upper { 'E' } else { 'e' });
    result.push_str(&es);
    result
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

// Wine 12.0-rc2 dlls/msvcrt/printf.h, pf_output_special_fp, Copyright
// 2011 Piotr Caban for CodeWeavers, LGPL-2.1-or-later. The legacy CRT
// applies precision to the letters after "1." as if they were digits,
// even incrementing the last retained character on truncation.
fn legacy_nonfinite(v: f64, sp: &Spec, conv: u8, opts: u64) -> String {
    let label = if v.is_infinite() {
        "#INF"
    } else if v.is_sign_negative() {
        "#IND"
    } else {
        "#QNAN"
    };
    let precision = match conv.to_ascii_lowercase() {
        b'g' => {
            let p = sp.prec.and_then(|p| p.checked_sub(1)).unwrap_or(label.len());
            if sp.alt { p } else { p.min(label.len()) }
        }
        b'a' => sp.prec.unwrap_or(13),
        _ => sp.prec.unwrap_or(6),
    };
    let mut body = match conv {
        b'a' => String::from("0x1"),
        b'A' => String::from("0X1"),
        _ => String::from("1"),
    };
    if precision != 0 {
        body.push('.');
        if precision < label.len() {
            body.push_str(&label[..precision - 1]);
            body.push(char::from(label.as_bytes()[precision - 1] + 1));
        } else {
            body.push_str(label);
            body.extend(std::iter::repeat_n('0', precision - label.len()));
        }
    }
    match conv {
        b'a' => body.push_str("p+0"),
        b'A' => body.push_str("P+0"),
        b'e' | b'E' => {
            body.push(char::from(conv));
            body.push_str(if opts & LEGACY_THREE_DIGIT_EXPONENTS != 0 { "+000" } else { "+00" });
        }
        _ => {}
    }
    body
}

unsafe fn fmt_float(
    out: &mut Out, sp: &Spec, v: f64, conv: u8, opts: u64, loc: *mut c_void, caller: Caller<'_>,
) {
    let upper = conv.is_ascii_uppercase();
    let neg = v.is_sign_negative();
    let a = v.abs();
    let legacy = opts & LEGACY_MSVCRT_COMPATIBILITY != 0;
    // Exact binary64 mantissas need at most 1075 significant decimal
    // places. Count any further zeros separately, before the exponent.
    // An ordinary %g strips them, and modern infinities ignore precision.
    let mut spec = *sp;
    let mut extra_zeros = 0;
    if let Some(p) = spec.prec {
        let kept = p.min(EXACT_DECIMALS + 1);
        if (v.is_finite() || legacy) && (conv.to_ascii_lowercase() != b'g' || spec.alt) {
            extra_zeros = p - kept;
        }
        spec.prec = Some(kept);
    }
    let sp = &spec;
    let mut body;
    if !v.is_finite() && legacy {
        body = legacy_nonfinite(v, sp, conv, opts);
    } else if v.is_nan() {
        body = if neg { "nan(ind)".to_string() } else { "nan".to_string() };
        if upper {
            body = body.to_uppercase();
        }
    } else if v.is_infinite() {
        body = if upper { "INF".into() } else { "inf".into() };
    } else {
        let three = opts & LEGACY_THREE_DIGIT_EXPONENTS != 0;
        let round_away = caller != Caller::Win32 && opts & STANDARD_ROUNDING == 0;
        let p = sp.prec.unwrap_or(6);
        body = match conv.to_ascii_lowercase() {
            b'f' => fixed_string(a, p, round_away),
            b'e' => exp_string(a, p, upper, three, round_away),
            b'a' => hex_float(a, sp.prec, upper, sp.alt, opts & STANDARD_ROUNDING != 0),
            _ => {
                // %g
                let p = if sp.alt { p.max(1) } else { p.clamp(1, EXACT_DECIMALS + 1) };
                let x = if a == 0.0 {
                    0
                } else {
                    let s = format!("{:.*e}", (p - 1).min(EXACT_DECIMALS), a);
                    s.split_once('e').unwrap().1.parse::<i32>().unwrap()
                };
                let mut s = if (x as i64) < p as i64 && x >= -4 {
                    fixed_string(a, (p as i64 - 1 - x as i64) as usize, round_away)
                } else {
                    exp_string(a, p - 1, upper, three, round_away)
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
    let sign = if neg {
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
    let (mantissa, exponent) = match rest.rfind(['e', 'E', 'p', 'P']) {
        Some(i) if extra_zeros != 0 => rest.split_at(i),
        _ => (rest, ""),
    };
    let mantissa = localize(mantissa);
    let total = sign.len() + pfx.len() + mantissa.len() + extra_zeros + exponent.len();
    let field = sp.width.saturating_sub(total);
    let zero = sp.zero && !sp.left && (v.is_finite() || legacy);
    if !sp.left && !zero {
        out.pad(field, b' ' as u32);
    }
    out.push_str(sign);
    out.push_str(pfx);
    if zero {
        out.pad(field, b'0' as u32);
    }
    out.push_units(&mantissa);
    out.pad(extra_zeros, b'0' as u32);
    out.push_str(exponent);
    if sp.left {
        out.pad(field, b' ' as u32);
    }
}

/// The Win32 formatting helpers share the CRT grammar but must never
/// inherit the CRT's permission to write through %n or call its handlers.
pub unsafe fn format(fmt: Fmt, out_wide: bool, opts: u64, args: &mut VaList) -> Option<Vec<u32>> {
    format_pass::<false>(
        fmt, Out::new(out_wide, usize::MAX), opts, std::ptr::null_mut(), args, None, Caller::Win32,
    )
    .map(|out| out.units)
}

// Wine 12.0-rc2 dlls/msvcrt/errno.c, Copyright 2000 Jon Griffiths,
// LGPL-2.1-or-later. Thread-local handlers start with the UCRT, and
// missing handlers have version-dependent behavior. Let legacy DLLs
// perform their own invalid-parameter dispatch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum LegacyFormatError {
    InvalidParameter,
    Conversion,
}

#[derive(Clone, Copy, PartialEq)]
enum Caller<'a> {
    Win32,
    Legacy { msvcrt: bool, error: &'a std::cell::Cell<LegacyFormatError> },
    Ucrt,
}

impl Caller<'_> {
    fn legacy(self) -> bool {
        matches!(self, Self::Legacy { .. })
    }

    fn c99_lengths(self) -> bool {
        !matches!(self, Self::Legacy { msvcrt: false, .. })
    }

    fn invalid(self, reason: &str) {
        if self != Self::Win32 {
            super::errno::set(super::errno::EINVAL);
        }
        if self == Self::Ucrt {
            super::runtime::invalid_parameter(reason);
        } else if let Self::Legacy { error, .. } = self {
            error.set(LegacyFormatError::InvalidParameter);
        }
    }

    fn count_enabled(self) -> bool {
        self != Self::Win32 && PRINTF_COUNT_OUTPUT.load(Ordering::Relaxed)
    }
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
    Count(usize),
    String { wide: bool, counted: bool },
}

#[derive(Default)]
struct PrintfSlots {
    indexed: Vec<Option<PrintfType>>,
    // Opt in only for checked, non-positional diagnostic calls.
    capture: Option<Vec<PrintfType>>,
    sequential: bool,
    overflow: bool,
}

impl PrintfSlots {
    fn record(&mut self, index: Option<usize>, ty: PrintfType) -> Option<()> {
        if let Some(types) = &mut self.capture {
            if index.is_some() || types.len() == ARG_MAX {
                return None;
            }
            types.push(ty);
            return Some(());
        }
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

/// Snapshot the format, Win64 slots and string arguments before formatting
/// a bounded diagnostic. Use the same grammar for both passes, so `*` and
/// length modifiers cannot desynchronize pointer validation. No %n or %Z.
pub(crate) unsafe fn diagnostic_record(
    slots: *const u64, count: usize, limit: usize,
) -> Option<Vec<u8>> {
    use crate::kernel32::guest;
    let slot = |i: usize| {
        if i >= count {
            return None;
        }
        guest::read(slots.wrapping_add(i).cast()).ok().map(u64::from_le_bytes)
    };
    let mut format = guest::ansi(slot(0)? as *const u8, 4096).ok()?;
    format.push(0);
    let fmt = Fmt::Narrow(format.as_ptr());
    let opts = LEGACY_MSVCRT_COMPATIBILITY | LEGACY_THREE_DIGIT_EXPONENTS;
    let mut types = PrintfSlots { capture: Some(Vec::new()), ..Default::default() };
    let mut unread = VaList::new(std::ptr::null());
    format_pass::<true>(
        fmt, Out::new(false, 0), opts, std::ptr::null_mut(), &mut unread,
        Some(&mut types), Caller::Win32,
    )?;

    let mut strings = Vec::new();
    let mut args = Vec::new();
    for (i, ty) in types.capture?.into_iter().enumerate() {
        let mut value = slot(i + 1)?;
        if let PrintfType::String { wide, counted } = ty {
            if counted {
                return None;
            }
            if value != 0 {
                let mut bytes = if wide {
                    guest::wide(value as *const u16, 4096).ok()?.into_iter()
                        .flat_map(u16::to_le_bytes).collect()
                } else {
                    guest::ansi(value as *const u8, 4096).ok()?
                };
                bytes.extend_from_slice(&[0, 0]);
                value = bytes.as_ptr() as u64;
                strings.push(bytes);
            }
        }
        args.push(value);
    }
    let mut va = VaList::new(args.as_ptr().cast());
    let out = format_pass::<true>(
        fmt, Out::new(false, limit), opts, std::ptr::null_mut(), &mut va, None, Caller::Win32,
    )?;
    Some(units_to_bytes(&out.units))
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

unsafe fn printf_slots(fmt: Fmt, opts: u64, caller: Caller<'_>) -> Result<PrintfSlots, i32> {
    if fmt.is_null() {
        return Err(super::errno::EINVAL);
    }
    let mut slots = PrintfSlots::default();
    let mut unread = VaList::new(std::ptr::null());
    let checked = format_pass::<true>(
        fmt, Out::new(fmt.wide(), 0), opts, std::ptr::null_mut(), &mut unread, Some(&mut slots), caller,
    );
    if slots.overflow {
        Err(super::errno::ERANGE)
    } else if checked.is_none() || slots.indexed.iter().any(Option::is_none) {
        Err(super::errno::EINVAL)
    } else {
        Ok(slots)
    }
}

pub(crate) unsafe fn format_indexed(fmt: Fmt, opts: u64, loc: *mut c_void, va: *const u8) -> Option<Vec<u32>> {
    format_indexed_for(fmt, opts, loc, va, Caller::Ucrt, usize::MAX).map(|out| out.units)
}

unsafe fn format_indexed_for(
    fmt: Fmt, opts: u64, loc: *mut c_void, va: *const u8, caller: Caller<'_>, limit: usize,
) -> Option<Out> {
    match printf_slots(fmt, opts, caller) {
        Ok(s) if !va.is_null() || (!s.sequential && s.indexed.is_empty()) => {}
        Err(super::errno::ERANGE) if caller.legacy() => {
            super::errno::set(super::errno::ERANGE);
            return None;
        }
        _ => {
            caller.invalid("printf: invalid positional arguments");
            return None;
        }
    }
    let mut args = VaList::new(va);
    format_pass::<true>(fmt, Out::new(fmt.wide(), limit), opts, loc, &mut args, None, caller)
}

/// Legacy DLLs dispatch invalid parameters themselves. The error kind
/// distinguishes them from conversion failures that can also set EINVAL,
/// for example a counted wide string of odd byte length.
///
/// Return the retained prefix and full length separately. Legacy sizing
/// calls can pass zero and still receive the count for every conversion.
pub(crate) unsafe fn format_legacy_bounded(
    fmt: Fmt, opts: u64, loc: *mut c_void, va: *const u8, indexed: bool, secure: bool,
    msvcrt: bool, limit: usize,
) -> Result<(Vec<u32>, usize), LegacyFormatError> {
    let error = std::cell::Cell::new(LegacyFormatError::Conversion);
    let caller = Caller::Legacy { msvcrt, error: &error };
    if indexed {
        return format_indexed_for(fmt, opts, loc, va, caller, limit)
            .map(|out| (out.units, out.total))
            .ok_or_else(|| error.get());
    }
    if secure && !valid_secure_format(opts, fmt, caller) {
        return Err(error.get());
    }
    if fmt.is_null() {
        caller.invalid("printf: format is NULL");
        return Err(error.get());
    }
    let mut args = VaList::new(va);
    format_pass::<false>(fmt, Out::new(fmt.wide(), limit), opts, loc, &mut args, None, caller)
        .map(|out| (out.units, out.total))
        .ok_or_else(|| error.get())
}

unsafe fn fmt_wide_indexed(opts: u64, fmt: *const u16, loc: *mut c_void, va: *const u8) -> Option<Vec<u16>> {
    format_indexed(Fmt::Wide(fmt), opts, loc, va)
        .map(|units| units.into_iter().map(|unit| unit as u16).collect())
}

unsafe fn format_ucrt(
    fmt: Fmt,
    opts: u64,
    loc: *mut c_void,
    va: *const u8,
    indexed: bool,
    limit: usize,
) -> Option<Out> {
    if indexed {
        return format_indexed_for(fmt, opts, loc, va, Caller::Ucrt, limit);
    }
    if fmt.is_null() {
        Caller::Ucrt.invalid("printf: format is NULL");
        return None;
    }
    let mut args = VaList::new(va);
    format_pass::<false>(fmt, Out::new(fmt.wide(), limit), opts, loc, &mut args, None, Caller::Ucrt)
}

unsafe fn format_pass<const INDEXED: bool>(
    fmt: Fmt,
    mut out: Out,
    opts: u64,
    loc: *mut c_void,
    args: &mut VaList,
    mut checking: Option<&mut PrintfSlots>,
    caller: Caller<'_>,
) -> Option<Out> {
    let invalid = |reason: &str| caller.invalid(reason);
    let range_error = |checking: Option<&mut PrintfSlots>| {
        if let Some(slots) = checking {
            slots.overflow = true;
        } else {
            super::errno::set(super::errno::ERANGE);
        }
    };
    let fw = fmt.wide();
    // In wide functions, does plain %s/%c mean wide? (legacy MS behaviour)
    let wide_default = fw && opts & LEGACY_WIDE_SPECIFIERS != 0;
    let mut i = 0usize;
    loop {
        if out.total > i32::MAX as usize {
            range_error(checking.as_deref_mut());
            return None;
        }
        let c = fmt.at(i);
        if c == 0 {
            break;
        }
        if c != '%' as u32 {
            if checking.is_none() {
                out.push(c);
            }
            i += 1;
            continue;
        }
        i += 1;
        if INDEXED && fmt.at(i) == '%' as u32 {
            if checking.is_none() {
                out.push('%' as u32);
            }
            i += 1;
            continue;
        }
        let index = if INDEXED { fmt.index(&mut i).ok()? } else { None };
        let mut sp = Spec::default();
        // Flags
        loop {
            let unit = fmt.at(i);
            if unit > 0x7f {
                break;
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
            if args.as_ptr().is_null() {
                invalid("printf: missing width or precision argument");
                return None;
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
            if w == i32::MIN {
                range_error(checking);
                return None;
            }
            sp.width = w.unsigned_abs() as usize;
            // Wine dlls/msvcrt/printf.h. Digits after '*' replace the
            // dynamic width in UCRT and append to it in older CRTs.
            if !caller.legacy() && matches!(fmt.at(i), 48..=57) {
                sp.width = 0;
            }
        }
        while let Some(d @ 0..=9) = fmt.at(i).checked_sub(u32::from(b'0')) {
            sp.width = sp.width * 10 + d as usize;
            // Stop at the CRT int limit before another digit can
            // overflow the accumulator, even for sequential formats.
            if sp.width > i32::MAX as usize {
                range_error(checking);
                return None;
            }
            i += 1;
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
                    if p > i32::MAX as usize {
                        range_error(checking);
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
        let mut forced_wide = false;
        let integer_verb = |c: u32| c < 128 && b"diouxX".contains(&(c as u8));
        loop {
            let unit = fmt.at(i);
            if unit > 0x7f {
                break;
            }
            match unit as u8 {
                b'h' => {
                    if !caller.legacy() && fmt.at(i + 1) == 'h' as u32 {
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
                b'w' => forced_wide = true,
                b'L' if caller.legacy() => {}
                b'F' | b'N' if caller.legacy() => {}
                b'L' | b'q' if !caller.legacy() => size = 8,
                b'j' if caller.c99_lengths() => size = 8,
                b'z' | b't' if !caller.legacy()
                    || (caller.c99_lengths() && integer_verb(fmt.at(i + 1))) => size = 8,
                b'I' => {
                    if fmt.at(i + 1) == '6' as u32 && fmt.at(i + 2) == '4' as u32 {
                        size = 8;
                        i += 2;
                    } else if fmt.at(i + 1) == '3' as u32 && fmt.at(i + 2) == '2' as u32 {
                        size = 4;
                        i += 2;
                    } else if !caller.legacy() || integer_verb(fmt.at(i + 1)) {
                        size = 8;
                    } else {
                        break;
                    }
                }
                b'T' if !caller.legacy() => wide_arg = Some(fw),
                _ => break,
            }
            i += 1;
        }
        let conv = fmt.at(i);
        i += 1;
        let conv8 = if conv < 0x80 { conv as u8 } else { 0 };
        if forced_wide {
            wide_arg = Some(true);
        } else if caller.legacy() && conv8 == b'Z' && wide_arg.is_none() {
            wide_arg = Some(false);
        }
        if let Some(types) = checking.as_deref_mut() {
            let ty = match conv8 {
                b'd' | b'i' | b'u' | b'o' | b'x' | b'X' if size == 8 => PrintfType::Int64,
                b'd' | b'i' | b'u' | b'o' | b'x' | b'X' | b'c' | b'C' => PrintfType::Int,
                b'e' | b'E' | b'f' | b'F' | b'g' | b'G' | b'a' | b'A' => PrintfType::Double,
                b'p' => PrintfType::Pointer,
                b'n' if caller.count_enabled() => PrintfType::Count(size),
                b's' | b'S' | b'Z' => PrintfType::String {
                    wide: wide_arg.unwrap_or(if conv8 == b's' { wide_default } else { !wide_default }),
                    counted: conv8 == b'Z',
                },
                _ => return None,
            };
            types.record(index, ty)?;
            continue;
        }
        // Plain CRT formats keep an unrecognized conversion character
        // without fetching a value. Secure and positional formats have
        // already rejected it in the type pass. A trailing '%' ends input.
        if caller != Caller::Win32 && !INDEXED && !b"%diuoxXpcCsSZneEfFgGaA".contains(&conv8) {
            if conv == 0 {
                break;
            }
            out.push(conv);
            continue;
        }
        if conv8 != b'%' && args.as_ptr().is_null() {
            invalid("printf: missing argument list");
            return None;
        }
        let mut selected;
        let args = if let Some(n) = index {
            selected = VaList::new(args.as_ptr().add(n * 8));
            &mut selected
        } else {
            &mut *args
        };
        match conv8 {
            b'%' => out.push('%' as u32),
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
                let mut s = if sp.alt && v != 0 { format!("0X{v:016X}") } else { format!("{v:016X}") };
                if let Some(precision) = sp.prec {
                    s.truncate(precision);
                }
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
                                if caller != Caller::Win32 {
                                    continue;
                                }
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
                            if caller != Caller::Win32 {
                                continue;
                            }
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
                let (text, length) = if conv8 == b'Z' && p != 0 {
                    // ANSI_STRING/UNICODE_STRING, byte length at +0 and
                    // an unaligned 64-bit buffer pointer at +8.
                    let bytes = (p as *const u16).read_unaligned() as usize;
                    if is_wide && bytes % 2 != 0 {
                        super::errno::set(super::errno::EINVAL);
                        return None;
                    }
                    let text = (p as *const u8).add(8).cast::<usize>().read_unaligned();
                    (text, Some(if is_wide { bytes / 2 } else { bytes }))
                } else {
                    (p, None)
                };
                let mut body = Out::new(out.wide, out.limit - out.units.len());
                if text == 0 {
                    body.push_str(&"(null)"[..sp.prec.unwrap_or(6).min(6)]);
                } else {
                    let converted = if is_wide {
                        append_wide_text(&mut body, text as *const u16, length, cp, sp.prec)
                    } else {
                        append_narrow_text(&mut body, text as *const u8, length, cp, sp.prec)
                    };
                    if converted.is_err() {
                        super::errno::set(super::errno::EILSEQ);
                        return None;
                    }
                }
                pad_counted_field(&mut out, &sp, &body.units, body.total);
            }
            b'e' | b'E' | b'f' | b'F' | b'g' | b'G' | b'a' | b'A' => {
                let v = args.next_f64();
                fmt_float(&mut out, &sp, v, conv8, opts, loc, caller);
            }
            b'n' => {
                if !caller.count_enabled() {
                    invalid("printf: %n disabled");
                    return None;
                }
                let dst = args.next_ptr::<u8>();
                if dst.is_null() {
                    invalid("printf: null %n output");
                    return None;
                }
                // Microsoft Learn, printf size prefixes. The unit is a
                // byte for narrow output or a UTF-16 code unit for wide output.
                let count = out.total;
                match size {
                    1 => dst.write_unaligned(count as u8),
                    2 => dst.cast::<u16>().write_unaligned(count as u16),
                    4 => dst.cast::<u32>().write_unaligned(count as u32),
                    _ => dst.cast::<u64>().write_unaligned(count as u64),
                }
            }
            _ => {
                log::warn!("printf: unsupported conversion {:?}", char::from_u32(conv));
                invalid("printf: bad format");
                return None;
            }
        }
    }
    Some(out)
}

// Counted %Z inputs may include NULs and need not have a terminator.
// For ordinary strings, stop on NUL or when the precision is satisfied.
// Count converted units even after filling the destination so late
// encoding failures and the final alignment remain observable.
unsafe fn append_wide_text(
    out: &mut Out, p: *const u16, length: Option<usize>, cp: u32, precision: Option<usize>,
) -> Result<(), ()> {
    let input = length.unwrap_or(usize::MAX);
    let limit = precision.unwrap_or(usize::MAX);
    let mut pos = 0;
    while pos < input && out.total < limit && out.total <= i32::MAX as usize {
        let unit = p.add(pos).read_unaligned();
        if unit == 0 && length.is_none() {
            break;
        }
        pos += 1;
        if out.wide || (cp == 0 && unit <= 255) || (cp == 65001 && unit < 128) {
            out.push(unit as u32);
            continue;
        }
        let bytes = if (0xd800..=0xdbff).contains(&unit) && pos < input {
            let low = p.add(pos).read_unaligned();
            if (0xdc00..=0xdfff).contains(&low) {
                pos += 1;
                super::convert::wc_encode_slice_cp(cp, &[unit, low])?
            } else {
                super::convert::wc_encode_cp(cp, unit)?
            }
        } else {
            super::convert::wc_encode_cp(cp, unit)?
        };
        if bytes.len() > limit - out.total {
            break;
        }
        for b in bytes {
            out.push(u32::from(b));
        }
    }
    Ok(())
}

unsafe fn append_narrow_text(
    out: &mut Out, p: *const u8, length: Option<usize>, cp: u32, precision: Option<usize>,
) -> Result<(), ()> {
    let limit = precision.unwrap_or(usize::MAX);
    if !out.wide || cp == 0 {
        let length = match (length, precision) {
            (Some(count), _) => count.min(limit),
            (None, Some(max)) => (0..max).take_while(|&i| p.add(i).read_unaligned() != 0).count(),
            (None, None) => strlen(p),
        };
        let kept = out.advance(length);
        let bytes = std::slice::from_raw_parts(p, kept);
        out.units.extend(bytes.iter().copied().map(u32::from));
        return Ok(());
    }

    let input = length.unwrap_or(usize::MAX);
    let mut pos = 0;
    while pos < input && out.total < limit && out.total <= i32::MAX as usize {
        let first = p.add(pos).read_unaligned();
        if first == 0 && length.is_none() {
            break;
        }
        if first.is_ascii() && cp == 65001 {
            out.push(u32::from(first));
            pos += 1;
            continue;
        }
        let mut seq = [first, 0, 0, 0];
        let mut len = 1;
        let units = loop {
            if let Some((units, used)) = super::convert::mb_decode_cp(cp, &seq[..len])? {
                pos += used;
                break units;
            }
            if len == seq.len() || len == input - pos {
                return Err(());
            }
            let next = p.add(pos + len).read_unaligned();
            if next == 0 && length.is_none() {
                return Err(());
            }
            seq[len] = next;
            len += 1;
        };
        if units.len() > limit - out.total {
            break;
        }
        for unit in units {
            out.push(u32::from(unit));
        }
    }
    Ok(())
}

/// Narrow output as bytes.
pub fn units_to_bytes(u: &[u32]) -> Vec<u8> {
    u.iter().map(|&c| c as u8).collect()
}

// ---------------------------------------------------------------------------
// Buffer variants
// ---------------------------------------------------------------------------

/// Copy a counted prefix without assuming guest alignment. Retain up to
/// min(total, count) units for legacy output without a terminator.
pub(crate) unsafe fn store_counted<T: Copy + From<u8>>(
    res: &[T], n: usize, buf: *mut T, count: usize, opts: u64,
) -> i32 {
    if n > i32::MAX as usize {
        super::errno::set(super::errno::ERANGE);
        return -1;
    }
    let zero: T = T::from(0u8);
    if buf.is_null() {
        return if count == 0 { n as i32 } else { -1 };
    }
    if res.len() < n.min(count) {
        super::errno::set(super::errno::ERANGE);
        return -1;
    }
    if n < count {
        std::ptr::copy_nonoverlapping(res.as_ptr() as *const u8, buf as *mut u8, n * std::mem::size_of::<T>());
        std::ptr::write_unaligned(buf.add(n), zero);
        return n as i32;
    }
    // Truncation (n >= count).
    std::ptr::copy_nonoverlapping(res.as_ptr() as *const u8, buf as *mut u8, count * std::mem::size_of::<T>());
    // Wine dlls/msvcrt/wcs.c, __stdio_common_vsprintf. The legacy
    // termination policy takes precedence if both option bits are set.
    if opts & LEGACY_VSPRINTF_NULL_TERMINATION != 0 {
        return if n == count { n as i32 } else { -1 };
    }
    if opts & STANDARD_SNPRINTF_BEHAVIOR != 0 {
        if count > 0 {
            std::ptr::write_unaligned(buf.add(count - 1), zero);
        }
        return n as i32;
    }
    if count > 0 {
        std::ptr::write_unaligned(buf.add(count - 1), zero);
        return -2;
    }
    -1
}

unsafe fn fmt_narrow(opts: u64, fmt: *const u8, loc: *mut c_void, va: *const u8) -> Option<Vec<u8>> {
    format_ucrt(Fmt::Narrow(fmt), opts, loc, va, false, usize::MAX)
        .map(|out| units_to_bytes(&out.units))
}

unsafe fn fmt_wide(opts: u64, fmt: *const u16, loc: *mut c_void, va: *const u8) -> Option<Vec<u16>> {
    format_ucrt(Fmt::Wide(fmt), opts, loc, va, false, usize::MAX)
        .map(|out| out.units.into_iter().map(|c| c as u16).collect())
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

unsafe fn buffer_output<T: Copy + From<u8>>(
    opts: u64, buf: *mut T, count: usize, render: impl FnOnce(usize) -> Option<Out>,
    convert: fn(u32) -> T,
) -> i32 {
    let limit = if buf.is_null() { 0 } else { count };
    let Some(out) = render(limit) else {
        return -1;
    };
    let prefix: Vec<_> = out.units.into_iter().map(convert).collect();
    store_counted(&prefix, out.total, buf, count, opts)
}

pub unsafe extern "win64" fn __stdio_common_vsprintf(
    opts: u64,
    buf: *mut u8,
    count: usize,
    fmt: *const u8,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    buffer_output(opts, buf, count, |limit| {
        format_ucrt(Fmt::Narrow(fmt), opts, loc, va, false, limit)
    }, |c| c as u8)
}

// The positional family validates the entire argument map before fetching
// the first Win64 slot. Keep the UCRT option bits for sizing and clipping.
pub unsafe extern "win64" fn __stdio_common_vsprintf_p(
    opts: u64,
    buf: *mut u8,
    count: usize,
    fmt: *const u8,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    buffer_output(opts, buf, count, |limit| {
        format_ucrt(Fmt::Narrow(fmt), opts, loc, va, true, limit)
    }, |c| c as u8)
}

pub unsafe extern "win64" fn __stdio_common_vswprintf_p(
    opts: u64,
    buf: *mut u16,
    count: usize,
    fmt: *const u16,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    buffer_output(opts, buf, count, |limit| {
        format_ucrt(Fmt::Wide(fmt), opts, loc, va, true, limit)
    }, |c| c as u16)
}

pub unsafe extern "win64" fn __stdio_common_vswprintf(
    opts: u64,
    buf: *mut u16,
    count: usize,
    fmt: *const u16,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    buffer_output(opts, buf, count, |limit| {
        format_ucrt(Fmt::Wide(fmt), opts, loc, va, false, limit)
    }, |c| c as u16)
}

const TRUNCATE: usize = usize::MAX;

// Microsoft Learn, vsprintf_s and _vsnprintf_s. Validate the destination
// before reading any argument, particularly an enabled count conversion.
// A caller-specified cap permits truncation without a range error.
unsafe fn secure_buffer<T: Copy + From<u8>>(
    opts: u64,
    fmt: Fmt,
    buf: *mut T,
    size: usize,
    count: Option<usize>,
    render: impl FnOnce(usize) -> Option<Out>,
    convert: fn(u32) -> T,
) -> i32 {
    if fmt.is_null() {
        Caller::Ucrt.invalid("sprintf_s: null format");
        return -1;
    }
    if buf.is_null() && size == 0 && count == Some(0) {
        return 0;
    }
    if buf.is_null() || size == 0 {
        Caller::Ucrt.invalid("sprintf_s: invalid buffer");
        return -1;
    }
    if !valid_secure_format(opts, fmt, Caller::Ucrt) {
        buf.write_unaligned(T::from(0));
        return -1;
    }
    let limit = (size - 1).min(count.unwrap_or(usize::MAX));
    let Some(out) = render(limit) else {
        buf.write_unaligned(T::from(0));
        return -1;
    };
    let written = out.units.len();
    let truncated = written != out.total;
    if truncated && !count.is_some_and(|n| n == TRUNCATE || n < size) {
        buf.write_unaligned(T::from(0));
        super::errno::set(super::errno::ERANGE);
        super::runtime::invalid_parameter("sprintf_s: buffer too small");
        return -1;
    }
    for (i, unit) in out.units.into_iter().enumerate() {
        buf.add(i).write_unaligned(convert(unit));
    }
    buf.add(written).write_unaligned(T::from(0));
    if truncated { -1 } else { written as i32 }
}

pub unsafe extern "win64" fn __stdio_common_vsprintf_s(
    opts: u64,
    buf: *mut u8,
    size: usize,
    fmt: *const u8,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    let fmt = Fmt::Narrow(fmt);
    secure_buffer(opts, fmt, buf, size, None, |limit| {
        format_ucrt(fmt, opts, loc, va, false, limit)
    }, |c| c as u8)
}

pub unsafe extern "win64" fn __stdio_common_vswprintf_s(
    opts: u64,
    buf: *mut u16,
    size: usize,
    fmt: *const u16,
    loc: *mut c_void,
    va: *const u8,
) -> i32 {
    let fmt = Fmt::Wide(fmt);
    secure_buffer(opts, fmt, buf, size, None, |limit| {
        format_ucrt(fmt, opts, loc, va, false, limit)
    }, |c| c as u16)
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
    let fmt = Fmt::Narrow(fmt);
    secure_buffer(opts, fmt, buf, size, Some(count), |limit| {
        format_ucrt(fmt, opts, loc, va, false, limit)
    }, |c| c as u8)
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
    let fmt = Fmt::Wide(fmt);
    secure_buffer(opts, fmt, buf, size, Some(count), |limit| {
        format_ucrt(fmt, opts, loc, va, false, limit)
    }, |c| c as u16)
}

// Wine 12.0-rc2 dlls/msvcrt/console.c, Copyright 2000 Jon Griffiths,
// LGPL-2.1-or-later. Conio addresses the console independently of stdout.
// Count the original formatted units, including embedded NULs, and report
// a failed or incomplete console write even if formatting succeeded.
unsafe fn console_output<T>(result: Option<Vec<T>>, write: unsafe fn(&[T]) -> bool) -> i32 {
    let Some(units) = result else {
        return -1;
    };
    let Ok(count) = i32::try_from(units.len()) else {
        super::errno::set(super::errno::ERANGE);
        return -1;
    };
    if units.is_empty() || write(&units) { count } else { -1 }
}

pub unsafe extern "win64" fn __conio_common_vcprintf(
    opts: u64, fmt: *const u8, loc: *mut c_void, va: *const u8,
) -> i32 {
    console_output(fmt_narrow(opts, fmt, loc, va), super::conio::write_console_bytes)
}

pub unsafe extern "win64" fn __conio_common_vcwprintf(
    opts: u64, fmt: *const u16, loc: *mut c_void, va: *const u8,
) -> i32 {
    console_output(fmt_wide(opts, fmt, loc, va), super::conio::write_console_wide)
}

// Microsoft Learn _vcprintf_p and _vcprintf_s, and MinGW-w64 conio.h.
// Validate secure formats without consuming any Win64 slots. Only the
// positional variants allow an explicit argument number.
unsafe fn valid_secure_format(opts: u64, fmt: Fmt, caller: Caller<'_>) -> bool {
    match printf_slots(fmt, opts, caller) {
        Ok(s) if s.indexed.is_empty() => return true,
        Err(super::errno::ERANGE) if caller.legacy() => super::errno::set(super::errno::ERANGE),
        _ => caller.invalid("printf: invalid secure format"),
    }
    false
}

pub unsafe extern "win64" fn __conio_common_vcprintf_s(
    opts: u64, fmt: *const u8, loc: *mut c_void, va: *const u8,
) -> i32 {
    if !valid_secure_format(opts, Fmt::Narrow(fmt), Caller::Ucrt) {
        return -1;
    }
    __conio_common_vcprintf(opts, fmt, loc, va)
}

pub unsafe extern "win64" fn __conio_common_vcwprintf_s(
    opts: u64, fmt: *const u16, loc: *mut c_void, va: *const u8,
) -> i32 {
    if !valid_secure_format(opts, Fmt::Wide(fmt), Caller::Ucrt) {
        return -1;
    }
    __conio_common_vcwprintf(opts, fmt, loc, va)
}

pub unsafe extern "win64" fn __conio_common_vcprintf_p(
    opts: u64, fmt: *const u8, loc: *mut c_void, va: *const u8,
) -> i32 {
    let result = format_indexed(Fmt::Narrow(fmt), opts, loc, va).map(|u| units_to_bytes(&u));
    console_output(result, super::conio::write_console_bytes)
}

pub unsafe extern "win64" fn __conio_common_vcwprintf_p(
    opts: u64, fmt: *const u16, loc: *mut c_void, va: *const u8,
) -> i32 {
    console_output(fmt_wide_indexed(opts, fmt, loc, va), super::conio::write_console_wide)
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
    if !valid_secure_format(opts, Fmt::Narrow(fmt), Caller::Ucrt) {
        return -1;
    }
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
    if !valid_secure_format(opts, Fmt::Wide(fmt), Caller::Ucrt) {
        return -1;
    }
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
    use crate::ucrt::{errno, runtime::_set_thread_local_invalid_parameter_handler as set_handler};

    unsafe fn format_legacy_checked(
        fmt: Fmt, opts: u64, loc: *mut c_void, va: *const u8, indexed: bool, secure: bool, msvcrt: bool,
    ) -> Result<Vec<u32>, LegacyFormatError> {
        format_legacy_bounded(fmt, opts, loc, va, indexed, secure, msvcrt, usize::MAX)
            .map(|(units, _)| units)
    }

    struct RestorePrintState {
        handler: usize,
        count: i32,
    }

    impl RestorePrintState {
        unsafe fn enter() -> Self {
            unsafe extern "win64" fn ignore(_: *const u16, _: *const u16, _: *const u16, _: u32, _: usize) {}
            Self {
                handler: set_handler(ignore as *const () as usize),
                count: _set_printf_count_output(0),
            }
        }
    }

    impl Drop for RestorePrintState {
        fn drop(&mut self) {
            unsafe {
                _set_printf_count_output(self.count);
                set_handler(self.handler);
            }
        }
    }

    #[test]
    fn count_output_is_opt_in_and_respects_win64_sizes() {
        unsafe {
            let _restore = RestorePrintState::enter();
            let get: unsafe extern "win64" fn() -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_get_printf_count_output").unwrap());
            let set: unsafe extern "win64" fn(i32) -> i32 =
                std::mem::transmute(crate::lookup("ucrtbase.dll", "_set_printf_count_output").unwrap());
            let mut raw = [0xccu8; 22];
            let mut va = [0u8; 33];
            let slots = va.as_mut_ptr().add(1).cast::<u64>();
            for (i, offset) in [1, 3, 7, 13].into_iter().enumerate() {
                slots.add(i).write_unaligned(raw.as_mut_ptr().add(offset) as u64);
            }
            let loc = std::ptr::null_mut();
            let count = slots.add(2).cast::<u8>();
            assert_eq!(get(), 0);
            errno::set(0);
            assert!(fmt_narrow(0, b"a%n\0".as_ptr(), loc, count).is_none());
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(raw, [0xcc; 22]);
            assert_eq!(set(-7), 0);
            assert_eq!((get(), set(1)), (1, 1));
            assert!(format_narrow_va(b"Win32%n\0".as_ptr(), count).is_none());
            assert_eq!(raw, [0xcc; 22]);
            let fmt = b"A%hhnB%hnC%lnD%I64nE\0";
            assert_eq!(fmt_narrow(0, fmt.as_ptr(), loc, slots.cast()).unwrap(), b"ABCDE");
            assert_eq!(raw[1], 1);
            assert_eq!(&raw[3..5], &2u16.to_le_bytes());
            assert_eq!(&raw[7..11], &3u32.to_le_bytes());
            assert_eq!(&raw[13..21], &4u64.to_le_bytes());
            for i in [0, 2, 5, 6, 11, 12, 21] {
                assert_eq!(raw[i], 0xcc);
            }
            // Count both UTF-16 units of the non-BMP character. The
            // positional type pass must neither dereference nor write slots.
            let wide: Vec<u16> = "😀%1$n!\0".encode_utf16().collect();
            let mut out = [0u16; 4];
            assert_eq!(__stdio_common_vswprintf_p(0, out.as_mut_ptr(), 4, wide.as_ptr(), loc, count), 3);
            assert_eq!(&raw[7..11], &2u32.to_le_bytes());
            assert!(printf_slots(Fmt::Narrow(b"%1$n%1$hn\0".as_ptr()), 0, Caller::Ucrt).is_err());
            let null = [0u64];
            assert!(fmt_narrow(0, b"%n\0".as_ptr(), loc, null.as_ptr().cast()).is_none());
            assert_eq!((set(0), get()), (1, 0));
        }
    }

    #[test]
    fn bounded_printf_counts_discarded_padding_and_preserves_sentinels() {
        unsafe {
            let _restore = RestorePrintState::enter();
            let loc = std::ptr::null_mut();
            let standard = STANDARD_SNPRINTF_BEHAVIOR;
            let fmt = b"%-*u%n!\0".as_ptr();
            let mut count = -1i32;
            let args = [100_003u64, 7, std::ptr::addr_of_mut!(count) as u64];
            let va = args.as_ptr().cast();
            let mut data = [0xccu8; 12];
            let dst = data.as_mut_ptr().add(1);
            assert_eq!(_set_printf_count_output(1), 0);
            assert_eq!(__stdio_common_vsprintf(standard, dst, 4, fmt, loc, va), 100_004);
            assert_eq!(count, 100_003);
            assert_eq!(&data[..6], b"\xcc7  \0\xcc");
            count = -1;
            assert_eq!(__stdio_common_vsprintf(standard, std::ptr::null_mut(), 0, fmt, loc, va), 100_004);
            assert_eq!(count, 100_003);
            let out = format_ucrt(Fmt::Narrow(fmt), standard, loc, va, false, 2).unwrap();
            assert_eq!(out.total, 100_004);
            assert_eq!(out.units, [55, 32]);

            // Positional width/value slots, wide output and %n all count
            // UTF-16 units, even with a deliberately odd destination.
            let wide = crate::strings::to_wide_z("%2$-*1$u%3$n!");
            data.fill(0xcc);
            count = -1;
            assert_eq!(__stdio_common_vswprintf_p(standard, dst.cast(), 4, wide.as_ptr(), loc, va), 100_004);
            assert_eq!(count, 100_003);
            assert_eq!(&data[..10], &[0xcc, b'7', 0, 32, 0, 32, 0, 0, 0, 0xcc]);
            let legacy = LEGACY_VSPRINTF_NULL_TERMINATION;
            assert_eq!(__stdio_common_vsprintf(legacy, dst, 4, fmt, loc, va), -1);
            assert_eq!(&data[1..5], b"7   ");
            assert_eq!(__stdio_common_vsprintf(0, dst, 4, fmt, loc, va), -2);
            assert_eq!(&data[1..5], b"7  \0");
            assert_eq!(__stdio_common_vsprintf(standard, dst, usize::MAX, b"%u\0".as_ptr(), loc, va), 6);
            assert_eq!(&data[1..8], b"100003\0");

            // INT_MAX arithmetic must not require allocating an INT_MAX field.
            let mut out = Out::new(false, 3);
            assert_eq!(out.advance(i32::MAX as usize), 3);
            assert_eq!(out.total, i32::MAX as usize);
            assert_eq!(out.advance(1), 0);
            assert!(out.total > i32::MAX as usize);
        }
    }

    #[test]
    fn bounded_precision_is_inserted_before_the_float_exponent() {
        unsafe {
            let _restore = RestorePrintState::enter();
            let loc = std::ptr::null_mut();
            let args = [100_003u64, 1.5f64.to_bits()];
            let va = args.as_ptr().cast();
            let mut bytes = [0xccu8; 10];
            let dst = bytes.as_mut_ptr().add(1);
            for (fmt, total, prefix) in [
                (b"%.*f\0".as_slice(), 100_005, b"1.5000\0"),
                (b"%.*e\0".as_slice(), 100_009, b"1.5000\0"),
                (b"%.*a\0".as_slice(), 100_010, b"0x1.80\0"),
                (b"%#.*g\0".as_slice(), 100_004, b"1.5000\0"),
            ] {
                bytes.fill(0xcc);
                assert_eq!(__stdio_common_vsprintf(2, dst, 7, fmt.as_ptr(), loc, va), total);
                assert_eq!(&bytes[1..8], prefix);
                assert_eq!((bytes[0], bytes[8]), (0xcc, 0xcc));
                errno::set(71);
                assert_eq!(__stdio_common_vsnprintf_s(0, dst, 7, TRUNCATE, fmt.as_ptr(), loc, va), -1);
                assert_eq!((&bytes[1..8], errno::get()), (prefix.as_slice(), 71));
            }
            assert_eq!(__stdio_common_vsprintf(2, dst, 7, b"%.*g\0".as_ptr(), loc, va), 3);
            assert_eq!(&bytes[1..5], b"1.5\0");
            let suffix = [2048u64, 1.5f64.to_bits()];
            let expanded = fmt_narrow(0, b"%.*e\0".as_ptr(), loc, suffix.as_ptr().cast()).unwrap();
            assert_eq!(expanded.len(), 2054);
            assert_eq!(&expanded[2047..], b"000e+00");
            let wide = crate::strings::to_wide_z("%.*f");
            bytes.fill(0xcc);
            assert_eq!(
                __stdio_common_vsnwprintf_s(0, dst.cast(), usize::MAX, 3, wide.as_ptr(), loc, va),
                -1
            );
            assert_eq!(bytes, [0xcc, 49, 0, 46, 0, 53, 0, 0, 0, 0xcc]);
        }
    }

    #[test]
    fn clipped_strings_count_converted_units_and_validate_the_discarded_suffix() {
        unsafe {
            let loc = std::ptr::null_mut();
            let args = [b"abcdef\0".as_ptr() as u64];
            let va = args.as_ptr().cast();
            let mut bytes = [0xccu8; 7];
            let dst = bytes.as_mut_ptr().add(1);
            let standard = STANDARD_SNPRINTF_BEHAVIOR;
            assert_eq!(__stdio_common_vsprintf(standard, dst, 5, b"%8.6s\0".as_ptr(), loc, va), 8);
            assert_eq!(&bytes[1..6], b"  ab\0");
            assert_eq!(__stdio_common_vsprintf(standard, dst, 5, b"%-8.3s\0".as_ptr(), loc, va), 8);
            assert_eq!(&bytes[1..6], b"abc \0");
            let both = standard | LEGACY_VSPRINTF_NULL_TERMINATION;
            assert_eq!(__stdio_common_vsprintf(both, dst, 5, b"%s\0".as_ptr(), loc, va), -1);
            assert_eq!(&bytes[1..6], b"abcde");
            assert_eq!(__stdio_common_vsprintf(both, dst, 5, b"%.5s\0".as_ptr(), loc, va), 5);
            assert_eq!((bytes[0], bytes[6]), (0xcc, 0xcc));

            let mut odd = [0xccu8; 12];
            let src = odd.as_mut_ptr().add(1).cast::<u16>();
            src.cast::<[u16; 5]>().write_unaligned([0x3a9, 0xd83d, 0xde00, 65, 0]);
            let mut narrow = Out::new(false, 2);
            append_wide_text(&mut narrow, src, None, 65001, Some(6)).unwrap();
            assert_eq!(narrow.total, 6);
            assert_eq!(units_to_bytes(&narrow.units), "Ω".as_bytes());
            let mut wide = Out::new(true, 1);
            append_narrow_text(&mut wide, "A😀!\0".as_ptr(), None, 65001, Some(3)).unwrap();
            assert_eq!((wide.total, wide.units), (3, vec![65]));
            let mut counted = Out::new(true, 2);
            append_narrow_text(&mut counted, b"A\0B".as_ptr(), Some(3), 65001, None).unwrap();
            assert_eq!((counted.total, counted.units), (3, vec![65, 0]));
            // Even with a null destination, reject an incomplete UTF-8
            // sequence. A counted input cannot read a trailing byte past
            // its declared length to complete the sequence.
            let mut count = Out::new(true, 0);
            assert!(append_narrow_text(&mut count, b"A\xc2\xa0".as_ptr(), Some(2), 65001, None).is_err());
            assert_eq!((count.total, count.units.len()), (1, 0));
            let mut count = Out::new(false, 0);
            assert!(append_wide_text(&mut count, src, Some(2), 65001, None).is_err());
            assert_eq!((count.total, count.units.len()), (2, 0));
        }
    }

    #[test]
    fn sequential_printf_checks_arguments_and_field_limits() {
        unsafe {
            let _restore = RestorePrintState::enter();
            let loc = std::ptr::null_mut();
            let empty = std::ptr::null();
            assert_eq!(fmt_narrow(0, b"%%\0".as_ptr(), loc, empty).unwrap(), b"%");
            for bad in [b"%d\0".as_slice(), b"%*d\0", b"%.*s\0"] {
                errno::set(0);
                assert!(fmt_narrow(0, bad.as_ptr(), loc, empty).is_none());
                assert_eq!(errno::get(), errno::EINVAL);
            }
            let args = [i32::MIN as u64, 0];
            for bad in [b"%*d\0".as_slice(), b"%184467440737095516160d\0", b"%.184467440737095516160d\0"] {
                errno::set(0);
                assert!(fmt_narrow(0, bad.as_ptr(), loc, args.as_ptr().cast()).is_none());
                assert_eq!(errno::get(), errno::ERANGE);
            }
        }
    }

    #[test]
    fn secure_formatting_validates_before_side_effects_and_preserves_truncation_errno() {
        unsafe {
            let _restore = RestorePrintState::enter();
            let loc = std::ptr::null_mut();
            let mut count = -7i32;
            let args = [(&mut count as *mut i32) as u64];
            let va = args.as_ptr().cast();
            let mut raw = [0xccu8; 9];
            let buf = raw.as_mut_ptr().add(1);
            let fmt = b"x%n\0".as_ptr();
            _set_printf_count_output(1);
            errno::set(0);
            assert_eq!(__stdio_common_vsprintf_s(0, buf, 0, fmt, loc, va), -1);
            assert_eq!((errno::get(), count, raw[1]), (errno::EINVAL, -7, 0xcc));
            let null = std::ptr::null_mut();
            assert_eq!(__stdio_common_vsnprintf_s(0, null, 0, 0, fmt, loc, va), 0);
            assert_eq!(count, -7);
            assert_eq!(__stdio_common_vsprintf_s(0, buf, 7, b"x%n%Q\0".as_ptr(), loc, va), -1);
            assert_eq!((errno::get(), count, raw[1]), (errno::EINVAL, -7, 0));
            assert_eq!(__stdio_common_vsprintf_s(0, buf, 7, fmt, loc, va), 1);
            assert_eq!(count, 1);
            assert_eq!(&raw[1..3], b"x\0");
            let fmt = b"abcdef\0".as_ptr();
            errno::set(errno::ENOENT);
            assert_eq!(__stdio_common_vsnprintf_s(0, buf, 4, TRUNCATE, fmt, loc, va), -1);
            assert_eq!(&raw[1..5], b"abc\0");
            assert_eq!(errno::get(), errno::ENOENT);
            assert_eq!(__stdio_common_vsnprintf_s(0, buf, 4, 4, fmt, loc, va), -1);
            assert_eq!((errno::get(), raw[1]), (errno::ERANGE, 0));
            // An unencodable character is skipped. String errors instead
            // stop formatting, as documented for _vsnprintf_s.
            let bad = [0xd800u64];
            let va = bad.as_ptr().cast();
            assert_eq!(__stdio_common_vsnprintf_s(0, buf, 7, 6, b"a%Cb\0".as_ptr(), loc, va), 2);
            assert_eq!(&raw[1..4], b"ab\0");
            assert_eq!((errno::get(), raw[0], raw[8]), (errno::EILSEQ, 0xcc, 0xcc));
        }
    }

    #[test]
    fn crt_decimal_ties_respect_the_standard_rounding_option() {
        unsafe {
            let fmt = b"%.0f %.0f %.1f %.2f %.0e %.2g %.0g %.1f\0";
            let values = [0.5f64, -2.5, 1.25, 0.125, 25.0, 125.0, 2.5, 1.2500000000000002];
            let va = values.as_ptr().cast();
            let loc = std::ptr::null_mut();
            assert_eq!(fmt_narrow(0, fmt.as_ptr(), loc, va).unwrap(), b"1 -3 1.3 0.13 3e+01 1.3e+02 3 1.3");
            let rounded = fmt_narrow(STANDARD_ROUNDING, fmt.as_ptr(), loc, va).unwrap();
            assert_eq!(rounded, b"0 -2 1.2 0.12 2e+01 1.2e+02 2 1.3");
        }
    }

    #[test]
    fn legacy_nonfinite_signs_precision_and_exponents() {
        unsafe {
            let opts = LEGACY_MSVCRT_COMPATIBILITY;
            let three = LEGACY_THREE_DIGIT_EXPONENTS;
            let inf = f64::INFINITY.to_bits();
            let nan = 0x7ff8_0000_0000_0000u64;
            let ind = nan | 1 << 63;
            for (flags, fmt, bits, expected) in [
                (0, "%010.2f", inf, "       inf"),
                (0, "%G", ind, "-NAN(IND)"),
                (opts, "%f", inf, "1.#INF00"),
                (opts, "%f", ind, "-1.#IND00"),
                (opts, "%g", ind, "-1.#IND"),
                (opts, "%g", nan, "1.#QNAN"),
                (opts, "%.1g", nan, "1"),
                (opts, "%.2g", nan, "1.$"),
                (opts, "%.3g", nan, "1.#R"),
                (opts, "%#.8g", nan, "1.#QNAN00"),
                (opts, "%010.2f", ind, "-000001.#J"),
                (opts, "%010.2f", nan, "0000001.#R"),
                (opts, "%e", nan, "1.#QNAN0e+00"),
                (opts | three, "%+E", inf, "+1.#INF00E+000"),
                (opts, "%a", ind, "-0x1.#IND000000000p+0"),
                (opts, "%A", nan, "0X1.#QNAN00000000P+0"),
            ] {
                let z = std::ffi::CString::new(fmt).unwrap();
                let args = [bits];
                let va = args.as_ptr().cast();
                let loc = std::ptr::null_mut();
                let bytes = fmt_narrow(flags, z.as_ptr().cast(), loc, va).unwrap();
                assert_eq!(bytes, expected.as_bytes(), "{fmt}");
                let w = crate::strings::to_wide_z(fmt);
                let units = fmt_wide(flags, w.as_ptr(), loc, va).unwrap();
                assert_eq!(String::from_utf16(&units).unwrap(), expected, "{fmt}");
            }
        }
    }

    #[test]
    fn legacy_argument_modifiers_preserve_slot_alignment() {
        unsafe {
            let va = [0x12345u64, 2, 3];
            let render = |fmt: &'static [u8], msvcrt| {
                let text = format_legacy_checked(
                    Fmt::Narrow(fmt.as_ptr()), LEGACY_MSVCRT_COMPATIBILITY,
                    std::ptr::null_mut(), va.as_ptr().cast(), false, false, msvcrt,
                ).unwrap();
                units_to_bytes(&text)
            };
            for msvcrt in [true, false] {
                assert_eq!(render(b"%k%m%q%r%t%v%y%z\0", msvcrt), b"kmqrtvyz");
                assert_eq!(render(b"%hhx:%b%d:%\0", msvcrt), b"2345:b2:");
                assert_eq!(render(b"%F\0", msvcrt), b"");
                assert_eq!(render(b"%N\0", msvcrt), b"");
                assert_eq!(render(b"%w0s%w-s%3h\0", msvcrt), b"0s-s");
                assert_eq!(render(b"%#020p\0", msvcrt), b"  0X0000000000012345");
                assert_eq!(render(b"%04c\0", msvcrt), b"000E");
            }
            assert_eq!(render(b"%jd:%zd:%td\0", true), b"74565:2:3");
            assert_eq!(render(b"%jd:%zd:%td\0", false), b"jd:zd:td");
            let widths = [1u64, 3];
            let args = widths.as_ptr().cast();
            let loc = std::ptr::null_mut();
            let fmt = b"%0*2d\0".as_ptr();
            assert_eq!(fmt_narrow(0, fmt, loc, args).unwrap(), b"03");
            let old = format_legacy_checked(Fmt::Narrow(fmt), 0, loc, args, false, false, true).unwrap();
            assert_eq!(units_to_bytes(&old), b"000000000003");
        }
    }

    #[test]
    fn legacy_errors_return_to_the_originating_crt() {
        static DISPATCHED: AtomicBool = AtomicBool::new(false);
        unsafe extern "win64" fn note(_: *const u16, _: *const u16, _: *const u16, _: u32, _: usize) {
            DISPATCHED.store(true, Ordering::Relaxed);
        }
        unsafe {
            let _restore = RestorePrintState::enter();
            set_handler(note as *const () as usize);
            let loc = std::ptr::null_mut();
            let args = [42u64, 7u64];
            let va = args.as_ptr().cast::<u8>();
            let fmt = |s: &'static [u8]| Fmt::Narrow(s.as_ptr());
            let text = format_legacy_checked(fmt(b"%2$d-%1$d\0"), 0, loc, va, true, false, true).unwrap();
            assert_eq!(units_to_bytes(&text), b"7-42");
            let wide = [b'%' as u16, b'd' as u16, 0];
            let text = format_legacy_checked(Fmt::Wide(wide.as_ptr()), 0, loc, va, false, true, false).unwrap();
            assert_eq!(text, [52, 50]);
            for (format, indexed, expected) in [
                (Fmt::Narrow(std::ptr::null()), false, errno::EINVAL),
                (fmt(b"%2$d\0"), true, errno::EINVAL),
                (fmt(b"%1$n\0"), true, errno::EINVAL),
                (fmt(b"%2147483648d\0"), false, errno::ERANGE),
                (fmt(b"%1$.2147483648d\0"), true, errno::ERANGE),
            ] {
                errno::set(0);
                assert!(format_legacy_checked(format, 0, loc, va, indexed, false, true).is_err());
                assert_eq!(errno::get(), expected);
                assert!(format_legacy_checked(format, 0, loc, va, indexed, true, false).is_err());
                assert_eq!(errno::get(), expected);
            }
            assert!(format_legacy_checked(fmt(b"%?\0"), 0, loc, va, false, true, true).is_err());
            assert_eq!(errno::get(), errno::EINVAL);
            assert!(format_legacy_checked(fmt(b"%1$d\0"), 0, loc, va, false, true, false).is_err());
            assert_eq!(errno::get(), errno::EINVAL);
            let lone_surrogate = [0xd800u16, 0];
            let invalid_wide = [lone_surrogate.as_ptr() as u64];
            let bad_va = invalid_wide.as_ptr().cast();
            assert!(format_legacy_checked(fmt(b"%ls\0"), 0, loc, bad_va, false, false, false).is_err());
            assert_eq!(errno::get(), errno::EILSEQ);
            let counted = [3u64, lone_surrogate.as_ptr() as u64];
            let args = [counted.as_ptr() as u64];
            let va = args.as_ptr().cast();
            assert_eq!(
                format_legacy_checked(fmt(b"%wZ\0"), 0, loc, va, false, false, true),
                Err(LegacyFormatError::Conversion),
            );
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(
                format_legacy_checked(fmt(b"%?\0"), 0, loc, va, false, true, true),
                Err(LegacyFormatError::InvalidParameter),
            );
            assert!(!DISPATCHED.load(Ordering::Relaxed));
        }
    }

    #[test]
    fn console_formats_preserve_arguments_counts_and_write_errors() {
        use crate::kernel32::file::{SetStdHandle, SetStdHandleEx};
        use crate::types::HANDLE;
        use crate::ucrt::stdio;
        const STDOUT: u32 = -11i32 as u32;
        struct RestoreConsole(HANDLE, *mut stdio::FILE);
        impl Drop for RestoreConsole {
            fn drop(&mut self) {
                unsafe {
                    SetStdHandle(STDOUT, self.0);
                    stdio::fclose(self.1);
                }
            }
        }
        type Narrow = unsafe extern "win64" fn(u64, *const u8, *mut c_void, *const u8) -> i32;
        type Wide = unsafe extern "win64" fn(u64, *const u16, *mut c_void, *const u8) -> i32;
        unsafe {
            let _restore = RestorePrintState::enter();
            let resolve = |name| crate::lookup("ucrtbase.dll", name).unwrap();
            let print: Narrow = std::mem::transmute(resolve("__conio_common_vcprintf"));
            let secure: Narrow = std::mem::transmute(resolve("__conio_common_vcprintf_s"));
            let positional: Narrow = std::mem::transmute(resolve("__conio_common_vcprintf_p"));
            let wide: Wide = std::mem::transmute(resolve("__conio_common_vcwprintf"));
            let wide_secure: Wide = std::mem::transmute(resolve("__conio_common_vcwprintf_s"));
            let wide_positional: Wide = std::mem::transmute(resolve("__conio_common_vcwprintf_p"));
            let fp = stdio::tmpfile();
            assert!(!fp.is_null());
            let handle = stdio::_get_osfhandle(stdio::_fileno(fp));
            assert_ne!(handle, -1);
            let mut saved = std::ptr::null_mut();
            assert_ne!(SetStdHandleEx(STDOUT, handle as HANDLE, &mut saved), 0);
            let _console = RestoreConsole(saved, fp);
            let loc = std::ptr::null_mut();
            let args = [42u64, 0];
            let va = args.as_ptr().cast::<u8>();
            assert_eq!(print(0, b"a%c\0".as_ptr(), loc, va.add(8)), 2);
            assert_eq!(secure(0, b"b%%\0".as_ptr(), loc, std::ptr::null()), 2);
            assert_eq!(positional(0, b"%2$d-%1$d\0".as_ptr(), loc, va), 4);
            let word = crate::strings::to_wide_z("π😀");
            let wide_args = [42u64, word.as_ptr() as u64];
            let va = wide_args.as_ptr().cast::<u8>();
            let fmt = crate::strings::to_wide_z("%s");
            assert_eq!(wide(LEGACY_WIDE_SPECIFIERS, fmt.as_ptr(), loc, va.add(8)), 3);
            assert_eq!(wide_secure(0, [33, 0].as_ptr(), loc, std::ptr::null()), 1);
            let indexed = crate::strings::to_wide_z("%2$ls%1$d");
            assert_eq!(wide_positional(0, indexed.as_ptr(), loc, va), 5);
            errno::set(0);
            assert_eq!(secure(0, b"%1$d\0".as_ptr(), loc, va), -1);
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(wide_positional(0, std::ptr::null(), loc, va), -1);
            assert_ne!(SetStdHandle(STDOUT, std::ptr::null_mut()), 0);
            assert_eq!(print(0, b"x\0".as_ptr(), loc, va), -1);
            assert_eq!(errno::get(), errno::EBADF);
            stdio::rewind(fp);
            let mut readback = [0u8; 40];
            let n = stdio::fread(readback.as_mut_ptr().cast(), 1, readback.len(), fp);
            assert_eq!(&readback[..n], "a\0b%0-42π😀!π😀42".as_bytes());
        }
    }

    unsafe fn f(fmt: &str, args: &[u64]) -> String {
        let z = std::ffi::CString::new(fmt).unwrap();
        let mut a = VaList::new(args.as_ptr() as *const u8);
        String::from_utf8(units_to_bytes(&format(Fmt::Narrow(z.as_ptr() as *const u8), false, 0, &mut a).unwrap())).unwrap()
    }

    #[test]
    fn positional_narrow_counts_and_checks_slots_before_writing() {
        unsafe {
            let _restore = RestorePrintState::enter();
            let old = errno::get();
            let fmt = b"%2$*3$s %2$.*1$s\0".as_ptr();
            let mut data = [0u8; 25];
            let p = data.as_mut_ptr().add(1).cast::<u64>();
            p.write_unaligned(2);
            p.add(1).write_unaligned(b"test\0".as_ptr() as u64);
            p.add(2).write_unaligned(6);
            let mut buf = [0xcc; 12];
            let dst = buf.as_mut_ptr().add(1);
            let loc = std::ptr::null_mut();
            let va = p.cast();
            let call = __stdio_common_vsprintf_p;
            assert_eq!(crate::lookup("ucrtbase.dll", "_o___stdio_common_vsprintf_p"), Some(call as *const ()));
            assert_eq!(call(0, std::ptr::null_mut(), 0, fmt, loc, va), 9);
            assert_eq!(call(0, dst, 10, fmt, loc, va), 9);
            assert_eq!(&buf[1..11], b"  test te\0");
            assert_eq!((buf[0], buf[11]), (0xcc, 0xcc));
            assert_eq!(call(STANDARD_SNPRINTF_BEHAVIOR, dst, 4, fmt, loc, va), 9);
            assert_eq!(&buf[1..5], b"  t\0");
            assert_eq!(call(LEGACY_VSPRINTF_NULL_TERMINATION, dst, 4, fmt, loc, va), -1);
            assert_eq!(&buf[1..5], b"  te");
            buf.fill(0xcc);
            // A missing index, mixed addressing or mismatched reuse must
            // fail before dereferencing the intentionally invalid pointer.
            for bad in [b"%2$s\0".as_slice(), b"%d %2$s\0", b"%1$s %1$d\0"] {
                errno::set(0);
                assert_eq!(call(0, dst, 10, bad.as_ptr(), loc, 1 as *const u8), -1);
                assert_eq!(errno::get(), errno::EINVAL);
                assert_eq!(buf, [0xcc; 12]);
            }
            errno::set(old);
        }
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
            assert_eq!(stdio::_setmode(stdio::_fileno(fp), stdio::O_TEXT), stdio::O_BINARY);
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
    fn binary_wide_printf_counts_units_and_preserves_embedded_nuls() {
        // Wine 12.0-rc2 dlls/ucrtbase/tests/printf.c, test_fwprintf.
        use crate::ucrt::stdio;
        unsafe {
            let _restore = RestorePrintState::enter();
            let fp = stdio::tmpfile();
            assert!(!fp.is_null());
            let loc = std::ptr::null_mut();
            let simple = crate::strings::to_wide_z("simple test\n");
            let embedded = crate::strings::to_wide_z("contains%cnull\n");
            let va = [0u64];
            assert_eq!(__stdio_common_vfwprintf(0, fp.cast(), simple.as_ptr(), loc, std::ptr::null()), 12);
            assert_eq!(stdio::ftell(fp), 24);
            assert_eq!(__stdio_common_vfwprintf(0, fp.cast(), embedded.as_ptr(), loc, va.as_ptr().cast()), 14);
            assert_eq!(stdio::ftell(fp), 52);
            stdio::rewind(fp);
            let mut data = [0u8; 52];
            assert_eq!(stdio::fread(data.as_mut_ptr().cast(), 1, data.len(), fp), data.len());
            let expected: Vec<_> = "simple test\ncontains\0null\n".encode_utf16().flat_map(u16::to_le_bytes).collect();
            assert_eq!(data.as_slice(), expected);
            assert_eq!(stdio::fclose(fp), 0);
            errno::set(0);
            assert_eq!(
                __stdio_common_vfwprintf(0, std::ptr::null_mut(), simple.as_ptr(), loc, std::ptr::null()),
                -1,
            );
            assert_eq!(errno::get(), errno::EINVAL);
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
                assert!(printf_slots(Fmt::Narrow(z.as_ptr().cast()), 0, Caller::Ucrt).is_err(), "{bad}");
            }
            // The low byte of U+012D is '-', but it is not a format flag.
            let bad: Vec<u16> = "%1$\u{12d}d\0".encode_utf16().collect();
            assert!(printf_slots(Fmt::Wide(bad.as_ptr()), 0, Caller::Ucrt).is_err());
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
    fn win64_precision_can_exceed_the_host_format_field() {
        unsafe {
            let p = 65_536u64;
            let one = 1.0f64.to_bits();
            let fixed = f("%.*f", &[p, one]);
            assert_eq!(fixed.len(), p as usize + 2);
            assert!(fixed.starts_with("1.") && fixed[2..].bytes().all(|b| b == b'0'));
            let exponent = f("%.*e", &[p, one]);
            assert_eq!(exponent.len(), p as usize + 6);
            assert!(exponent.starts_with(&fixed) && exponent.ends_with("e+00"));
            assert_eq!(f("%.*g", &[p, one]), "1");
            let digits = f("%.*u", &[p, 42]);
            assert_eq!(digits.len(), p as usize);
            assert!(digits.ends_with("42") && digits[..digits.len() - 2].bytes().all(|b| b == b'0'));
            assert_eq!(f("%#.0o|%#.3o|%#07x", &[0, 8, 42]), "0|010|0x0002a");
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
            let fp = crate::ucrt::stdio::fopen(b"V:\\euro.txt\0".as_ptr(), b"wt\0".as_ptr());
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
