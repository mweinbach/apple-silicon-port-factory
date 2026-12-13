//! OLE Automation formats, adapted from Wine 12.0-rc2
//! dlls/oleaut32/{varformat.c,oleaut32.spec} and include/oleauto.h.
//! Copyright 2003 Jon Griffiths, 2008 Damjan Jovanovic.
//! Week numbering follows dlls/vbscript/global.c, Copyright 2011 Jacek Caban for CodeWeavers.
//! Tests also draw on dlls/oleaut32/tests/varformat.c, Copyright 1998 Jean-Claude Cote,
//! 2006 Google (Benjamin Arai).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    automation_bool_text, automation_locale, automation_real, automation_text_out, days_from_civil,
    format_ole_date, locale_value, normalize_automation_number, parse_ole_radix_i128, unpack_date,
    variant_validate_type, DecVal, SysAllocStringLen, SysFreeString, VariantChangeTypeEx,
    DISP_E_OVERFLOW, DISP_E_TYPEMISMATCH, E_OUTOFMEMORY, VAR_BOOLONOFF, VAR_BOOLYESNO,
    VAR_LOCALBOOL, VAR_TIMEVALUEONLY, VT_ARRAY, VT_BOOL, VT_BSTR, VT_BYREF, VT_CY, VT_DATE,
    VT_DECIMAL, VT_DISPATCH, VT_EMPTY, VT_ERROR, VT_I1, VT_I2, VT_I4, VT_I8, VT_INT, VT_NULL,
    VT_R4, VT_R8, VT_TYPEMASK, VT_UI1, VT_UI2, VT_UI4, VT_UI8, VT_UINT, VT_UNKNOWN, VT_VARIANT,
};
use crate::kernel32::string::{
    case_map_unit_icu, locale_info_for, GetCurrencyFormatW, GetDateFormatW, GetNumberFormatW,
    ResolvedLocale, LOCALE_USER_DEFAULT,
};
use crate::strings::{to_wide_z, wide_vec_unaligned};
use crate::types::{E_INVALIDARG, S_OK};
use std::ptr::null_mut;

const TYPE_E_BUFFERTOOSMALL: i32 = 0x8002_8016u32 as i32;
const VAR_FORMAT_NOSUBSTITUTE: u32 = 0x20;
const LCID_US: u32 = 0x409;

// Wine's token format is a byte stream, not an opaque pointer to a cached
// object. An application can copy a stream, keep it and change its input.
// The first byte counts the entire block. Zero denotes general conversion.
const UNKNOWN: u8 = 0;
const GENERAL: u8 = 1;
const NUMBER: u8 = 2;
const DATE: u8 = 3;
const STRING: u8 = 4;

const PERCENT: u8 = 1;
const SCIENTIFIC: u8 = 2;
const GROUP: u8 = 4;
const BOOL: u8 = 0x20;
const LOWER: u8 = 1;
const UPPER: u8 = 2;
const RTL: u8 = 4;

const COPY: u8 = 0;
const INLINE: u8 = 1;
const END: u8 = 2;
const TIME_SEP: u8 = 3;
const DATE_SEP: u8 = 4;
const GENERAL_DATE: u8 = 5;
const QUARTER: u8 = 6;
const LONG_TIME: u8 = 7;
const DAY: u8 = 8;
const DAY_0: u8 = 9;
const ABBR_DAY: u8 = 10;
const FULL_DAY: u8 = 11;
const SHORT_DATE: u8 = 12;
const LONG_DATE: u8 = 13;
const MEDIUM_DATE: u8 = 14;
const WEEKDAY: u8 = 15;
const WEEK: u8 = 16;
const MONTH: u8 = 17;
const MONTH_0: u8 = 18;
const ABBR_MONTH: u8 = 19;
const FULL_MONTH: u8 = 20;
const YEAR_DAY: u8 = 21;
const YEAR_2: u8 = 22;
const YEAR_4: u8 = 24;
const MINUTE: u8 = 26;
const MINUTE_0: u8 = 27;
const SECOND: u8 = 28;
const SECOND_0: u8 = 29;
const HOUR: u8 = 30;
const HOUR_0: u8 = 31;
const HOUR_12: u8 = 32;
const HOUR_12_0: u8 = 33;
const SHORT_HOUR: u8 = 35;
const LOCAL_AMPM: u8 = 46;
const AM_PM: u8 = 47;
const A_P: u8 = 48;
const LOCAL_AMPM_ALT: u8 = 49;
const AM_PM_LOWER: u8 = 50;
const A_P_LOWER: u8 = 51;
const ZERO: u8 = 52;
const OPTIONAL: u8 = 53;
const DECIMAL: u8 = 54;
const E_PLUS: u8 = 55;
const E_MINUS: u8 = 56;
const SMALL_E_PLUS: u8 = 57;
const SMALL_E_MINUS: u8 = 58;
const CURRENCY: u8 = 59;
const TRUE_FALSE: u8 = 61;
const YES_NO: u8 = 62;
const ON_OFF: u8 = 63;
const SPACE: u8 = 64;
const SKIP: u8 = 65;

// Named dates have the three-byte short header. All other sections
// follow the normal six-byte header with four section offsets.
#[rustfmt::skip]
fn named(name: &str) -> Option<&'static [u8]> {
    Some(match name {
        "general number" => &[6, GENERAL, 6, 0, 0, 0],
        "general date" => &[10, DATE, 3, 0, 0, 0, 0, 0, GENERAL_DATE, END],
        "short date" => &[10, DATE, 3, 0, 0, 0, 0, 0, SHORT_DATE, END],
        "medium date" => &[10, DATE, 3, 0, 0, 0, 0, 0, MEDIUM_DATE, END],
        "long date" => &[10, DATE, 3, 0, 0, 0, 0, 0, LONG_DATE, END],
        "short time" => &[12, DATE, 3, 0, 0, 0, 0, 0, SHORT_HOUR, TIME_SEP, MINUTE_0, END],
        "medium time" => &[17, DATE, 3, 0, 0, 0, 0, 0, HOUR_12_0, TIME_SEP, MINUTE_0,
            INLINE, 1, b' ', 0, LOCAL_AMPM, END],
        "long time" => &[13, DATE, 3, 0, 0, 0, 0, 0, LONG_TIME, END, 0, 0, 0],
        "true/false" => &[13, NUMBER, 6, 0, 0, 0, BOOL, 0, 0, 0, 0, TRUE_FALSE, END],
        "yes/no" => &[13, NUMBER, 6, 0, 0, 0, BOOL, 0, 0, 0, 0, YES_NO, END],
        "on/off" => &[13, NUMBER, 6, 0, 0, 0, BOOL, 0, 0, 0, 0, ON_OFF, END],
        "fixed" => &[17, NUMBER, 6, 0, 0, 0, 0, 0, 0, 1, 2, ZERO, 1, DECIMAL, ZERO, 2, END],
        "standard" => &[17, NUMBER, 6, 0, 0, 0, GROUP, 0, 0, 1, 2, ZERO, 1, DECIMAL, ZERO, 2, END],
        "percent" => &[21, NUMBER, 6, 0, 0, 0, PERCENT, 1, 0, 1, 2, ZERO, 1, DECIMAL,
            ZERO, 2, INLINE, 1, b'%', 0, END],
        "scientific" => &[19, NUMBER, 6, 0, 0, 0, SCIENTIFIC, 0, 0, 1, 2,
            ZERO, 1, DECIMAL, ZERO, 2, E_PLUS, 2, END],
        "currency" => &[38, NUMBER, 6, 18, 0, 0,
            GROUP, 0xcc, 0, 1, 2, CURRENCY, ZERO, 1, DECIMAL, ZERO, 2, END,
            GROUP, 0xcc, 0, 1, 2, INLINE, 1, b'(', 0, CURRENCY, ZERO, 1, DECIMAL,
            ZERO, 2, INLINE, 1, b')', 0, END],
        _ => return None,
    })
}

fn byte(n: usize) -> Result<u8, i32> {
    u8::try_from(n).map_err(|_| TYPE_E_BUFFERTOOSMALL)
}

#[derive(Default)]
struct DateScan {
    hour: Option<usize>,
    after_hour: bool,
    wrote_minutes: bool,
}

