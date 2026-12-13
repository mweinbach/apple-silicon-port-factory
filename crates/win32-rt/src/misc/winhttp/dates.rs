// Adapted from Wine 12.0-rc2 dlls/winhttp/session.c and dlls/wininet/internet.c.
// Copyright 2008 Hans Leidekker for CodeWeavers, 1999 Corel Corporation,
// 2002 CodeWeavers Inc., Jaco Greeff and TransGaming Technologies Inc.,
// 2004 Mike McCormack for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::state::{ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER};
use crate::strings::{read_ansi_z, read_wide_z, write_ansi_z, write_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{BOOL, FALSE, SYSTEMTIME, TRUE};

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

pub(super) unsafe fn format(
    time: *const SYSTEMTIME,
    format: u32,
    dst: *mut u8,
    bytes: u32,
    wide: bool,
    winhttp: bool,
) -> BOOL {
    if time.is_null() || dst.is_null() || format != 0 {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // InternetTimeFromSystemTimeW accepts a size in bytes, including the NUL.
    let capacity = (bytes as usize) / if wide { 2 } else { 1 };
    if capacity < 30 {
        crate::teb::set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    let st = time.read_unaligned();
    if st.wDayOfWeek > 6 || !(1..=12).contains(&st.wMonth) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let text = format!(
        "{}, {:02} {} {:4} {:02}:{:02}:{:02} GMT",
        DAYS[st.wDayOfWeek as usize],
        st.wDay,
        MONTHS[st.wMonth as usize - 1],
        st.wYear,
        st.wHour,
        st.wMinute,
        st.wSecond,
    );
    if text.len() >= capacity {
        crate::teb::set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    if wide {
        write_wide_z(dst.cast(), capacity, &text);
    } else {
        write_ansi_z(dst, capacity, &text);
    }
    if winhttp {
        crate::teb::set_last_error(0);
    }
    TRUE
}

// The conversion entry points are permissive. Unlike a header validation
// routine, they leave missing trailing fields at the current UTC time.
struct Cursor<'a>(&'a [u8]);

impl Cursor<'_> {
    fn advance_to(&mut self, predicate: fn(&u8) -> bool) -> Option<u8> {
        let n = self.0.iter().position(predicate).unwrap_or(self.0.len());
        self.0 = &self.0[n..];
        self.0.first().copied()
    }

    fn number(&mut self) -> Option<u16> {
        self.advance_to(u8::is_ascii_digit)?;
        let mut value = 0i32;
        while let Some(&b) = self.0.first().filter(|b| b.is_ascii_digit()) {
            value = value.saturating_mul(10).saturating_add(i32::from(b - b'0'));
            self.0 = &self.0[1..];
        }
        Some(value as u16)
    }

    fn label(&mut self, labels: &[&str]) -> Option<u16> {
        let prefix = self.0.get(..3)?;
        let i = labels
            .iter()
            .position(|name| name.as_bytes().eq_ignore_ascii_case(prefix))?;
        self.0 = &self.0[3..];
        Some(i as u16)
    }

    fn time(&mut self, st: &mut SYSTEMTIME) -> Option<()> {
        st.wHour = self.number()?;
        st.wMinute = self.number()?;
        st.wSecond = self.number()?;
        st.wMilliseconds = 0;
        Some(())
    }

    fn winhttp(&mut self, st: &mut SYSTEMTIME) -> Option<()> {
        self.advance_to(u8::is_ascii_alphabetic)?;
        self.0.get(..3)?;
        st.wDayOfWeek = 7;
        st.wDayOfWeek = self.label(&DAYS)?;
        st.wDay = self.number().unwrap_or(0);
        self.advance_to(u8::is_ascii_alphabetic)?;
        self.0.get(..3)?;
        st.wMonth = 0;
        st.wMonth = self.label(&MONTHS)? + 1;
        st.wYear = self.number()?;
        self.time(st)
    }

    fn wininet(&mut self, st: &mut SYSTEMTIME) -> Option<()> {
        let first = self.advance_to(u8::is_ascii_alphanumeric)?;
        st.wDayOfWeek = 7;
        st.wDayOfWeek = if first.is_ascii_digit() {
            self.number()?
        } else {
            self.label(&DAYS)?
        };
        if st.wDayOfWeek > 6 {
            return None;
        }
        let day_first = self.advance_to(u8::is_ascii_alphanumeric)?.is_ascii_digit();
        if day_first {
            st.wDay = self.number()?;
        }
        st.wMonth = 0;
        st.wMonth = if self.advance_to(u8::is_ascii_alphanumeric)?.is_ascii_digit() {
            self.number()?
        } else {
            self.label(&MONTHS)? + 1
        };
        if st.wMonth == 0 {
            return None;
        }
        if !day_first {
            st.wDay = self.number()?;
        }
        self.advance_to(u8::is_ascii_digit)?;
        let time_first = self.0.get(1) == Some(&b':') || self.0.get(2) == Some(&b':');
        if time_first {
            self.time(st)?;
        }
        st.wYear = match self.number()? {
            n @ 0..=79 => n + 2000,
            n @ 80..=99 => n + 1900,
            n => n,
        };
        if !time_first {
            self.time(st)?;
        }
        Some(())
    }
}

// Cookie expiration needs every date and time field. Do not supply defaults
// from today's clock or let an oversized decimal wrap to a valid SYSTEMTIME.
// The caller validates calendar ranges during conversion to FILETIME.
pub(in crate::misc) fn parse_wininet_date(text: &str) -> Option<SYSTEMTIME> {
    for number in text
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
    {
        number.parse::<u16>().ok()?;
    }
    let mut time = SYSTEMTIME::default();
    Cursor(text.as_bytes()).wininet(&mut time)?;
    Some(time)
}

pub(super) unsafe fn parse(
    src: *const u8,
    time: *mut SYSTEMTIME,
    wide: bool,
    winhttp: bool,
) -> BOOL {
    if src.is_null() || time.is_null() {
        if winhttp {
            crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        }
        return FALSE;
    }
    let text = if wide {
        read_wide_z(src.cast(), DEFAULT_MAX_STR_LEN)
    } else {
        read_ansi_z(src, DEFAULT_MAX_STR_LEN)
    };
    let mut st = SYSTEMTIME::default();
    crate::kernel32::time::GetSystemTime(&mut st);
    let mut cursor = Cursor(text.as_bytes());
    if winhttp {
        let _ = cursor.winhttp(&mut st);
        crate::teb::set_last_error(0);
    } else {
        let _ = cursor.wininet(&mut st);
    }
    time.write_unaligned(st);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_date_requires_complete_non_wrapping_fields() {
        for text in [
            "Sun, 06 Nov 1994 08:49:37 GMT",
            "Sun, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 1994",
        ] {
            let time = parse_wininet_date(text).unwrap();
            assert_eq!((time.wYear, time.wMonth, time.wDay), (1994, 11, 6));
            assert_eq!((time.wHour, time.wMinute, time.wSecond), (8, 49, 37));
        }
        for text in [
            "Sun, 06 Nov 1994",
            "Sun, 06 Nov 1994 08:49:",
            "Sun Nov  6 08:49:37",
            "Sun, 06 Nov 1994 08:49:65537 GMT",
            "Sun, 06 Nov 1994 ::",
        ] {
            assert!(parse_wininet_date(text).is_none(), "{text}");
        }
    }
}
