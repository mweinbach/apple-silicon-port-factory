//! Internet message dates. ABI and error constants from Wine 12.0-rc2
//! include/mimeole.idl (Copyright 2007 Robert Shearman for CodeWeavers,
//! LGPL-2.1-or-later). Grammar based on RFC 5322 §§3.3 and 4.3.
//! Neither direction consults the host's locale or time zone.

use super::{DWORD, E_INVALIDARG, FILETIME, HRESULT, LPCSTR, LPSTR, MIME_E_BUFFER_TOO_SMALL, S_OK};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::kernel32::time::{filetime_to_systemtime, systemtime_to_filetime};
use crate::strings::DEFAULT_MAX_STR_LEN;
use crate::types::SYSTEMTIME;

const MIME_E_INVALID_INET_DATE: HRESULT = 0x800cce2du32 as HRESULT;
const WEEK: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

// Replace nested comments and folded white space at token boundaries. An
// unpaired CR, LF or parenthesis cannot be part of a date-time field.
fn unfold(raw: &[u8]) -> Option<String> {
    let mut out = String::new();
    let mut depth = 0usize;
    let mut bytes = raw.iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        match byte {
            b'\r' if bytes.next() == Some(b'\n') && matches!(bytes.peek(), Some(b' ' | b'\t')) => {}
            b'(' => {
                if depth == 0 {
                    out.push(' ');
                }
                depth += 1;
            }
            b')' => depth = depth.checked_sub(1)?,
            b'\\' if depth != 0 => {
                if !matches!(bytes.next(), Some(0x20..=0x7e | b'\t')) {
                    return None;
                }
            }
            0x20..=0x7e | b'\t' => {
                if depth == 0 {
                    out.push(byte as char);
                }
            }
            _ => return None,
        }
    }
    (depth == 0).then_some(out)
}