impl DateScan {
    // Return the number of UTF-16 units consumed, or zero for a literal.
    fn field(&mut self, text: &[u8], out: &mut Vec<u8>, first_day: u8, first_week: u8) -> usize {
        let ch = text[0].to_ascii_lowercase();
        let count = |max| {
            text.iter()
                .take(max)
                .take_while(|c| c.to_ascii_lowercase() == ch)
                .count()
        };
        let mut n = 1;
        let code = match ch {
            b'/' => DATE_SEP,
            b':' => TIME_SEP,
            b'c' => GENERAL_DATE,
            b'q' => QUARTER,
            b'd' => {
                self.after_hour = false;
                n = count(7);
                DAY + n as u8 - 1
            }
            b'h' => {
                self.hour = Some(out.len());
                self.after_hour = true;
                n = count(2);
                HOUR + n as u8 - 1
            }
            b'm' => {
                n = count(4);
                // Only the first m/mm after an hour denotes minutes.
                if n <= 2 && self.after_hour && !self.wrote_minutes {
                    self.wrote_minutes = true;
                    MINUTE + n as u8 - 1
                } else {
                    MONTH + n as u8 - 1
                }
            }
            b'n' | b's' => {
                n = count(2);
                (if ch == b'n' { MINUTE } else { SECOND }) + n as u8 - 1
            }
            b'y' => {
                n = count(4);
                if n == 3 {
                    n = 2;
                } // yyy is yy followed by day of year.
                YEAR_DAY + n as u8 - 1
            }
            b't' if count(5) == 5 => {
                n = 5;
                LONG_TIME
            }
            b'w' => {
                n = count(2);
                if n == 1 {
                    out.extend([WEEKDAY, first_day]);
                } else {
                    out.extend([WEEK, first_day, first_week]);
                }
                return n;
            }
            b'a' => {
                let upper = text[0] == b'A';
                let starts = |s: &[u8]| {
                    text.get(..s.len())
                        .is_some_and(|part| part.eq_ignore_ascii_case(s))
                };
                let code = if starts(b"am/pm") {
                    n = 5;
                    if upper {
                        AM_PM
                    } else {
                        AM_PM_LOWER
                    }
                } else if starts(b"a/p") {
                    n = 3;
                    if upper {
                        A_P
                    } else {
                        A_P_LOWER
                    }
                } else if starts(b"ampm") {
                    n = 4;
                    if upper {
                        LOCAL_AMPM
                    } else {
                        LOCAL_AMPM_ALT
                    }
                } else {
                    return 0;
                };
                if let Some(index) = self.hour.take() {
                    out[index] += HOUR_12 - HOUR;
                }
                code
            }
            _ => return 0,
        };
        out.push(code);
        n
    }
}

fn tokenize(pattern: &[u16], first_day: i32, first_week: i32) -> Result<Vec<u8>, i32> {
    if !(0..=7).contains(&first_day) || !(0..=3).contains(&first_week) {
        return Err(E_INVALIDARG);
    }
    if pattern.is_empty() {
        return Ok(vec![0]);
    }
    if pattern.len() <= "general number".len() {
        if let Some(tokens) = named(&String::from_utf16_lossy(pattern).to_ascii_lowercase()) {
            return Ok(tokens.to_vec());
        }
    }
    // A token position is measured in WCHARs. Only ASCII units have a
    // special meaning; the original UTF-16 stays intact for COPY.
    let text: Vec<u8> = pattern
        .iter()
        .map(|&c| u8::try_from(c).unwrap_or(0xff))
        .collect();
    let mut out = vec![0, UNKNOWN, 6, 0, 0, 0, 0, 0, 0, 0, 0];
    let mut section = 0;
    let mut head = 6;
    let mut decimal = false;
    let mut date = DateScan::default();
    let mut copying = false;
    let mut i = 0;
    while i < text.len() {
        // Reserve the final END. No offset or run length can wrap.
        if out.len() >= 255 {
            return Err(TYPE_E_BUFFERTOOSMALL);
        }
        let extend = std::mem::take(&mut copying);
        let ch = text[i];
        let kind = out[1];
        let inferred = kind == UNKNOWN && section == 0;
        match ch {
            b';' => {
                while text.get(i) == Some(&b';') {
                    section += 1;
                    if section > 3 {
                        return Err(E_INVALIDARG);
                    }
                    i += 1;
                }
                if i < text.len() {
                    out.push(END);
                    head = out.len();
                    out[2 + section] = byte(head)?;
                    out.extend([0; 5]);
                    decimal = false;
                    date = DateScan::default();
                }
            }
            b'\\' => {
                i += 1;
                if i < text.len() {
                    out.extend([COPY, byte(i)?, 1]);
                    i += 1;
                    copying = true;
                }
            }
            b'"' => {
                i += 1;
                let start = i;
                while i < text.len() && text[i] != b'"' {
                    i += 1;
                }
                if start < i {
                    out.extend([COPY, byte(start)?, byte(i - start)?]);
                }
                i += usize::from(i < text.len());
            }
            b'0' | b'#' | b'@' | b'&'
                if inferred
                    || (kind == NUMBER && matches!(ch, b'0' | b'#'))
                    || (kind == STRING && matches!(ch, b'@' | b'&')) =>
            {
                let (ty, code) = match ch {
                    b'0' => (NUMBER, ZERO),
                    b'#' => (NUMBER, OPTIONAL),
                    b'@' => (STRING, SPACE),
                    _ => (STRING, SKIP),
                };
                out[1] = ty;
                let start = i;
                while text.get(i) == Some(&ch) {
                    i += 1;
                }
                let len = byte(i - start)?;
                let field = head + 3 + usize::from(decimal);
                out[field] = out[field].checked_add(len).ok_or(TYPE_E_BUFFERTOOSMALL)?;
                out.extend([code, len]);
            }
            b'<' | b'>' | b'!' if inferred || kind == STRING => {
                out[1] = STRING;
                out[head] |= match ch {
                    b'<' => LOWER,
                    b'>' => UPPER,
                    _ => RTL,
                };
                i += 1;
            }
            b'.' if (inferred || kind == NUMBER) && !decimal => {
                out[1] = NUMBER;
                decimal = true;
                out.push(DECIMAL);
                i += 1;
            }
            b',' if kind == NUMBER => {
                out[head] |= GROUP;
                i += 1;
            }
            b'e' | b'E' if kind == NUMBER && matches!(text.get(i + 1), Some(b'+' | b'-')) => {
                let code = match (ch, text[i + 1]) {
                    (b'E', b'+') => E_PLUS,
                    (b'E', _) => E_MINUS,
                    (b'e', b'+') => SMALL_E_PLUS,
                    _ => SMALL_E_MINUS,
                };
                i += 2;
                let mut zeros = 0;
                while matches!(text.get(i), Some(b'0' | b'#')) {
                    zeros += usize::from(text[i] == b'0');
                    i += 1;
                }
                out[head] |= SCIENTIFIC;
                out.extend([code, byte(zeros)?]);
            }
            _ => {
                if inferred || kind == DATE {
                    let n = date.field(&text[i..], &mut out, first_day as u8, first_week as u8);
                    if n != 0 {
                        out[1] = DATE;
                        i += n;
                        continue;
                    }
                }
                if kind == NUMBER && ch == b'%' {
                    out[head] |= PERCENT;
                }
                if extend {
                    let len = out.last_mut().ok_or(E_INVALIDARG)?;
                    *len = len.checked_add(1).ok_or(TYPE_E_BUFFERTOOSMALL)?;
                } else {
                    out.extend([COPY, byte(i)?, 1]);
                }
                copying = true;
                i += 1;
            }
        }
    }
    out.push(END);
    out[0] = byte(out.len())?;
    Ok(out)
}

// Snapshot the pattern before modifying the token buffer. This keeps COPY
// offsets in UTF-16 units even for an odd guest address or a lone surrogate.
fn checked_pattern(pattern: *const u16) -> Result<Vec<u16>, i32> {
    if pattern.is_null() {
        return Ok(Vec::new());
    }
    let bytes = crate::kernel32::memory::read_terminated_bytes::<2>(
        pattern as usize,
        crate::strings::DEFAULT_MAX_STR_LEN,
    )
    .map_err(|_| E_INVALIDARG)?;
    Ok(bytes
        .chunks_exact(2)
        .map(|u| u16::from_le_bytes([u[0], u[1]]))
        .collect())
}

fn writable<T>(p: *mut T) -> bool {
    !p.is_null()
        && crate::kernel32::memory::inaccessible(p as usize, std::mem::size_of::<T>(), true)
            .is_none()
}

// VariantCopyInd follows scalar pointers and can copy a BSTR by its
// byte-length prefix. Check the exact extents before conversion, including
// a nested VT_VARIANT reference. SAFEARRAY, IRecordInfo and COM object
// contents remain the responsibility of their respective implementations.
pub(super) unsafe fn readable_scalar_variant(mut input: *const u8) -> bool {
    use crate::kernel32::memory::inaccessible;
    for depth in 0..=1 {
        if input.is_null() || inaccessible(input as usize, 24, false).is_some() {
            return false;
        }
        let vt = input.cast::<u16>().read_unaligned();
        if variant_validate_type(vt) != S_OK {
            // Preserve the more specific DISP_E_BADVARTYPE conversion result.
            return true;
        }
        let mut field = input.add(8);
        if vt == (VT_BYREF | VT_VARIANT) {
            if depth != 0 {
                return false;
            }
            input = field.cast::<*const u8>().read_unaligned();
            continue;
        }
        if vt & VT_BYREF != 0 {
            let width = match vt & !VT_BYREF {
                VT_I1 | VT_UI1 => 1,
                VT_I2 | VT_UI2 | VT_BOOL => 2,
                VT_I4 | VT_UI4 | VT_R4 | VT_ERROR | VT_INT | VT_UINT => 4,
                VT_I8 | VT_UI8 | VT_R8 | VT_DATE | VT_CY | VT_BSTR | VT_DISPATCH | VT_UNKNOWN => 8,
                VT_DECIMAL => 16,
                kind if kind & VT_ARRAY != 0 => 8,
                _ => return true,
            };
            field = field.cast::<*const u8>().read_unaligned();
            if field.is_null() || inaccessible(field as usize, width, false).is_some() {
                return false;
            }
        }
        if vt & !VT_BYREF != VT_BSTR {
            return true;
        }
        let data = field.cast::<*const u8>().read_unaligned();
        if data.is_null() {
            return true;
        }
        let Some(prefix) = (data as usize).checked_sub(4) else {
            return false;
        };
        if inaccessible(prefix, 4, false).is_some() {
            return false;
        }
        let size = data.sub(4).cast::<u32>().read_unaligned() as usize;
        return inaccessible(data as usize, size + 2, false).is_none();
    }
    false
}

