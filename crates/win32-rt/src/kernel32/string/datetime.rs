//! Date and time pictures adapted from Wine 12.0-rc2 dlls/kernelbase/locale.c
//! and tools/make_unicode. Copyright 1995 Martin von Loewis, 1998 David Lee
//! Lambert, 2000 Julio César Gázquez, 2003 Jon Griffiths, 2005 Dmitry Timoshkov,
//! 2000, 2002, 2019 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::kernel32::time::{filetime_to_systemtime, systemtime_to_filetime};

const NO_USER_OVERRIDE: u32 = 0x8000_0000;
const DATE_MONTHDAY: u32 = 0x80;
const DATE_STYLE: u32 = 1 | DATE_LONGDATE | DATE_YEARMONTH | DATE_MONTHDAY;
const INVALID: u32 = err::ERROR_INVALID_PARAMETER;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Date,
    Time,
}

#[derive(Clone, Copy)]
enum Token {
    Literal(char, bool),
    Field(char, usize),
}

// In a quoted run a doubled apostrophe emits a single apostrophe. An
// unmatched quote consumes the rest of the string as literal text.
fn tokens(pic: &str, fields: &str) -> Vec<Token> {
    let mut chars = pic.chars().peekable();
    let mut result = Vec::new();
    while let Some(ch) = chars.next() {
        if ch == '\'' {
            while let Some(literal) = chars.next() {
                if literal == '\'' && chars.next_if_eq(&'\'').is_none() {
                    break;
                }
                result.push(Token::Literal(literal, true));
            }
        } else if fields.contains(ch) {
            let mut n = 1;
            while chars.next_if_eq(&ch).is_some() {
                n += 1;
            }
            result.push(Token::Field(ch, n));
        } else {
            result.push(Token::Literal(ch, false));
        }
    }
    result
}

fn push_number(out: &mut String, value: u16, width: usize) {
    if value < 10 && width > 1 {
        out.push('0');
    }
    out.push_str(&value.to_string());
}

fn date(loc: &ResolvedLocale, flags: u32, mut st: SYSTEMTIME, pic: &str) -> Result<String, u32> {
    // Date formatting ignores invalid clock fields and recalculates the
    // weekday, including when a caller passes a stale wDayOfWeek.
    st.wHour = 0;
    st.wMinute = 0;
    st.wSecond = 0;
    st.wMilliseconds = 0;
    let st = filetime_to_systemtime(systemtime_to_filetime(&st).ok_or(INVALID)?);
    let field = |ty| locale_info_for(loc, ty | (flags & NO_USER_OVERRIDE)).ok_or(INVALID);
    let tokens = tokens(pic, "yMdg");
    let mut out = String::new();
    let mut genitive = false;
    // Keep a cursor to the next day token instead of rescanning the
    // remaining picture after every named month in a long custom format.
    let mut days = tokens
        .iter()
        .filter_map(|token| match token {
            Token::Field('d', width) => Some(*width),
            _ => None,
        })
        .peekable();
    for token in tokens.iter().copied() {
        if matches!(token, Token::Field('d', _)) {
            days.next();
        }
        match token {
            Token::Literal(c, _) => out.push(c),
            Token::Field('y', n) => push_number(&mut out, if n <= 2 { st.wYear % 100 } else { st.wYear }, 2),
            Token::Field('M', n) if n <= 2 => push_number(&mut out, st.wMonth, n),
            Token::Field('M', n) => {
                if !genitive {
                    // The next day token can select a genitive month, but a
                    // weekday before that numeric day cancels this lookahead.
                    genitive = days.peek().is_some_and(|&width| width <= 2);
                }
                let base = if n == 3 { 0x44 } else { 0x38 };
                let month = base + u32::from(st.wMonth) - 1;
                out.push_str(&field(if genitive {
                    month | LOCALE_RETURN_GENITIVE_NAMES
                } else {
                    month
                })?);
            }
            Token::Field('d', n) if n <= 2 => {
                genitive = true;
                push_number(&mut out, st.wDay, n);
            }
            Token::Field('d', n) => {
                genitive = false;
                let base = if n == 3 { 0x31 } else { 0x2a };
                out.push_str(&field(base + u32::from((st.wDayOfWeek + 6) % 7))?);
            }
            Token::Field('g', _) => out.push_str(&unsafe { gregorian_era(loc) }),
            Token::Field(_, _) => return Err(err::ERROR_INVALID_FLAGS),
        }
    }
    Ok(out)
}

