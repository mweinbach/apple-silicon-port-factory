//! NT time and calendar APIs. The calendar and host zone calculations are
//! shared with kernel32. Win64 layout, elapsed-time semantics and epoch
//! conversions follow Wine 12.0-rc2 dlls/ntdll/time.c.
//! Copyright 1999 Juergen Schmied, 2002 Rex Jolliff, 2007 Dmitry Timoshkov.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{STATUS_INVALID_PARAMETER, STATUS_SUCCESS};
use crate::kernel32::time;
use crate::types::{now_filetime, EPOCH_DIFF_100NS, NTSTATUS, SYSTEMTIME};

pub use crate::kernel32::time::{
    GetTickCount as NtGetTickCount, QueryUnbiasedInterruptTime as RtlQueryUnbiasedInterruptTime,
};

const TICKS_PER_SECOND: i64 = 10_000_000;
const EPOCH_1970: i64 = EPOCH_DIFF_100NS as i64;
const EPOCH_1980: i64 = EPOCH_1970 + 3652 * 86_400 * TICKS_PER_SECOND;

/// TIME_FIELDS puts weekday last, unlike the SYSTEMTIME structure used by Win32.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct TimeFields {
    year: i16,
    month: i16,
    day: i16,
    hour: i16,
    minute: i16,
    second: i16,
    milliseconds: i16,
    weekday: i16,
}
const _: () = assert!(std::mem::size_of::<TimeFields>() == 16);

fn calendar_ticks(t: TimeFields) -> Option<i64> {
    if t.year < 1601 {
        return None;
    }
    // Signed negative values become out-of-range unsigned fields. The shared
    // converter also checks valid month lengths and the signed NT tick limit.
    let st = SYSTEMTIME {
        wYear: t.year as u16,
        wMonth: t.month as u16,
        wDay: t.day as u16,
        wHour: t.hour as u16,
        wMinute: t.minute as u16,
        wSecond: t.second as u16,
        wMilliseconds: t.milliseconds as u16,
        wDayOfWeek: 0,
    };
    time::systemtime_to_filetime(&st).map(|ticks| ticks as i64)
}

pub unsafe extern "win64" fn RtlTimeFieldsToTime(fields: *const TimeFields, out: *mut i64) -> u8 {
    if fields.is_null() || out.is_null() {
        return 0;
    }
    let Some(ticks) = calendar_ticks(fields.read_unaligned()) else {
        return 0;
    };
    out.write_unaligned(ticks);
    1
}

// Microsoft TIME_ZONE_INFORMATION, StandardDate and DaylightDate. Wine
// 12.0-rc2 dlls/kernelbase/locale.c (compare_tzdate) uses the same rules.
// Copyright 1995 Martin von Loewis, 1998 David Lee Lambert, 2000 Julio César
// Gázquez, 2003 Jon Griffiths, 2005 Dmitry Timoshkov, 2002, 2019 Alexandre
// Julliard. LGPL-2.1-or-later.
fn annual_cutover(t: TimeFields, year: i16) -> Option<i64> {
    if !(1..=12).contains(&t.month) || !(1..=5).contains(&t.day) || !(0..=6).contains(&t.weekday) {
        return None;
    }
    let month = t.month as u32;
    let first = time::days_from_civil(i64::from(year), month, 1);
    // The civil day count starts on Thursday. Occurrence five means last,
    // including months that contain just four instances of this weekday.
    let mut offset = (i64::from(t.weekday) - first - 4).rem_euclid(7) + 7 * i64::from(t.day - 1);
    if t.day == 5 && time::civil_from_days(first + offset).1 != month {
        offset -= 7;
    }
    calendar_ticks(TimeFields {
        year,
        day: 1 + offset as i16,
        ..t
    })
}