pub unsafe extern "win64" fn VarTokenizeFormatString(
    pattern: *const u16,
    buffer: *mut u8,
    capacity: i32,
    first_day: i32,
    first_week: i32,
    _lcid: u32,
    actual: *mut i32,
) -> i32 {
    if buffer.is_null() {
        return E_INVALIDARG;
    }
    let tokens =
        match checked_pattern(pattern).and_then(|text| tokenize(&text, first_day, first_week)) {
            Ok(bytes) => bytes,
            Err(hr) => return hr,
        };
    if capacity < tokens.len() as i32 {
        return TYPE_E_BUFFERTOOSMALL;
    }
    if (!actual.is_null() && !writable(actual))
        || crate::kernel32::memory::inaccessible(buffer as usize, tokens.len(), true).is_some()
    {
        return E_INVALIDARG;
    }
    std::ptr::copy_nonoverlapping(tokens.as_ptr(), buffer, tokens.len());
    if !actual.is_null() {
        actual.write_unaligned(i32::from(tokens[0]));
    }
    S_OK
}

// Decode and validate every section before using guest-provided offsets,
// lengths or digit counts. COPY references the supplied wide format, while
// INLINE includes a byte string and a trailing NUL inside the token block.
enum Part {
    Text(Vec<u16>),
    Field(u8, u8, u8),
}

#[derive(Default)]
struct Section {
    flags: u8,
    whole: usize,
    fractional: usize,
    min_whole: usize,
    min_fractional: usize,
    parts: Vec<Part>,
}

impl Section {
    fn decode(kind: u8, bytes: &[u8], pattern: &[u16]) -> Result<Self, i32> {
        let header = bytes.get(..5).ok_or(E_INVALIDARG)?;
        let mut result = Self {
            flags: header[0],
            ..Self::default()
        };
        let mut cursor = 5;
        let mut decimal = false;
        let mut exponent = false;
        let mut boolean = false;
        loop {
            let code = *bytes.get(cursor).ok_or(E_INVALIDARG)?;
            cursor += 1;
            if code == END {
                // Wine's named Long Time has zero padding after END.
                if bytes[cursor..].iter().any(|&b| b != 0) {
                    return Err(E_INVALIDARG);
                }
                break;
            }
            if boolean {
                // Boolean fields must terminate the section.
                return Err(E_INVALIDARG);
            }
            let mut next = || {
                let n = *bytes.get(cursor).ok_or(E_INVALIDARG)?;
                cursor += 1;
                Ok::<_, i32>(n)
            };
            let mut a = 0;
            let mut b = 0;
            match code {
                COPY => {
                    let pos = next()? as usize;
                    let len = next()? as usize;
                    let slice = pattern.get(pos..pos + len).ok_or(E_INVALIDARG)?;
                    result.parts.push(Part::Text(slice.to_vec()));
                    continue;
                }
                INLINE => {
                    let len = next()? as usize;
                    let slice = bytes.get(cursor..cursor + len).ok_or(E_INVALIDARG)?;
                    if bytes.get(cursor + len) != Some(&0) || slice.contains(&0) {
                        return Err(E_INVALIDARG);
                    }
                    result
                        .parts
                        .push(Part::Text(slice.iter().map(|&x| u16::from(x)).collect()));
                    cursor += len + 1;
                    continue;
                }
                ZERO | OPTIONAL if kind == NUMBER => {
                    a = next()?;
                    if a == 0 {
                        return Err(E_INVALIDARG);
                    }
                    if decimal {
                        result.fractional += a as usize;
                        if code == ZERO {
                            result.min_fractional = result.fractional;
                        }
                    } else {
                        result.whole += a as usize;
                        if code == ZERO || result.min_whole != 0 {
                            result.min_whole += a as usize;
                        }
                    }
                }
                DECIMAL if kind == NUMBER && !decimal => decimal = true,
                E_PLUS..=SMALL_E_MINUS if kind == NUMBER => {
                    a = next()?;
                    exponent = true;
                }
                CURRENCY if kind == NUMBER => {}
                TRUE_FALSE..=ON_OFF if kind == NUMBER => boolean = true,
                SPACE | SKIP if kind == STRING => {
                    a = next()?;
                    if a == 0 {
                        return Err(E_INVALIDARG);
                    }
                    result.whole += a as usize;
                }
                WEEKDAY | WEEK if kind == DATE => {
                    a = next()?;
                    if code == WEEK {
                        b = next()?;
                    }
                    if a > 7 || b > 3 {
                        return Err(E_INVALIDARG);
                    }
                }
                TIME_SEP..=MEDIUM_DATE
                | MONTH..=YEAR_2
                | YEAR_4
                | MINUTE..=HOUR_12_0
                | SHORT_HOUR
                | LOCAL_AMPM..=A_P_LOWER
                    if kind == DATE => {}
                _ => return Err(E_INVALIDARG),
            }
            result.parts.push(Part::Field(code, a, b));
        }

        let valid_flags = match kind {
            NUMBER => PERCENT | SCIENTIFIC | GROUP | BOOL,
            STRING => LOWER | UPPER | RTL,
            _ => 0,
        };
        if result.whole != header[3] as usize
            || result.fractional != header[4] as usize
            || result.flags & !valid_flags != 0
            || (kind == NUMBER
                && ((result.flags & SCIENTIFIC != 0) != exponent
                    || (result.flags & BOOL != 0) != boolean
                    || !matches!(header[1], 0 | 1 | 0xcc)
                    || header[2] != 0))
        {
            return Err(E_INVALIDARG);
        }
        Ok(result)
    }
}

struct Format {
    kind: u8,
    sections: [Option<Section>; 4],
}

impl Format {
    fn decode(tokens: &[u8], pattern: &[u16]) -> Result<Self, i32> {
        let kind = *tokens.get(1).ok_or(E_INVALIDARG)?;
        if !matches!(kind, UNKNOWN | NUMBER | STRING | DATE) {
            return Err(E_INVALIDARG);
        }
        let offsets = match tokens.get(2) {
            Some(3) if kind == DATE => &tokens[2..3],
            Some(6) => tokens.get(2..6).ok_or(E_INVALIDARG)?,
            _ => return Err(E_INVALIDARG),
        };
        let mut sections = [None, None, None, None];
        let mut end = tokens.len();
        for (index, &offset) in offsets.iter().enumerate().rev() {
            if offset != 0 {
                let bytes = tokens.get(offset as usize..end).ok_or(E_INVALIDARG)?;
                sections[index] = Some(Section::decode(kind, bytes, pattern)?);
                end = offset as usize;
            }
        }
        Ok(Self { kind, sections })
    }

    fn section(&self, index: usize) -> Result<&Section, i32> {
        self.sections[index]
            .as_ref()
            .or(self.sections[0].as_ref())
            .ok_or(E_INVALIDARG)
    }
}

// All conversions go through the existing Automation implementation, which
// also owns VT_BYREF handling. A successful BSTR result transfers ownership.
unsafe fn converted(input: *const u8, lcid: u32, flags: u16, vt: u16) -> Result<[u8; 24], i32> {
    let mut value = [0; 24];
    let hr = VariantChangeTypeEx(value.as_mut_ptr(), input, lcid, flags, vt);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(value)
    }
}

unsafe fn as_bstr(input: *const u8, lcid: u32, flags: u16) -> Result<*mut u16, i32> {
    let value = converted(input, lcid, flags, VT_BSTR)?;
    Ok(value.as_ptr().add(8).cast::<*mut u16>().read_unaligned())
}

unsafe fn text_input(input: *const u8, lcid: u32) -> Result<Vec<u16>, i32> {
    let bstr = as_bstr(input, lcid, 4 /* VARIANT_NOUSEROVERRIDE */)?;
    let text = wide_vec_unaligned(bstr);
    SysFreeString(bstr);
    Ok(text)
}