fn time(loc: &ResolvedLocale, flags: u32, st: SYSTEMTIME, pic: &str) -> Result<String, u32> {
    if st.wHour > 23 || st.wMinute > 59 || st.wSecond > 59 || st.wMilliseconds > 999 {
        return Err(INVALID);
    }
    let mut out = String::new();
    let mut last_number = 0;
    let mut skip = false;
    for token in tokens(pic, "Hhmst") {
        let Token::Field(c, n) = token else {
            if let Token::Literal(ch, quoted) = token {
                if !skip || (!quoted && ch == ' ') {
                    out.push(ch);
                }
            }
            continue;
        };
        let omit = match c {
            'm' => flags & TIME_NOMINUTESORSECONDS != 0,
            's' => flags & (TIME_NOMINUTESORSECONDS | TIME_NOSECONDS) != 0,
            't' => flags & TIME_NOTIMEMARKER != 0,
            _ => false,
        };
        if omit {
            out.truncate(last_number);
            skip = true;
            continue;
        }
        skip = false;
        let value = match c {
            'h' if flags & TIME_FORCE24HOURFORMAT == 0 => (st.wHour + 11) % 12 + 1,
            'h' | 'H' => st.wHour,
            'm' => st.wMinute,
            's' => st.wSecond,
            't' => {
                let field = if st.wHour < 12 { 0x28 } else { 0x29 };
                let marker = locale_info_for(loc, field | (flags & NO_USER_OVERRIDE)).ok_or(INVALID)?;
                if n == 1 {
                    out.extend(marker.chars().next());
                } else {
                    out.push_str(&marker);
                }
                continue;
            }
            _ => return Err(err::ERROR_INVALID_FLAGS),
        };
        push_number(&mut out, value, n);
        last_number = out.len();
    }
    Ok(out)
}

unsafe fn render(
    loc: &ResolvedLocale,
    kind: Kind,
    flags: u32,
    st: *const SYSTEMTIME,
    fmt: Option<String>,
) -> Result<String, u32> {
    let override_flag = flags & NO_USER_OVERRIDE;
    if fmt.is_some() && override_flag != 0 {
        return Err(err::ERROR_INVALID_FLAGS);
    }
    let field = match kind {
        Kind::Date => {
            if (fmt.is_some() && flags & DATE_STYLE != 0)
                || flags & !(NO_USER_OVERRIDE | LOCALE_USE_CP_ACP | DATE_STYLE | 0x74) != 0
                || flags & 0x30 == 0x30
            {
                return Err(err::ERROR_INVALID_FLAGS);
            }
            if flags & 0x74 != 0 {
                log::warn!(
                    "GetDateFormat does not support alternate calendar or layout flags {:#x}",
                    flags & 0x74
                );
                return Err(err::ERROR_NOT_SUPPORTED);
            }
            match flags & DATE_STYLE {
                0 | 1 => 0x1f,
                DATE_LONGDATE => 0x20,
                DATE_YEARMONTH => 0x1006,
                DATE_MONTHDAY => 0x78,
                _ => return Err(err::ERROR_INVALID_FLAGS),
            }
        }
        Kind::Time => {
            if flags & !(NO_USER_OVERRIDE | LOCALE_USE_CP_ACP | 0xf) != 0 {
                return Err(err::ERROR_INVALID_FLAGS);
            }
            0x1003
        }
    };
    let pic = match fmt {
        Some(s) => s,
        None => locale_info_for(loc, field | override_flag).ok_or(INVALID)?,
    };
    let st = current_or(st);
    match kind {
        Kind::Date => date(loc, flags, st, &pic),
        Kind::Time => time(loc, flags, st, &pic),
    }
}