// Wine 12.0-rc2 ntdll.spec lists this as a stub. The four-argument NT ABI
// is documented by System Informer phnt/include/ntrtl.h and the ReactOS
// NDK rtlfuncs.h. Input and output times are on the caller's clock.
pub unsafe extern "win64" fn RtlCutoverTimeToSystemTime(
    cutover: *const TimeFields,
    out: *mut i64,
    current: *const i64,
    this_year: u8,
) -> u8 {
    if cutover.is_null() || out.is_null() || current.is_null() {
        return 0;
    }
    let rule = cutover.read_unaligned();
    let now = current.read_unaligned();
    if rule.year != 0 {
        // A valid absolute date is converted even if it has already passed.
        let Some(when) = calendar_ticks(rule) else {
            return 0;
        };
        out.write_unaligned(when);
        return u8::from(when >= now);
    }
    if now < 0 {
        return 0;
    }
    let year = time::filetime_to_systemtime(now as u64).wYear as i16;
    let Some(mut when) = annual_cutover(rule, year) else {
        return 0;
    };
    if this_year == 0 && when < now {
        let Some(next) = year.checked_add(1).and_then(|y| annual_cutover(rule, y)) else {
            return 0;
        };
        when = next;
    }
    out.write_unaligned(when);
    1
}

pub unsafe extern "win64" fn RtlTimeToTimeFields(ticks: *const i64, fields: *mut TimeFields) {
    if fields.is_null() || ticks.is_null() {
        return;
    }
    let ticks = ticks.read_unaligned();
    let t = time::filetime_to_systemtime(ticks.unsigned_abs());
    if ticks >= 0 {
        fields.write_unaligned(TimeFields {
            year: t.wYear as i16,
            month: t.wMonth as i16,
            day: t.wDay as i16,
            hour: t.wHour as i16,
            minute: t.wMinute as i16,
            second: t.wSecond as i16,
            milliseconds: t.wMilliseconds as i16,
            weekday: t.wDayOfWeek as i16,
        });
    } else {
        // Wine divides signed 100 ns values toward zero. Negative partial
        // days retain their sign in the sub-day components.
        let days = ticks / (86_400 * TICKS_PER_SECOND);
        let (year, month, day) = time::civil_from_days(days - 134_774);
        fields.write_unaligned(TimeFields {
            year: year as i16,
            month: month as i16,
            day: day as i16,
            hour: -(t.wHour as i16),
            minute: -(t.wMinute as i16),
            second: -(t.wSecond as i16),
            milliseconds: -(t.wMilliseconds as i16),
            weekday: ((days + 1) % 7) as i16,
        });
    }
}

pub unsafe extern "win64" fn RtlTimeToElapsedTimeFields(
    ticks: *const i64,
    fields: *mut TimeFields,
) {
    if fields.is_null() || ticks.is_null() {
        return;
    }
    let t = ticks.read_unaligned();
    let seconds = t / TICKS_PER_SECOND;
    // Elapsed time has no weekday. Leave that member untouched.
    let parts = [
        0i16,
        0,
        (seconds / 86400) as i16,
        ((seconds / 3600) % 24) as i16,
        ((seconds / 60) % 60) as i16,
        (seconds % 60) as i16,
        ((t / 10_000) % 1000) as i16,
    ];
    fields.cast::<[i16; 7]>().write_unaligned(parts);
}

unsafe fn since_epoch(ticks: *const i64, epoch: i64, out: *mut u32) -> u8 {
    if ticks.is_null() || out.is_null() {
        return 0;
    }
    let value = ticks.read_unaligned() / TICKS_PER_SECOND - epoch / TICKS_PER_SECOND;
    let Ok(seconds) = u32::try_from(value) else {
        return 0;
    };
    out.write_unaligned(seconds);
    1
}