fn render_string(
    format: &Format,
    mut input: Vec<u16>,
    loc: &ResolvedLocale,
) -> Result<Vec<u16>, i32> {
    let section = format.section(usize::from(input.is_empty()))?;
    let upper = section.flags & (UPPER | LOWER) == UPPER;
    // Consume WCHARs individually. A case mapping that expands must
    // not change the number of cells available to the format.
    for unit in &mut input {
        *unit = case_map_unit_icu(&loc.icu_id, *unit, upper);
    }
    let mut src = &input[..];
    let mut blanks = section.whole.saturating_sub(src.len());
    let mut output = Vec::new();
    // As in Wine, ! is tokenized but does not reverse the string.
    for part in &section.parts {
        match part {
            Part::Text(literal) => output.extend_from_slice(literal),
            &Part::Field(code, count, _) => {
                let mut n = count as usize;
                if code == SPACE {
                    let pad = n.min(blanks);
                    blanks -= pad;
                    n -= pad;
                    output.extend(std::iter::repeat_n(32, pad));
                }
                let copied = n.min(src.len());
                output.extend_from_slice(&src[..copied]);
                src = &src[copied..];
                if code == SPACE {
                    output.extend(std::iter::repeat_n(32, n - copied));
                }
            }
        }
    }
    output.extend_from_slice(src);
    Ok(output)
}

// Keep a decimal significand throughout rendering. Passing I8/UI8 or CY
// through f64 here would silently change the last few displayed digits.
#[derive(Default)]
struct Number {
    negative: bool,
    digits: Vec<u8>,
    point: i64,
}

impl Number {
    fn parse(text: &str, lcid: u32) -> Result<Self, i32> {
        let mut normalized = normalize_automation_number(text, lcid)?;
        if let Some(radix) = parse_ole_radix_i128(&normalized) {
            normalized = radix?.to_string();
        }
        let negative = normalized.starts_with('-');
        let magnitude = normalized.trim_start_matches('-');
        let (mantissa, power) = if let Some((m, e)) = magnitude.split_once(['e', 'E']) {
            (m, e.parse::<i32>().map_err(|_| DISP_E_OVERFLOW)?)
        } else {
            (magnitude, 0)
        };
        let before = mantissa.find('.').unwrap_or(mantissa.len());
        let digits: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).collect();
        let Some(start) = digits.iter().position(|&digit| digit != b'0') else {
            return Ok(Self::default());
        };
        let point = before as i64 - start as i64 + i64::from(power);
        Ok(Self {
            negative,
            digits: digits[start..].to_vec(),
            point,
        })
    }

    fn rounded(&self, section: &Section) -> Result<(Vec<u8>, Vec<u8>, i64), i32> {
        let sci = section.flags & SCIENTIFIC != 0;
        let mut point = self.point;
        if section.flags & PERCENT != 0 && !self.digits.is_empty() {
            point += 2;
        }
        let mut exponent = 0;
        if sci && !self.digits.is_empty() {
            exponent = point - section.whole as i64;
            point = section.whole as i64;
        }
        // Bound expansion of an arbitrary BSTR exponent before allocating.
        // A double has at most 309 integral digits, plus two for percent.
        if point > i64::from(f64::MAX_10_EXP) + 3 {
            return Err(DISP_E_OVERFLOW);
        }
        let mut whole = point.max(0) as usize;
        let mut scaled = vec![b'0'; whole + section.fractional + 1];
        let shift = (-point).max(0) as usize;
        for (slot, &digit) in scaled.iter_mut().skip(shift).zip(&self.digits) {
            *slot = digit;
        }
        if scaled.pop().is_some_and(|d| d >= b'5') {
            let mut carry = true;
            for digit in scaled.iter_mut().rev() {
                if *digit < b'9' {
                    *digit += 1;
                    carry = false;
                    break;
                }
                *digit = b'0';
            }
            if carry {
                if sci {
                    if let Some(first) = scaled.first_mut() {
                        *first = b'1';
                    }
                    exponent += 1;
                } else {
                    scaled.insert(0, b'1');
                    whole += 1;
                }
            }
        }
        let mut fractional = scaled.split_off(whole);
        while fractional.len() > section.min_fractional && fractional.last() == Some(&b'0') {
            fractional.pop();
        }
        let mut padded = vec![b'0'; section.min_whole.saturating_sub(scaled.len())];
        padded.extend(scaled);
        Ok((padded, fractional, exponent))
    }
}

fn render_number(
    format: &Format,
    number: &Number,
    empty: bool,
    loc: &ResolvedLocale,
) -> Result<Vec<u16>, i32> {
    let index = if empty {
        3
    } else if number.negative {
        1
    } else if number.digits.is_empty() {
        2
    } else {
        0
    };
    let section = format.section(index)?;
    let mut sign = number.negative && format.sections[1].is_none();
    let (whole, fraction, exponent) = number.rounded(section)?;
    let mut integers = &whole[..];
    let mut decimals = &fraction[..];
    let mut remaining = section.whole;
    let mut after_point = false;
    let group = (section.flags & GROUP != 0).then(|| locale_value(loc, 0x0f, ","));
    let mut output = Vec::new();
    for part in &section.parts {
        let (code, n) = match part {
            Part::Text(text) => {
                output.extend_from_slice(text);
                continue;
            }
            &Part::Field(code, n, _) => (code, n as usize),
        };
        if sign && matches!(code, ZERO | OPTIONAL | DECIMAL) {
            output.extend(locale_value(loc, 0x51, "-").encode_utf16());
            sign = false;
        }
        match code {
            DECIMAL => {
                output.extend(locale_value(loc, 0x0e, ".").encode_utf16());
                after_point = true;
            }
            CURRENCY => output.extend(locale_value(loc, 0x14, "$").encode_utf16()),
            ZERO | OPTIONAL if after_point => {
                let digits = n.min(decimals.len());
                output.extend(decimals[..digits].iter().map(|&d| u16::from(d)));
                decimals = &decimals[digits..];
            }
            ZERO | OPTIONAL => {
                remaining -= n; // verified against the header by Section::decode
                while integers.len() > remaining {
                    output.push(u16::from(integers[0]));
                    integers = &integers[1..];
                    if let Some(group) = &group {
                        if !integers.is_empty() && integers.len() % 3 == 0 {
                            output.extend(group.encode_utf16());
                        }
                    }
                }
            }
            E_PLUS..=SMALL_E_MINUS => {
                output.push(u16::from(if code < SMALL_E_PLUS { b'E' } else { b'e' }));
                if exponent < 0 {
                    output.push(u16::from(b'-'));
                } else if matches!(code, E_PLUS | SMALL_E_PLUS) {
                    output.push(u16::from(b'+'));
                }
                output.extend(format!("{:0n$}", exponent.unsigned_abs()).encode_utf16());
            }
            TRUE_FALSE | YES_NO | ON_OFF => {
                let style = match code {
                    YES_NO => VAR_BOOLYESNO,
                    ON_OFF => VAR_BOOLONOFF,
                    _ => VAR_LOCALBOOL,
                };
                output.extend(
                    automation_bool_text(loc.lcid, style, !number.digits.is_empty()).encode_utf16(),
                );
            }
            _ => return Err(E_INVALIDARG),
        }
    }
    Ok(output)
}

fn first_weekday(loc: &ResolvedLocale, day: u8) -> i64 {
    if day == 0 {
        // NLS numbers Monday as zero; SYSTEMTIME numbers Sunday as zero.
        (locale_value(loc, 0x100c, "6").parse::<i64>().unwrap_or(6) + 1) % 7
    } else {
        i64::from(day - 1)
    }
}

fn week_of_year(loc: &ResolvedLocale, date: &[u16; 9], day: u8, week: u8) -> i64 {
    let first = first_weekday(loc, day);
    let rule = if week == 0 {
        // NLS: week containing Jan 1, first full week, first four days.
        match locale_value(loc, 0x100d, "0").as_str() {
            "1" => 3,
            "2" => 2,
            _ => 1,
        }
    } else {
        week
    };
    let start = |year| {
        let jan = days_from_civil(year, 1, 1);
        let offset = (jan + 4 - first).rem_euclid(7);
        let skip = (rule == 2 && offset > 3) || (rule == 3 && offset != 0);
        jan - offset + if skip { 7 } else { 0 }
    };
    let year = i64::from(date[0]);
    let current = days_from_civil(year, 1, 1) + i64::from(date[8]) - 1;
    let mut base = start(year);
    if current < base {
        base = start(year - 1);
    }
    (current - base) / 7 + 1
}

fn calendar_name(loc: &ResolvedLocale, date: &[u16; 9], code: u8) -> Result<String, i32> {
    let index = match code {
        ABBR_DAY | FULL_DAY => {
            let start = if code == ABBR_DAY { 0x31 } else { 0x2a };
            start + (u32::from(date[2]) + 6) % 7
        }
        ABBR_MONTH | FULL_MONTH => {
            let start = if code == ABBR_MONTH { 0x44 } else { 0x38 };
            start + u32::from(date[1]) - 1
        }
        _ => return Err(E_INVALIDARG),
    };
    locale_info_for(loc, index)
        .filter(|s| !s.is_empty())
        .ok_or(E_INVALIDARG)
}

