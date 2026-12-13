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

pub unsafe extern "win64" fn RtlTimeFieldsToTime(fields: *const TimeFields, out: *mut i64) -> u8 {
    if fields.is_null() || out.is_null() {
        return 0;
    }
    let t = fields.read_unaligned();
    if t.year < 1601 {
        return 0;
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
    let Some(ticks) = time::systemtime_to_filetime(&st) else {
        return 0;
    };
    out.write_unaligned(ticks as i64);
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