pub unsafe extern "win64" fn RtlTimeToSecondsSince1970(ticks: *const i64, out: *mut u32) -> u8 {
    since_epoch(ticks, EPOCH_1970, out)
}
pub unsafe extern "win64" fn RtlTimeToSecondsSince1980(ticks: *const i64, out: *mut u32) -> u8 {
    since_epoch(ticks, EPOCH_1980, out)
}
pub unsafe extern "win64" fn RtlSecondsSince1970ToTime(seconds: u32, out: *mut i64) {
    if !out.is_null() {
        out.write_unaligned(EPOCH_1970 + i64::from(seconds) * TICKS_PER_SECOND);
    }
}
pub unsafe extern "win64" fn RtlSecondsSince1980ToTime(seconds: u32, out: *mut i64) {
    if !out.is_null() {
        out.write_unaligned(EPOCH_1980 + i64::from(seconds) * TICKS_PER_SECOND);
    }
}

pub unsafe extern "win64" fn RtlGetSystemTimePrecise() -> i64 {
    now_filetime() as i64
}

pub unsafe extern "win64" fn RtlSystemTimeToLocalTime(src: *const i64, dst: *mut i64) -> NTSTATUS {
    if src.is_null() || dst.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if time::FileTimeToLocalFileTime(src.cast(), dst.cast()) != 0 {
        STATUS_SUCCESS
    } else {
        STATUS_INVALID_PARAMETER
    }
}
pub unsafe extern "win64" fn RtlLocalTimeToSystemTime(src: *const i64, dst: *mut i64) -> NTSTATUS {
    if src.is_null() || dst.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if time::LocalFileTimeToFileTime(src.cast(), dst.cast()) != 0 {
        STATUS_SUCCESS
    } else {
        STATUS_INVALID_PARAMETER
    }
}

pub unsafe extern "win64" fn RtlSetTimeZoneInformation(info: *const u8) -> NTSTATUS {
    time::set_zone_info(info)
}