fn calendar_date(loc: &ResolvedLocale, date: &[u16; 9], short: bool) -> Result<String, i32> {
    // Wine uses the long-date picture for Medium Date as well. Bind
    // month/day names to the requested locale before passing the picture
    // to GetDateFormatW, whose text tokens otherwise default to English.
    let picture = if short {
        locale_value(loc, 0x1f, "M/d/yyyy")
    } else {
        locale_value(loc, 0x20, "dddd, MMMM d, yyyy")
    };
    let mut chars = picture.chars().peekable();
    let mut quoted = false;
    let mut localized = String::new();
    while let Some(c) = chars.next() {
        if c == '\'' {
            quoted = !quoted;
        }
        if quoted || !matches!(c, 'M' | 'd') {
            localized.push(c);
            continue;
        }
        let mut n = 1;
        while chars.next_if_eq(&c).is_some() {
            n += 1;
        }
        if n < 3 {
            localized.extend(std::iter::repeat_n(c, n));
        } else {
            let code = match (c, n) {
                ('M', 3) => ABBR_MONTH,
                ('M', _) => FULL_MONTH,
                (_, 3) => ABBR_DAY,
                _ => FULL_DAY,
            };
            localized.push('\'');
            localized.push_str(&calendar_name(loc, date, code)?.replace('\'', "''"));
            localized.push('\'');
        }
    }
    let picture = to_wide_z(&localized);
    let mut buffer = [0u16; 256];
    let len = unsafe {
        GetDateFormatW(
            loc.lcid,
            0,
            date.as_ptr().cast(),
            picture.as_ptr(),
            buffer.as_mut_ptr(),
            256,
        )
    };
    if len <= 0 {
        return Err(E_INVALIDARG);
    }
    Ok(String::from_utf16_lossy(&buffer[..len as usize - 1]))
}

unsafe fn date_input(input: *const u8, vt: u16, lcid: u32, flags: u32) -> Result<f64, i32> {
    match converted(input, lcid, (flags & 8) as u16, VT_DATE) {
        Ok(v) => Ok(v.as_ptr().add(8).cast::<f64>().read_unaligned()),
        Err(hr) if vt == VT_BSTR => {
            // Numeric date serials such as "39697.11" are accepted here
            // even when they do not match a locale's date/time syntax.
            let text = String::from_utf16_lossy(&text_input(input, lcid)?);
            let serial = text.trim_start().parse::<f64>().map_err(|_| hr)?;
            unpack_date(serial).map_err(|_| DISP_E_OVERFLOW)?;
            Ok(serial)
        }
        Err(hr) => Err(hr),
    }
}

fn render_date(
    format: &Format,
    serial: f64,
    empty: bool,
    loc: &ResolvedLocale,
) -> Result<Vec<u16>, i32> {
    let section = format.section(usize::from(empty))?;
    let date = unpack_date(serial)?;
    let [year, month, _, day, hour, minute, second, _, day_of_year] = date;
    let hour12 = (hour + 11) % 12 + 1;
    let pm = hour >= 12;
    let mut output = Vec::new();
    for part in &section.parts {
        let (code, a, b) = match part {
            Part::Text(text) => {
                output.extend_from_slice(text);
                continue;
            }
            &Part::Field(code, a, b) => (code, a, b),
        };
        let text = match code {
            TIME_SEP => locale_value(loc, 0x1e, ":"),
            DATE_SEP => locale_value(loc, 0x1d, "/"),
            GENERAL_DATE => unsafe { format_ole_date(serial, loc.lcid, 0)? },
            SHORT_DATE | MEDIUM_DATE | LONG_DATE => calendar_date(loc, &date, code == SHORT_DATE)?,
            LONG_TIME => {
                let time =
                    (f64::from(hour) * 3600.0 + f64::from(minute) * 60.0 + f64::from(second))
                        / 86_400.0;
                unsafe { format_ole_date(time, loc.lcid, VAR_TIMEVALUEONLY)? }
            }
            QUARTER => ((month - 1) / 3 + 1).to_string(),
            DAY => day.to_string(),
            DAY_0 => format!("{day:02}"),
            ABBR_DAY | FULL_DAY | ABBR_MONTH | FULL_MONTH => calendar_name(loc, &date, code)?,
            WEEKDAY => ((i64::from(date[2]) - first_weekday(loc, a)).rem_euclid(7) + 1).to_string(),
            WEEK => week_of_year(loc, &date, a, b).to_string(),
            MONTH => month.to_string(),
            MONTH_0 => format!("{month:02}"),
            YEAR_DAY => day_of_year.to_string(),
            YEAR_2 => format!("{:02}", year % 100),
            YEAR_4 => year.to_string(),
            MINUTE => minute.to_string(),
            MINUTE_0 => format!("{minute:02}"),
            SECOND => second.to_string(),
            SECOND_0 => format!("{second:02}"),
            HOUR => hour.to_string(),
            HOUR_0 | SHORT_HOUR => format!("{hour:02}"),
            HOUR_12 => hour12.to_string(),
            HOUR_12_0 => format!("{hour12:02}"),
            LOCAL_AMPM | LOCAL_AMPM_ALT => {
                if pm {
                    locale_value(loc, 0x29, "PM")
                } else {
                    locale_value(loc, 0x28, "AM")
                }
            }
            AM_PM => if pm { "PM" } else { "AM" }.to_owned(),
            AM_PM_LOWER => if pm { "pm" } else { "am" }.to_owned(),
            A_P => if pm { "P" } else { "A" }.to_owned(),
            A_P_LOWER => if pm { "p" } else { "a" }.to_owned(),
            _ => return Err(E_INVALIDARG),
        };
        output.extend(text.encode_utf16());
    }
    Ok(output)
}

unsafe fn render(
    input: *const u8,
    vt: u16,
    format: &Format,
    flags: u32,
    lcid: u32,
) -> Result<Vec<u16>, i32> {
    let loc = automation_locale(lcid)?;
    let kind = if format.kind == UNKNOWN {
        match vt {
            VT_DATE => DATE,
            VT_BSTR => STRING,
            VT_I1 | VT_UI1 | VT_I2 | VT_UI2 | VT_I4 | VT_UI4 | VT_I8 | VT_UI8 | VT_INT
            | VT_UINT | VT_R4 | VT_R8 | VT_CY | VT_DECIMAL | VT_BOOL => NUMBER,
            _ => return Err(E_INVALIDARG),
        }
    } else {
        format.kind
    };
    match kind {
        STRING => render_string(format, text_input(input, lcid)?, &loc),
        NUMBER => {
            let number = if vt == VT_EMPTY {
                Number::default()
            } else {
                Number::parse(&String::from_utf16_lossy(&text_input(input, lcid)?), lcid)?
            };
            render_number(format, &number, vt == VT_EMPTY, &loc)
        }
        DATE => render_date(
            format,
            date_input(input, vt, lcid, flags)?,
            vt == VT_EMPTY,
            &loc,
        ),
        _ => Err(E_INVALIDARG),
    }
}