fn digits(text: &str, width: usize) -> Option<u16> {
    if text.len() != width || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

// Return seconds east of UTC. Obsolete single-letter military zones have
// no reliable offsets in Internet messages and denote unknown UTC (-0000).
fn zone(text: &str) -> Option<i64> {
    if text.len() == 5 && text.starts_with(['+', '-']) {
        let hours = digits(&text[1..3], 2)?;
        let minutes = digits(&text[3..], 2)?;
        if minutes > 59 {
            return None;
        }
        let east = (i64::from(hours) * 60 + i64::from(minutes)) * 60;
        return Some(if text.starts_with('-') { -east } else { east });
    }
    let zone = text.to_ascii_uppercase();
    let hours = match zone.as_str() {
        "UT" | "GMT" | "UTC" => 0,
        "EDT" => -4,
        "EST" | "CDT" => -5,
        "CST" | "MDT" => -6,
        "MST" | "PDT" => -7,
        "PST" => -8,
        _ if matches!(zone.as_bytes(), [b'A'..=b'I' | b'K'..=b'Z']) => 0,
        _ => return None,
    };
    Some(hours * 3600)
}

fn parse_bytes(raw: &[u8]) -> Option<u64> {
    let normalized = unfold(raw)?;
    let (weekday, rest) = match normalized.split_once(',') {
        Some((head, rest)) => (
            Some(
                WEEK.iter()
                    .position(|v| head.trim().eq_ignore_ascii_case(v))?,
            ),
            rest,
        ),
        None => (None, normalized.as_str()),
    };
    let mut fields = rest.split_ascii_whitespace();
    let day = fields.next()?;
    if !(1..=2).contains(&day.len()) {
        return None;
    }
    let day = digits(day, day.len())?;
    let month_name = fields.next()?;
    let month = MONTHS
        .iter()
        .position(|v| month_name.eq_ignore_ascii_case(v))?
        + 1;
    let year_field = fields.next()?;
    let year = digits(year_field, year_field.len())?;
    let year = match year_field.len() {
        2 if year < 50 => 2000 + year,
        2 | 3 => 1900 + year,
        4 | 5 if year >= 1601 => year,
        _ => return None,
    };
    let mut time = fields.next()?.split(':');
    let hour = digits(time.next()?, 2)?;
    let minutes = digits(time.next()?, 2)?;
    let seconds = match time.next() {
        Some(field) => digits(field, 2)?,
        None => 0,
    };
    let offset = zone(fields.next()?)?;
    if fields.next().is_some() || time.next().is_some() || seconds > 60 {
        return None;
    }
    let local = SYSTEMTIME {
        wYear: year,
        wMonth: month as u16,
        wDay: day,
        wHour: hour,
        wMinute: minutes,
        wSecond: seconds.min(59),
        ..Default::default()
    };
    let ticks = systemtime_to_filetime(&local)?;
    if weekday.is_some_and(|day| day != filetime_to_systemtime(ticks).wDayOfWeek as usize) {
        return None;
    }
    // FILETIME has no distinct leap-second encoding. Carry the extra second
    // into the next minute, after validating the calendar date and offset.
    let adjust = (i64::from(seconds == 60) - offset) * 10_000_000;
    (ticks as i64).checked_add(adjust)?.try_into().ok()
}

pub unsafe extern "win64" fn MimeOleInetDateToFileTime(
    date: LPCSTR,
    output: *mut FILETIME,
) -> HRESULT {
    if output.is_null() || inaccessible(output as usize, 8, true).is_some() {
        return E_INVALIDARG;
    }
    let Ok(bytes) = read_terminated_bytes::<1>(date as usize, DEFAULT_MAX_STR_LEN) else {
        return E_INVALIDARG;
    };
    let Some(ticks) = parse_bytes(&bytes) else {
        return MIME_E_INVALID_INET_DATE;
    };
    output.write_unaligned(FILETIME::from_u64(ticks));
    S_OK
}

pub(super) unsafe fn format_date(
    input: *const FILETIME,
    output: LPSTR,
    capacity: DWORD,
) -> HRESULT {
    if input.is_null()
        || output.is_null()
        || capacity == 0
        || inaccessible(input as usize, 8, false).is_some()
    {
        return E_INVALIDARG;
    }
    let ticks = input.read_unaligned().to_u64();
    if ticks > i64::MAX as u64 {
        return E_INVALIDARG;
    }
    let t = filetime_to_systemtime(ticks);
    let text = format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} +0000",
        WEEK[t.wDayOfWeek as usize],
        t.wDay,
        MONTHS[t.wMonth as usize - 1],
        t.wYear,
        t.wHour,
        t.wMinute,
        t.wSecond
    );
    if text.len() + 1 > capacity as usize {
        return MIME_E_BUFFER_TOO_SMALL;
    }
    if inaccessible(output as usize, text.len() + 1, true).is_some() {
        return E_INVALIDARG;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), output, text.len());
    output.add(text.len()).write(0);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::EPOCH_DIFF_100NS;

    #[test]
    fn time_zones_folding_obsolete_years_and_leap_days() {
        for date in [
            "Thu, 1 Jan 1970 00:00:00 GMT",
            "thu, 1 JAN 70 03:30 +0330",
            "Wed, 31 Dec 69 16:00:00 PST",
            "31 Dec 1969 19:00 EST (local)",
            "1 Jan (nested (comment) with \\) here) 070\r\n\t00:00 -0000",
        ] {
            assert_eq!(
                parse_bytes(date.as_bytes()),
                Some(EPOCH_DIFF_100NS),
                "{date}"
            );
        }
        assert_eq!(
            parse_bytes(b"29 Feb 00 00:00 Z"),
            parse_bytes(b"Tue, 29 Feb 2000 00:00 UT")
        );
        assert_eq!(
            parse_bytes(b"31 Dec 2016 23:59:60 GMT"),
            parse_bytes(b"1 Jan 2017 00:00 +0000")
        );
        assert_eq!(parse_bytes(b"1 Jan 1601 00:00 GMT"), Some(0));
        for invalid in [
            "29 Feb 1900 00:00 GMT",
            "31 Apr 2023 20:00 UT",
            "32 Sep 2023 17:00 Z",
            "1 Jan 1601 00:00 +0230",
            "1 Jan 2025 24:00 GMT",
            "1 Jan 2025 23:59:61 GMT",
            "Fri, 1 Jan 1970 00:00 GMT",
            "1 Jan 2025 00:00 +2160",
            "1 Jan 2025 00:00 GMT (",
            "1 Jan 2025 00:00 GMT\r\nSubject: a",
            "1 Jan 2025 00:00 GMT extra",
            "1 Jan 2025 00:00",
        ] {
            assert_eq!(parse_bytes(invalid.as_bytes()), None, "{invalid}");
        }
    }

    #[test]
    fn unaligned_registered_date_round_trip_before_unix_epoch() {
        unsafe {
            let parse: unsafe extern "win64" fn(LPCSTR, *mut FILETIME) -> HRESULT =
                std::mem::transmute(
                    crate::lookup("inetcomm.dll", "MimeOleInetDateToFileTime").unwrap(),
                );
            let format: unsafe extern "win64" fn(*const FILETIME, LPSTR, DWORD) -> HRESULT =
                std::mem::transmute(
                    crate::lookup("inetcomm.dll", "MimeOleFileTimeToInetDate").unwrap(),
                );
            let mut raw = [0xadu8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<FILETIME>();
            assert_eq!(parse(std::ptr::null(), out), E_INVALIDARG);
            assert_eq!(parse(b"invalid\0".as_ptr(), out), MIME_E_INVALID_INET_DATE);
            assert_eq!(raw, [0xad; 10]);
            let text = b"Wed, 31 Dec 1969 23:59:59 +0000\0";
            assert_eq!(parse(text.as_ptr(), out), S_OK);
            assert_eq!(raw[0], 0xad);
            assert_eq!(raw[9], 0xad);
            assert_eq!(out.read_unaligned().to_u64(), EPOCH_DIFF_100NS - 10_000_000);
            let mut buf = [0xabu8; 33];
            assert_eq!(format(out, buf.as_mut_ptr(), 31), MIME_E_BUFFER_TOO_SMALL);
            assert_eq!(buf, [0xab; 33]);
            assert_eq!(format(out, buf.as_mut_ptr(), 32), S_OK);
            assert_eq!(&buf[..32], text);
            assert_eq!(buf[32], 0xab);
        }
    }
}