pub unsafe extern "win64" fn RtlQueryTimeZoneInformation(info: *mut u8) -> NTSTATUS {
    if info.is_null() || time::GetTimeZoneInformation(info) == u32::MAX {
        STATUS_INVALID_PARAMETER
    } else {
        STATUS_SUCCESS
    }
}
pub unsafe extern "win64" fn RtlQueryDynamicTimeZoneInformation(info: *mut u8) -> NTSTATUS {
    if info.is_null() || time::GetDynamicTimeZoneInformation(info) == u32::MAX {
        STATUS_INVALID_PARAMETER
    } else {
        STATUS_SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_mode_tick_count_shares_the_kernel32_clock() {
        unsafe {
            let before = time::GetTickCount();
            let ticks = NtGetTickCount();
            let after = time::GetTickCount();
            assert!(ticks.wrapping_sub(before) <= after.wrapping_sub(before));
        }
    }

    #[test]
    fn nt_epoch_limits_and_subsecond_truncation() {
        unsafe {
            let mut ticks = [0xa5u8; 10];
            let time = ticks.as_mut_ptr().add(1).cast::<i64>();
            let mut seconds = 0u32;
            RtlSecondsSince1970ToTime(0, time);
            assert_eq!(time.read_unaligned(), 116_444_736_000_000_000);
            assert_eq!(RtlTimeToSecondsSince1980(time, &mut seconds), 0);
            RtlSecondsSince1980ToTime(0, time);
            assert_eq!(time.read_unaligned(), 119_600_064_000_000_000);
            assert_eq!(RtlTimeToSecondsSince1970(time, &mut seconds), 1);
            assert_eq!(seconds, 315_532_800);
            RtlSecondsSince1980ToTime(u32::MAX, time);
            time.write_unaligned(time.read_unaligned() + 9_999_999);
            assert_eq!(RtlTimeToSecondsSince1980(time, &mut seconds), 1);
            assert_eq!(seconds, u32::MAX);
            time.write_unaligned(time.read_unaligned() + 1);
            assert_eq!(RtlTimeToSecondsSince1980(time, &mut seconds), 0);
            assert_eq!(seconds, u32::MAX);
            assert_eq!((ticks[0], ticks[9]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn nt_fields_are_signed_and_ignore_weekday_on_input() {
        unsafe {
            let mut raw = [0xa5u8; 18];
            let fields = raw.as_mut_ptr().add(1).cast::<TimeFields>();
            RtlTimeToTimeFields(&0, fields);
            assert_eq!(
                fields.read_unaligned(),
                TimeFields {
                    year: 1601,
                    month: 1,
                    day: 1,
                    weekday: 1,
                    ..Default::default()
                }
            );
            let leap = TimeFields {
                year: 2000,
                month: 2,
                day: 29,
                hour: 23,
                minute: 59,
                second: 59,
                milliseconds: 999,
                weekday: 2,
            };
            let mut ticks = 0;
            let mut input = leap;
            input.weekday = -1;
            assert_eq!(RtlTimeFieldsToTime(&input, &mut ticks), 1);
            RtlTimeToTimeFields(&(ticks + 9_999), fields);
            assert_eq!(fields.read_unaligned(), leap);
            assert_eq!((raw[0], raw[17]), (0xa5, 0xa5));
            let before = ticks;
            for invalid in [
                TimeFields { year: 1900, ..leap },
                TimeFields { month: -1, ..leap },
                TimeFields { hour: 24, ..leap },
                TimeFields { second: 60, ..leap },
                TimeFields {
                    milliseconds: 1000,
                    ..leap
                },
            ] {
                assert_eq!(RtlTimeFieldsToTime(&invalid, &mut ticks), 0);
                assert_eq!(ticks, before);
            }
        }
    }

    const SECOND_SUNDAY: TimeFields = TimeFields {
        year: 0,
        month: 3,
        day: 2,
        hour: 2,
        minute: 3,
        second: 4,
        milliseconds: 567,
        weekday: 0,
    };

    #[test]
    fn cutover_entry_resolves_this_or_next_year_to_the_tick() {
        let f: unsafe extern "win64" fn(*const TimeFields, *mut i64, *const i64, u8) -> u8 =
            RtlCutoverTimeToSystemTime;
        let name = "RtlCutoverTimeToSystemTime";
        let direct = crate::ntdll::EXPORTS
            .iter()
            .find(|e| e.name == name)
            .unwrap();
        assert_eq!(direct.ptr.0, f as *const ());
        assert_eq!(crate::lookup("ntdll.dll", name), Some(f as *const ()));
        unsafe {
            let mut raw = [0xa5u8; 26];
            let rule = raw.as_mut_ptr().add(1).cast::<TimeFields>();
            let ticks = raw.as_mut_ptr().add(17).cast::<i64>();
            rule.write_unaligned(SECOND_SUNDAY);
            let march_10_2024 = 133_545_097_845_670_000;
            ticks.write_unaligned(march_10_2024);
            assert_eq!(f(rule, ticks, ticks, 0), 1);
            assert_eq!(ticks.read_unaligned(), march_10_2024);
            assert_eq!(f(rule, ticks, &(march_10_2024 + 1), 0xff), 1);
            assert_eq!(ticks.read_unaligned(), march_10_2024);
            assert_eq!(f(rule, ticks, &(march_10_2024 + 1), 0), 1);
            assert_eq!(ticks.read_unaligned(), 133_859_593_845_670_000); // March 9, 2025
            assert_eq!(rule.read_unaligned(), SECOND_SUNDAY);
            assert_eq!((raw[0], raw[25]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn cutover_last_weekday_and_absolute_leap_date() {
        let f = RtlCutoverTimeToSystemTime;
        let last_thursday = TimeFields {
            month: 2,
            day: 5,
            weekday: 4,
            ..SECOND_SUNDAY
        };
        let leap_day = TimeFields {
            year: 2024,
            day: 29,
            weekday: -1, // ignored for an absolute date
            ..last_thursday
        };
        let mut out = 0;
        unsafe {
            for when in [
                133_215_913_845_670_000, // 2023-02-23
                133_536_457_845_670_000, // 2024-02-29
                157_516_777_845_670_000, // 2100-02-25
            ] {
                assert_eq!(f(&last_thursday, &mut out, &when, 1), 1);
                assert_eq!(out, when);
            }
            let when = 133_536_457_845_670_000;
            for (now, expected) in [(0, 1), (when, 1), (when + 1, 0)] {
                out = -1;
                assert_eq!(f(&leap_day, &mut out, &now, 0), expected);
                assert_eq!(out, when);
            }
        }
    }

    #[test]
    fn cutover_invalid_rules_do_not_write_output() {
        let f = RtlCutoverTimeToSystemTime;
        let t = SECOND_SUNDAY;
        let mut out = 42;
        unsafe {
            for rule in [
                TimeFields { day: 0, ..t },
                TimeFields { day: 6, ..t },
                TimeFields { month: 13, ..t },
                TimeFields { weekday: -1, ..t },
                TimeFields { weekday: 7, ..t },
                TimeFields { second: 60, ..t },
                TimeFields {
                    milliseconds: 1000,
                    ..t
                },
                TimeFields {
                    year: 1900,
                    month: 2,
                    day: 29,
                    ..t
                },
            ] {
                assert_eq!(f(&rule, &mut out, &0, 1), 0);
                assert_eq!(out, 42);
            }
            assert_eq!(f(&t, &mut out, &i64::MAX, 0), 0);
            assert_eq!(f(&t, &mut out, &-1, 0), 0);
            assert_eq!(f(std::ptr::null(), &mut out, &0, 0), 0);
            assert_eq!(f(&t, std::ptr::null_mut(), &0, 0), 0);
            assert_eq!(f(&t, &mut out, std::ptr::null(), 0), 0);
            assert_eq!(out, 42);
        }
    }

    #[test]
    fn elapsed_fields_preserve_weekday_and_local_round_trip_keeps_subseconds() {
        unsafe {
            let mut t = TimeFields {
                weekday: 15,
                ..Default::default()
            };
            RtlTimeToElapsedTimeFields(&(90_061 * TICKS_PER_SECOND + 7_650_123), &mut t);
            assert_eq!(
                t,
                TimeFields {
                    year: 0,
                    month: 0,
                    day: 1,
                    hour: 1,
                    minute: 1,
                    second: 1,
                    milliseconds: 765,
                    weekday: 15
                }
            );
            let ticks = EPOCH_1970 + 1234;
            let mut local = 0;
            let mut back = 0;
            assert_eq!(RtlSystemTimeToLocalTime(&ticks, &mut local), STATUS_SUCCESS);
            assert_eq!(RtlLocalTimeToSystemTime(&local, &mut back), STATUS_SUCCESS);
            assert_eq!(back, ticks);
        }
    }

    #[test]
    fn nt_zone_structure_sizes_are_exact() {
        unsafe {
            let mut raw = [0xabu8; 434];
            assert_eq!(RtlSetTimeZoneInformation(std::ptr::null()), STATUS_INVALID_PARAMETER);
            assert_eq!(RtlSetTimeZoneInformation(raw.as_ptr().add(1)), STATUS_INVALID_PARAMETER);
            assert_eq!(
                RtlQueryTimeZoneInformation(raw.as_mut_ptr().add(1)),
                STATUS_SUCCESS
            );
            assert_eq!((raw[0], raw[173]), (0xab, 0xab));
            assert_eq!(
                RtlQueryDynamicTimeZoneInformation(raw.as_mut_ptr().add(1)),
                STATUS_SUCCESS
            );
            assert_eq!((raw[0], raw[433]), (0xab, 0xab));
            assert_eq!(
                RtlQueryDynamicTimeZoneInformation(std::ptr::null_mut()),
                STATUS_INVALID_PARAMETER
            );
        }
    }
}