pub(super) unsafe fn wide(
    loc: Option<ResolvedLocale>,
    kind: Kind,
    flags: u32,
    st: *const SYSTEMTIME,
    fmt: LPCWSTR,
    out: LPWSTR,
    cap: i32,
) -> i32 {
    let Some(loc) = loc.filter(|_| cap >= 0 && (cap == 0 || !out.is_null())) else {
        set_err(INVALID);
        return 0;
    };
    match render(&loc, kind, flags, st, from_wide_opt(fmt)) {
        Ok(text) => {
            // Both Wine date and time entry points copy a terminated
            // prefix before reporting ERROR_INSUFFICIENT_BUFFER.
            let units = to_wide_z(&text);
            if cap > 0 {
                lstrcpynW(out, units.as_ptr(), cap);
                if units.len() > cap as usize {
                    set_err(err::ERROR_INSUFFICIENT_BUFFER);
                    return 0;
                }
            }
            units.len() as i32
        }
        Err(e) => {
            set_err(e);
            0
        }
    }
}

pub(super) unsafe fn ansi(
    lcid: u32,
    kind: Kind,
    flags: u32,
    st: *const SYSTEMTIME,
    fmt: LPCSTR,
    out: LPSTR,
    cap: i32,
) -> i32 {
    let Some(loc) = locale_names::specific_by_id(lcid).filter(|_| cap >= 0 && (cap == 0 || !out.is_null())) else {
        set_err(INVALID);
        return 0;
    };
    let cp = if flags & LOCALE_USE_CP_ACP != 0 {
        ACP
    } else {
        lcid_code_page(lcid)
    };
    let picture = if fmt.is_null() {
        None
    } else {
        match mb_to_wide(cp, 0, cstr_slice(fmt)) {
            Ok(wide) => Some(String::from_utf16_lossy(&wide)),
            Err(e) => {
                set_err(e);
                return 0;
            }
        }
    };
    match render(&loc, kind, flags, st, picture) {
        Ok(text) => {
            let wide = to_wide_z(&text);
            let Ok(len) = i32::try_from(wide.len()) else {
                set_err(err::ERROR_INSUFFICIENT_BUFFER);
                return 0;
            };
            WideCharToMultiByte(cp, 0, wide.as_ptr(), len, out, cap, std::ptr::null(), std::ptr::null_mut())
        }
        Err(e) => {
            set_err(e);
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn time_omits_delimiters_not_quoted_tokens_and_ignores_dates() {
        let mut st = SYSTEMTIME {
            wMonth: 60,
            wHour: 13,
            wMinute: 56,
            wSecond: 7,
            ..SYSTEMTIME::default()
        };
        let mut buf = [0u16; 64];
        unsafe {
            for (flags, pic, expected) in [
                (TIME_NOSECONDS, "h.@:m.@:s.@:tt", "1.@:56PM"),
                (TIME_NOMINUTESORSECONDS, "m1s2m3s4", ""),
                (TIME_NOTIMEMARKER, "h1t2tt3m", "156"),
                (TIME_FORCE24HOURFORMAT, "'h' h:m:s tt", "h 13:56:7 PM"),
                (0, "h:hh:hhh m:mm:mmm s:ss:sss M:MM:MMM", "1:01:01 56:56:56 7:07:07 M:MM:MMM"),
                (0, "'''HHHHHH'", "'HHHHHH"),
                (0, "''''", "'"),
            ] {
                let n = GetTimeFormatEx(null(), flags, &st, to_wide_z(pic).as_ptr(), buf.as_mut_ptr(), 64);
                assert_eq!(n as usize, expected.len() + 1, "{pic}");
                assert_eq!(from_wide(buf.as_ptr()), expected);
            }
            let fmt = to_wide_z("HH");
            assert_eq!(
                GetTimeFormatW(0x409, NO_USER_OVERRIDE, &st, fmt.as_ptr(), buf.as_mut_ptr(), 64),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            st.wMilliseconds = 1000;
            assert_eq!(GetTimeFormatW(0x409, 0, &st, fmt.as_ptr(), buf.as_mut_ptr(), 64), 0);
            assert_eq!(teb::last_error(), INVALID);
        }
    }

    #[test]
    fn date_recomputes_weekday_rejects_bad_dates_and_uses_local_months() {
        #[repr(align(8))]
        struct Buffer([u8; 128]);
        let mut raw = Buffer([0xabu8; 128]);
        let mut st = SYSTEMTIME {
            wYear: 2002,
            wMonth: 5,
            wDay: 4,
            wDayOfWeek: 3,
            wHour: 26,
            ..SYSTEMTIME::default()
        };
        unsafe {
            let src = raw.0.as_mut_ptr().add(1).cast::<SYSTEMTIME>();
            src.write_unaligned(st);
            let fmt = to_wide_z("ddd',' MMM dd ''''yy");
            let dst = raw.0.as_mut_ptr().add(19).cast::<u16>();
            let n = GetDateFormatW(0x409, 0, src, fmt.as_ptr(), null_mut(), 0);
            assert_eq!(n, 16);
            assert_eq!(GetDateFormatW(0x409, 0, src, fmt.as_ptr(), dst, n), n);
            assert_eq!(from_wide(dst), "Sat, May 04 '02");
            assert_eq!((raw.0[0], raw.0[17], raw.0[18], raw.0[51]), (0xab, 0xab, 0xab, 0xab));
            assert_eq!(GetDateFormatW(0x409, 0, src, fmt.as_ptr(), dst, 5), 0);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(from_wide(dst), "Sat,");
            assert_eq!(dst.add(5).read_unaligned(), b'M' as u16);
            let mut ansi = [0u8; 5];
            let jp = b"d\x93\xfa\0".as_ptr();
            assert_eq!(GetDateFormatA(0x411, 0, src, jp, null_mut(), 0), 4);
            assert_eq!(GetDateFormatA(0x411, 0, src, jp, ansi.as_mut_ptr(), 4), 4);
            assert_eq!(&ansi[..4], b"4\x93\xfa\0");
            assert_eq!(GetDateFormatA(0x411, 0, src, jp, ansi.as_mut_ptr(), 3), 0);
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            let euro = "d€\0".as_ptr();
            assert_eq!(GetDateFormatA(0x409, 0, src, euro, ansi.as_mut_ptr(), 5), 5);
            assert_eq!(&ansi, "4€\0".as_bytes());
            let euro = b"d\x80\0".as_ptr();
            assert_eq!(GetDateFormatA(0x407, 0, src, euro, ansi.as_mut_ptr(), 5), 3);
            assert_eq!(&ansi[..3], b"4\x80\0");
            let rus = to_wide_z("ru-RU");
            let pic = to_wide_z("MMMM");
            assert!(GetDateFormatEx(rus.as_ptr(), 0, src, pic.as_ptr(), dst, 32, null()) > 0);
            assert_eq!(from_wide(dst), "май");
            let pic = to_wide_z("d MMMM");
            assert!(GetDateFormatEx(rus.as_ptr(), 0, src, pic.as_ptr(), dst, 32, null()) > 0);
            assert_eq!(from_wide(dst), "4 мая");
            for (picture, expected) in [("MMMM MMMM d", "мая мая 4"), ("MMMM dddd d", "май суббота 4")] {
                let pic = to_wide_z(picture);
                assert!(GetDateFormatEx(rus.as_ptr(), 0, src, pic.as_ptr(), dst, 32, null()) > 0);
                assert_eq!(from_wide(dst), expected);
            }
            assert_eq!(GetDateFormatEx(null(), DATE_LONGDATE, src, pic.as_ptr(), dst, 32, null()), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_FLAGS);
            for flags in [4, 0x10, 0x20, 0x40] {
                assert_eq!(GetDateFormatW(0x409, flags, src, null(), dst, 32), 0);
                assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            }
            st.wMonth = 2;
            st.wDay = 29;
            src.write_unaligned(st);
            assert_eq!(GetDateFormatW(0x409, 0, src, fmt.as_ptr(), dst, 32), 0);
            assert_eq!(teb::last_error(), INVALID);
        }
    }
}