unsafe fn from_tokens(
    input: *const u8,
    pattern: &[u16],
    tokens: &[u8],
    flags: u32,
    out: *mut *mut u16,
    lcid: u32,
) -> i32 {
    let vt = input.cast::<u16>().read_unaligned();
    if vt == VT_NULL {
        return S_OK;
    }
    if tokens != [0] && tokens != [6, GENERAL, 6, 0, 0, 0] {
        let format = match Format::decode(tokens, pattern) {
            Ok(format) => format,
            Err(hr) => return hr,
        };
        match render(input, vt & VT_TYPEMASK, &format, flags, lcid) {
            Ok(result) => {
                let Ok(n) = u32::try_from(result.len()) else {
                    return E_OUTOFMEMORY;
                };
                let bstr = SysAllocStringLen(result.as_ptr(), n);
                if bstr.is_null() {
                    return E_OUTOFMEMORY;
                }
                out.write_unaligned(bstr);
                return S_OK;
            }
            Err(DISP_E_TYPEMISMATCH | DISP_E_OVERFLOW) if flags & VAR_FORMAT_NOSUBSTITUTE == 0 => {}
            Err(hr) => return hr,
        }
    }
    match as_bstr(input, lcid, flags as u16) {
        Ok(bstr) => {
            out.write_unaligned(bstr);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn VarFormatFromTokens(
    input: *const u8,
    pattern: *const u16,
    tokens: *const u8,
    flags: u32,
    out: *mut *mut u16,
    lcid: u32,
) -> i32 {
    if !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    if !readable_scalar_variant(input)
        || tokens.is_null()
        || crate::kernel32::memory::inaccessible(tokens as usize, 1, false).is_some()
    {
        return E_INVALIDARG;
    }
    if input.cast::<u16>().read_unaligned() == VT_NULL {
        return S_OK;
    }
    // This API takes no separate capacity. Only read the byte count
    // declared in the token block (one byte for general conversion).
    let len = usize::from(tokens.read().max(1));
    if crate::kernel32::memory::inaccessible(tokens as usize, len, false).is_some() {
        return E_INVALIDARG;
    }
    let bytes = std::slice::from_raw_parts(tokens, len).to_vec();
    let pattern = match checked_pattern(pattern) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    from_tokens(input, &pattern, &bytes, flags, out, lcid)
}

pub unsafe extern "win64" fn VarFormat(
    input: *const u8,
    pattern: *const u16,
    first_day: i32,
    first_week: i32,
    flags: u32,
    out: *mut *mut u16,
) -> i32 {
    if !writable(out) {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    if !readable_scalar_variant(input) {
        return E_INVALIDARG;
    }
    let pattern = match checked_pattern(pattern) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    match tokenize(&pattern, first_day, first_week) {
        Ok(tokens) => from_tokens(input, &pattern, &tokens, flags, out, LOCALE_USER_DEFAULT),
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn VarFormatDateTime(
    input: *const u8,
    which: i32,
    flags: u32,
    out: *mut *mut u16,
) -> i32 {
    if !readable_scalar_variant(input) || !writable(out) {
        return E_INVALIDARG;
    }
    let name = match which {
        0 => "general date",
        1 => "long date",
        2 => "short date",
        3 => "long time",
        4 => "short time",
        _ => return E_INVALIDARG,
    };
    out.write_unaligned(null_mut());
    let Some(tokens) = named(name) else {
        return E_INVALIDARG;
    };
    from_tokens(input, &[], tokens, flags, out, LOCALE_USER_DEFAULT)
}

// Win64 CURRENCYFMTW. NUMBERFMTW reads the same prefix through NegativeOrder.
#[repr(C)]
struct NlsFormat {
    digits: u32,
    leading: u32,
    grouping: u32,
    decimal: *const u16,
    thousands: *const u16,
    negative: u32,
    positive: u32,
    symbol: *const u16,
}
const _: () = assert!(std::mem::size_of::<NlsFormat>() == 48);

#[derive(Clone, Copy, PartialEq)]
enum Style {
    Number,
    Percent,
    Currency,
}

unsafe fn nls_input(input: *const u8, style: Style) -> Result<String, i32> {
    let vt = input.cast::<u16>().read_unaligned();
    match style {
        Style::Percent => {
            let v = converted(input, LOCALE_USER_DEFAULT, 0, VT_R8)?;
            let percent = v.as_ptr().add(8).cast::<f64>().read_unaligned() * 100.0;
            if !percent.is_finite() {
                return Err(DISP_E_OVERFLOW);
            }
            Ok(automation_real(percent, 15))
        }
        Style::Currency if vt & VT_TYPEMASK == VT_BSTR => {
            // A currency string (including the symbol, grouping and sign)
            // must first round-trip through the four-decimal CY value.
            let v = converted(input, LOCALE_USER_DEFAULT, 0, VT_CY)?;
            let cy = v.as_ptr().add(8).cast::<i64>().read_unaligned();
            Ok(DecVal::from_cy(cy).format_str())
        }
        _ => Ok(String::from_utf16_lossy(&text_input(input, LCID_US)?)),
    }
}

unsafe fn nls_format(
    input: *const u8,
    style: Style,
    digits: i32,
    leading: i32,
    parens: i32,
    grouping: i32,
) -> Result<String, i32> {
    let raw = nls_input(input, style)?;
    let loc = automation_locale(LOCALE_USER_DEFAULT)?;
    let numeric = |field, default: u32| {
        locale_info_for(&loc, field)
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(default)
    };
    let currency = style == Style::Currency;
    let order = match parens {
        -2 if currency => numeric(0x1c, 0),
        -2 => numeric(0x1005, 1),
        -1 => 0,
        _ => 1,
    };
    let decimal = to_wide_z(&locale_value(&loc, 0x0e, "."));
    let group = to_wide_z(&locale_value(&loc, 0x0f, ","));
    let symbol = currency.then(|| to_wide_z(&locale_value(&loc, 0x14, "$")));
    let format = NlsFormat {
        digits: if digits < 0 {
            numeric(0x11, 2)
        } else {
            digits as u32
        },
        leading: if leading == -2 {
            numeric(0x12, 1)
        } else {
            u32::from(leading == -1)
        },
        grouping: match grouping {
            -2 => locale_value(&loc, 0x10, "3;0")
                .trim_end_matches(";0")
                .replace(';', "")
                .parse()
                .unwrap_or(3),
            -1 => 3,
            _ => 0,
        },
        decimal: decimal.as_ptr(),
        thousands: group.as_ptr(),
        negative: order,
        positive: if currency { numeric(0x1b, 0) } else { 0 },
        symbol: symbol.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
    };
    let value = to_wide_z(&raw);
    let mut buffer = [0u16; 256];
    let render = if currency {
        GetCurrencyFormatW
    } else {
        GetNumberFormatW
    };
    let len = render(
        LOCALE_USER_DEFAULT,
        0,
        value.as_ptr(),
        std::ptr::from_ref(&format).cast(),
        buffer.as_mut_ptr(),
        256,
    );
    if len <= 0 {
        return Err(DISP_E_TYPEMISMATCH);
    }
    let mut body = String::from_utf16_lossy(&buffer[..len as usize - 1]);
    if style == Style::Percent {
        let index = body.len() - usize::from(body.ends_with(')'));
        body.insert(index, '%');
    }
    Ok(body)
}

unsafe fn numeric(
    input: *const u8,
    digits: i32,
    leading: i32,
    parens: i32,
    grouping: i32,
    out: *mut *mut u16,
    style: Style,
) -> i32 {
    if !readable_scalar_variant(input) || !writable(out) || digits > 9 {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    match nls_format(input, style, digits, leading, parens, grouping) {
        Ok(text) => automation_text_out(&text, out),
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn VarFormatNumber(
    input: *const u8,
    digits: i32,
    leading: i32,
    parens: i32,
    grouping: i32,
    _flags: u32,
    out: *mut *mut u16,
) -> i32 {
    numeric(input, digits, leading, parens, grouping, out, Style::Number)
}

pub unsafe extern "win64" fn VarFormatPercent(
    input: *const u8,
    digits: i32,
    leading: i32,
    parens: i32,
    grouping: i32,
    _flags: u32,
    out: *mut *mut u16,
) -> i32 {
    numeric(
        input,
        digits,
        leading,
        parens,
        grouping,
        out,
        Style::Percent,
    )
}

pub unsafe extern "win64" fn VarFormatCurrency(
    input: *const u8,
    digits: i32,
    leading: i32,
    parens: i32,
    grouping: i32,
    _flags: u32,
    out: *mut *mut u16,
) -> i32 {
    numeric(
        input,
        digits,
        leading,
        parens,
        grouping,
        out,
        Style::Currency,
    )
}

#[cfg(test)]
mod tests {
    use super::super::{SysAllocString, SysStringLen};
    use super::*;
    use std::ptr::null;

    type NumberFn =
        unsafe extern "win64" fn(*const u8, i32, i32, i32, i32, u32, *mut *mut u16) -> i32;
    type DateFn = unsafe extern "win64" fn(*const u8, i32, u32, *mut *mut u16) -> i32;
    type FormatFn =
        unsafe extern "win64" fn(*const u8, *const u16, i32, i32, u32, *mut *mut u16) -> i32;
    type TokenizeFn =
        unsafe extern "win64" fn(*const u16, *mut u8, i32, i32, i32, u32, *mut i32) -> i32;
    type TokensFn =
        unsafe extern "win64" fn(*const u8, *const u16, *const u8, u32, *mut *mut u16, u32) -> i32;

    macro_rules! registered {
        ($name:ident, $slot:literal, $signature:ty) => {{
            let declared: $signature = $name;
            let ptr = crate::lookup("oleaut32.dll", stringify!($name)).unwrap();
            assert_eq!(ptr, declared as *const ());
            assert_eq!(crate::lookup_ordinal("oleaut32.dll", $slot), Some(ptr));
            std::mem::transmute::<*const (), $signature>(ptr)
        }};
    }

    unsafe fn expect(result: *mut u16, expected: &str) {
        assert!(!result.is_null());
        assert_eq!(crate::strings::from_wide(result), expected);
        assert_eq!(
            SysStringLen(result) as usize,
            expected.encode_utf16().count()
        );
        SysFreeString(result);
    }

    unsafe fn check(input: *const u8, picture: &str, expected: &str) {
        let mut result = null_mut();
        assert_eq!(
            VarFormat(input, to_wide_z(picture).as_ptr(), 0, 0, 0, &mut result),
            S_OK,
            "{picture}"
        );
        expect(result, expected);
    }

    #[test]
    fn format_numeric_abis_unaligned_byref_and_overflow() {
        unsafe {
            let number = registered!(VarFormatNumber, 107, NumberFn);
            let currency = registered!(VarFormatCurrency, 127, NumberFn);
            let percent = registered!(VarFormatPercent, 117, NumberFn);
            let mut input = [0xa5u8; 26];
            let v = input.as_mut_ptr().add(1);
            let mut output = [0x5au8; 10];
            let out = output.as_mut_ptr().add(1).cast::<*mut u16>();
            v.cast::<u16>().write_unaligned(VT_R8);
            v.add(8).cast::<f64>().write_unaligned(-12345.678);
            assert_eq!(number(v, 2, -1, -1, -1, 0, out), S_OK);
            expect(out.read_unaligned(), "(12,345.68)");
            assert_eq!(currency(v, 1, -1, 0, 0, 0, out), S_OK);
            expect(out.read_unaligned(), "-$12345.7");
            v.add(8).cast::<f64>().write_unaligned(-0.745);
            assert_eq!(percent(v, 2, -1, -1, -1, 0, out), S_OK);
            expect(out.read_unaligned(), "(74.50%)");
            v.add(8).cast::<f64>().write_unaligned(0.125);
            assert_eq!(number(v, 2, 0, 0, 0, 0, out), S_OK);
            expect(out.read_unaligned(), ".13");
            v.add(8).cast::<f64>().write_unaligned(-f64::MAX);
            assert_eq!(percent(v, 2, -1, -1, -1, 0, out), DISP_E_OVERFLOW);
            assert!(out.read_unaligned().is_null());
            v.cast::<u16>().write_unaligned(VT_BSTR | VT_BYREF);
            let source = SysAllocString(to_wide_z("$1,234.500").as_ptr());
            v.add(8).cast::<*const *mut u16>().write_unaligned(&source);
            assert_eq!(currency(v, 1, -2, -2, -2, 0, out), S_OK);
            expect(out.read_unaligned(), "$1,234.5");
            expect(source, "$1,234.500");
            assert_eq!(
                (output[0], output[9], input[0], input[25]),
                (0x5a, 0x5a, 0xa5, 0xa5)
            );
            for f in [number, currency, percent] {
                assert_eq!(f(null(), 0, 0, 0, 0, 0, out), E_INVALIDARG);
                assert_eq!(f(v, 10, 0, 0, 0, 0, out), E_INVALIDARG);
                assert_eq!(f(v, 0, 0, 0, 0, 0, null_mut()), E_INVALIDARG);
            }
        }
    }

    #[test]
    fn format_numeric_sections_precision_and_significant_digits() {
        unsafe {
            let mut input = [0u8; 24];
            let v = input.as_mut_ptr();
            v.cast::<u16>().write_unaligned(VT_R8);
            for (value, picture, expected) in [
                (1.0, "General Number", "1"),
                (1.0, "#00##00#0", "00000001"),
                (1.0, "00\\c\\o\\p\\y", "01copy"),
                (0.0, "#.#", "."),
                (0.0, "on/off", "Off"),
                (1.0, "YES/no", "Yes"),
                (0.0, "Scientific", "0.00E+00"),
                (0.15, "Percent", "15.00%"),
                (0.0, "Percent", "0.00%"),
                (-1234.567, "Currency", "($1,234.57)"),
                (-1.0, "\"pos\";\"neg\";\"zero\"", "neg"),
                (0.0, "0.00;;\"nil\"", "nil"),
                (-123.0, "0.00;(0.00)", "(123.00)"),
                (123456789.0, "###, ###, ###", "123, 456, 789"),
                (0.00000008, "#0.#0#0#0#0#0", "0.0000000800"),
                (0.0049, "#.##", "."),
                (0.0099, "#.##", ".01"),
                (-0.1, ".#", "-.1"),
                (9.9999999, "#0.000000", "10.000000"),
                (1.73245, "0.0000E+000", "1.7325E+000"),
                (0.0021e-11, "00##.0000e-0", "2100.0000e-17"),
                (47.11, ".0000E+0", ".4711E+2"),
                (29.123456789, "0.#####E-#0#0", "2.91235E01"),
            ] {
                v.add(8).cast::<f64>().write_unaligned(value);
                check(v, picture, expected);
            }
            v.cast::<u16>().write_unaligned(VT_UI8);
            v.add(8).cast::<u64>().write_unaligned(u64::MAX);
            check(v, "#,##0", "18,446,744,073,709,551,615");
            v.cast::<u16>().write_unaligned(VT_BOOL | VT_BYREF);
            let truth = -1i16;
            v.add(8).cast::<*const i16>().write_unaligned(&truth);
            check(v, "True/False", "True");
        }
    }

    #[test]
    fn format_token_layout_capacity_and_unaligned_roundtrip() {
        unsafe {
            let tokenize = registered!(VarTokenizeFormatString, 140, TokenizeFn);
            let use_tokens = registered!(VarFormatFromTokens, 139, TokensFn);
            let mut bytes = [0xcdu8; 19];
            let buffer = bytes.as_mut_ptr().add(1);
            let mut size = [0xaau8; 6];
            let actual = size.as_mut_ptr().add(1).cast::<i32>();
            let mut pattern = [0u8; 11];
            let fmt = pattern.as_mut_ptr().add(1).cast::<u16>();
            for (i, ch) in "0.00".encode_utf16().enumerate() {
                fmt.add(i).write_unaligned(ch);
            }
            assert_eq!(
                tokenize(fmt, buffer, 16, 0, 0, LCID_US, actual),
                TYPE_E_BUFFERTOOSMALL
            );
            assert_eq!(bytes, [0xcd; 19]);
            assert_eq!(tokenize(fmt, buffer, 17, 1, 1, LCID_US, actual), S_OK);
            assert_eq!(actual.read_unaligned(), 17);
            assert_eq!((size[0], size[5]), (0xaa, 0xaa));
            assert_eq!(
                bytes,
                [0xcd, 17, 2, 6, 0, 0, 0, 0, 0, 0, 1, 2, 0x34, 1, 0x36, 0x34, 2, 2, 0xcd]
            );

            // Consume the copied binary directly, with no source pattern.
            let copied = bytes[1..18].to_vec();
            let mut input = [0u8; 24];
            let v = input.as_mut_ptr();
            v.cast::<u16>().write_unaligned(VT_BSTR);
            let source = SysAllocString(to_wide_z("6,90").as_ptr());
            v.add(8).cast::<*mut u16>().write_unaligned(source);
            let mut out = null_mut();
            for (locale, expected) in [(LCID_US, "690.00"), (0x407, "6,90")] {
                assert_eq!(
                    use_tokens(v, null(), copied.as_ptr(), 0, &mut out, locale),
                    S_OK
                );
                expect(out, expected);
            }
            SysFreeString(source);
            assert_eq!(tokenize(null(), buffer, 1, 0, 0, LCID_US, actual), S_OK);
            assert_eq!((buffer.read(), actual.read_unaligned()), (0, 0));
            assert_eq!(tokenize(fmt, buffer, 17, -1, 0, 0, actual), E_INVALIDARG);
            assert_eq!(tokenize(fmt, buffer, 17, 0, 4, 0, actual), E_INVALIDARG);
            assert_eq!(tokenize(fmt, null_mut(), 17, 0, 0, 0, actual), E_INVALIDARG);
        }
    }

    #[test]
    fn format_rejects_truncated_or_inconsistent_token_streams() {
        unsafe {
            let mut input = [0u8; 24];
            let v = input.as_mut_ptr();
            v.cast::<u16>().write_unaligned(VT_I4);
            let mut out = std::ptr::dangling_mut();
            for bad in [
                &[1u8][..],
                &[3, NUMBER, 99],
                &[6, NUMBER, 6, 5, 0, 0],
                &[12, NUMBER, 6, 0, 0, 0, 0, 0, 0, 0, 0, ZERO],
                &[14, NUMBER, 6, 0, 0, 0, 0, 0, 0, 0, 0, ZERO, 3, END],
                &[15, STRING, 6, 0, 0, 0, 0, 0, 0, 0, 0, COPY, 1, 5, END],
                &[15, STRING, 6, 0, 0, 0, 0, 0, 0, 0, 0, INLINE, 1, b'!', END],
                &[12, DATE, 3, 0, 0, 0, 0, 0, WEEK, 8, 4, END],
            ] {
                assert_eq!(
                    VarFormatFromTokens(v, null(), bad.as_ptr(), 0, &mut out, LCID_US),
                    E_INVALIDARG
                );
                assert!(out.is_null());
            }
            let long = to_wide_z(&"0".repeat(256));
            assert_eq!(
                VarFormat(v, long.as_ptr(), 1, 1, 0, &mut out),
                TYPE_E_BUFFERTOOSMALL
            );
            assert_eq!(
                VarFormat(v, to_wide_z("0;;;;").as_ptr(), 1, 1, 0, &mut out),
                E_INVALIDARG
            );
            assert_eq!(
                VarFormatFromTokens(v, null(), null(), 0, &mut out, 0),
                E_INVALIDARG
            );
            assert_eq!(
                VarFormatFromTokens(v, null(), null(), 0, null_mut(), 0),
                E_INVALIDARG
            );
        }
    }

    #[test]
    fn format_rejects_unmapped_pattern_tokens_and_outputs_without_writing_the_buffer() {
        unsafe {
            let mut input = [0u8; 24];
            input.as_mut_ptr().cast::<u16>().write_unaligned(VT_I4);
            let mut out = std::ptr::dangling_mut();
            let mut tokens = [0x5au8; 64];
            let valid = to_wide_z("0.00");
            assert_eq!(
                VarFormat(input.as_ptr(), std::ptr::dangling(), 0, 0, 0, &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());
            assert_eq!(
                VarFormatFromTokens(
                    input.as_ptr(),
                    null(),
                    std::ptr::dangling(),
                    0,
                    &mut out,
                    LCID_US
                ),
                E_INVALIDARG
            );
            assert_eq!(
                VarTokenizeFormatString(
                    valid.as_ptr(),
                    tokens.as_mut_ptr(),
                    64,
                    0,
                    0,
                    LCID_US,
                    std::ptr::dangling_mut()
                ),
                E_INVALIDARG
            );
            assert_eq!(tokens, [0x5a; 64]);
            assert_eq!(
                VarTokenizeFormatString(
                    valid.as_ptr(),
                    std::ptr::dangling_mut(),
                    64,
                    0,
                    0,
                    LCID_US,
                    null_mut()
                ),
                E_INVALIDARG
            );
            assert_eq!(
                VarFormatDateTime(input.as_ptr(), 0, 0, std::ptr::dangling_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                VarFormatNumber(std::ptr::dangling(), 2, -1, -1, -1, 0, &mut out),
                E_INVALIDARG
            );
        }
    }

    #[test]
    fn format_checks_scalar_references_and_bstr_prefixes_before_coercion() {
        unsafe {
            let mut input = [0u8; 26];
            let v = input.as_mut_ptr().add(1);
            let ptr = v.add(8).cast::<*const u8>();
            let mut result = null_mut();
            for vt in [
                VT_I1, VT_I2, VT_UI4, VT_DATE, VT_CY, VT_R8, VT_DECIMAL, VT_VARIANT, VT_BSTR,
            ] {
                v.cast::<u16>().write_unaligned(vt | VT_BYREF);
                ptr.write_unaligned(std::ptr::dangling());
                assert_eq!(VarFormat(v, null(), 0, 0, 0, &mut result), E_INVALIDARG);
                assert!(result.is_null());
            }
            // A mapped pointer slot can still contain an unreadable BSTR.
            let mut text: *const u16 = std::ptr::dangling();
            ptr.write_unaligned(std::ptr::addr_of!(text).cast());
            assert_eq!(VarFormatNumber(v, 0, 0, 0, 0, 0, &mut result), E_INVALIDARG);
            v.cast::<u16>().write_unaligned(VT_BSTR);
            ptr.write_unaligned(text.cast());
            assert_eq!(VarFormat(v, null(), 0, 0, 0, &mut result), E_INVALIDARG);

            let mut nested = [0u8; 25];
            let inner = nested.as_mut_ptr().add(1);
            v.cast::<u16>().write_unaligned(VT_VARIANT | VT_BYREF);
            ptr.write_unaligned(inner);
            inner.cast::<u16>().write_unaligned(VT_BYREF | VT_BSTR);
            inner
                .add(8)
                .cast::<*const *const u16>()
                .write_unaligned(std::ptr::addr_of!(text));
            assert_eq!(VarFormat(v, null(), 0, 0, 0, &mut result), E_INVALIDARG);
            let payload = [65u16, 0, 66];
            let source = SysAllocStringLen(payload.as_ptr(), payload.len() as u32);
            text = source;
            assert_eq!(VarFormat(v, null(), 0, 0, 0, &mut result), S_OK);
            assert_ne!(result.cast_const(), text);
            assert_eq!(SysStringLen(result), payload.len() as u32);
            assert_eq!(result.cast::<[u16; 3]>().read_unaligned(), payload);
            SysFreeString(result);
            SysFreeString(source);
            inner.cast::<u16>().write_unaligned(VT_BYREF | VT_VARIANT);
            inner.add(8).cast::<*const u8>().write_unaligned(v);
            assert_eq!(VarFormat(v, null(), 0, 0, 0, &mut result), E_INVALIDARG);
            assert!(result.is_null());
            let mut number = [0u8; 5];
            let scalar = number.as_mut_ptr().add(1);
            scalar.cast::<i32>().write_unaligned(-42);
            inner.cast::<u16>().write_unaligned(VT_BYREF | VT_I4);
            inner.add(8).cast::<*const u8>().write_unaligned(scalar);
            assert_eq!(VarFormatNumber(v, 0, -1, 0, 0, 0, &mut result), S_OK);
            expect(result, "-42");
        }
    }

    #[test]
    fn format_string_substitution_padding_literals_and_nulls() {
        unsafe {
            let apply = registered!(VarFormat, 87, FormatFn);
            let mut input = [0u8; 24];
            let v = input.as_mut_ptr();
            v.cast::<u16>().write_unaligned(VT_BSTR);
            let source = SysAllocString(to_wide_z("Testing").as_ptr());
            v.add(8).cast::<*mut u16>().write_unaligned(source);
            check(v, "", "Testing");
            check(v, "@\\x@@@@@@@", " xtesting");
            check(v, ">&&", "TESTING");
            check(v, "<&>&", "testing");
            check(v, "\"🦀\"\\x@\\x@", "🦀xtxesting");
            check(v, "Fixed", "Testing");
            let mut out = std::ptr::dangling_mut();
            assert_eq!(
                apply(
                    v,
                    to_wide_z("Fixed").as_ptr(),
                    0,
                    0,
                    VAR_FORMAT_NOSUBSTITUTE,
                    &mut out
                ),
                DISP_E_TYPEMISMATCH
            );
            assert!(out.is_null());
            assert_eq!(
                VarFormatCurrency(v, 2, -2, -2, -2, 0, &mut out),
                DISP_E_TYPEMISMATCH
            );
            assert!(out.is_null());
            expect(source, "Testing");
            v.cast::<u16>().write_unaligned(VT_EMPTY);
            check(v, "@;\"empty\"", "empty");
            v.cast::<u16>().write_unaligned(VT_NULL);
            out = std::ptr::dangling_mut();
            assert_eq!(apply(v, null(), 0, 0, 0, &mut out), S_OK);
            assert!(out.is_null());
            assert_eq!(apply(v, null(), 8, 0, 0, &mut out), E_INVALIDARG);
            assert_eq!(apply(null(), null(), 0, 0, 0, &mut out), E_INVALIDARG);
            assert_eq!(apply(v, null(), 0, 0, 0, null_mut()), E_INVALIDARG);
        }
    }

    #[test]
    fn format_calendar_fields_week_rules_and_named_times() {
        unsafe {
            let datetime = registered!(VarFormatDateTime, 97, DateFn);
            let mut input = [0u8; 24];
            let v = input.as_mut_ptr();
            v.cast::<u16>().write_unaligned(VT_DATE);
            v.add(8).cast::<f64>().write_unaligned(2.525);
            check(v, "dd mm yyyy hh:mm:ss", "01 01 1900 12:36:00");
            check(v, "dddd, mmmm d yyyy", "Monday, January 1 1900");
            check(v, "hh:mm :ss:mm", "12:36 :00:01");
            check(v, "yyy", "001");
            check(v, "medium time", "12:36 PM");
            v.add(8).cast::<f64>().write_unaligned(2.725);
            check(v, "hh:nn:ss A/P", "05:24:00 P");
            check(v, "hh:mm am/pm", "05:24 pm");
            let mut out = null_mut();
            for (style, text) in [
                (0, "1/1/1900 5:24:00 PM"),
                (1, "Monday, January 1, 1900"),
                (2, "1/1/1900"),
                (3, "5:24:00 PM"),
                (4, "17:24"),
            ] {
                assert_eq!(datetime(v, style, 0, &mut out), S_OK);
                expect(out, text);
            }
            v.add(8).cast::<f64>().write_unaligned(36526.0); // Saturday 2000-01-01
            for (day, week, expected) in
                [(1, 1, "7 1"), (2, 1, "6 1"), (1, 2, "7 52"), (1, 3, "7 52")]
            {
                assert_eq!(
                    VarFormat(v, to_wide_z("w ww").as_ptr(), day, week, 0, &mut out),
                    S_OK
                );
                expect(out, expected);
            }
            v.cast::<u16>().write_unaligned(VT_BSTR);
            let serial = SysAllocString(to_wide_z("39697.11").as_ptr());
            v.add(8).cast::<*mut u16>().write_unaligned(serial);
            check(v, "mm-dd-yy hh:mm", "09-06-08 02:38");
            SysFreeString(serial);
            v.cast::<u16>().write_unaligned(VT_NULL);
            assert_eq!(datetime(v, 0, 0, &mut out), S_OK);
            assert!(out.is_null());
            assert_eq!(datetime(v, 5, 0, &mut out), E_INVALIDARG);
            assert_eq!(datetime(null(), 0, 0, &mut out), E_INVALIDARG);
        }
    }
}
