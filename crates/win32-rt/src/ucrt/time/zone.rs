//! Guest-local CRT TZ parsing and U.S. daylight transitions.
//! Microsoft Learn, _tzset. Win32 system time and Darwin's process
//! environment are unaffected. The default host probe is unchanged.
//! Transition rules follow Wine 12.0-rc2 dlls/msvcrt/time.c.
//! Copyright 1996, 1998 Marcus Meissner, 1996 Jukka Iivonen,
//! 1997, 2000 Uwe Bonnes, 2000 Jon Griffiths, 2004 Hans Leidekker.
//! Adapted portions are LGPL-2.1-or-later.

use super::{host_tm, now, time_text_error, DAYLIGHT, DSTBIAS, TIMEZONE, TZNAME};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

#[derive(Debug, PartialEq)]
struct Spec {
    west: i32,
    names: [String; 2],
}

// The Windows CRT accepts tzn[+|-]hh[:mm[:ss]][dzn]. POSIX location
// paths, comma rules and other extensions are not Windows TZ settings.
fn parse(text: &str) -> Option<Spec> {
    fn name(s: &str) -> Option<String> {
        (s.len() == 3 && s.bytes().all(|c| c.is_ascii_alphabetic())).then(|| s.to_owned())
    }
    fn part(s: &mut &str, max: i32) -> Option<i32> {
        let count = s.bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=2).contains(&count) {
            return None;
        }
        let n = s[..count].parse::<i32>().ok()?;
        *s = &s[count..];
        (n <= max).then_some(n)
    }
    let standard = name(text.get(..3)?)?;
    let mut remaining = &text[3..];
    let sign = if let Some(rest) = remaining.strip_prefix('-') {
        remaining = rest;
        -1
    } else {
        remaining = remaining.strip_prefix('+').unwrap_or(remaining);
        1
    };
    let mut seconds = part(&mut remaining, 23)? * 3600;
    for multiplier in [60, 1] {
        let Some(rest) = remaining.strip_prefix(':') else {
            break;
        };
        remaining = rest;
        seconds += part(&mut remaining, 59)? * multiplier;
    }
    let summer = if remaining.is_empty() {
        String::new()
    } else {
        name(remaining)?
    };
    Some(Spec {
        west: sign * seconds,
        names: [standard, summer],
    })
}

#[derive(Clone, Copy)]
pub(super) struct Rule {
    pub(super) west: i32,
    pub(super) bias: i32,
    daylight: bool,
}

impl Rule {
    fn in_summer(self, standard: &libc::tm) -> bool {
        if !self.daylight {
            return false;
        }
        // Express both transitions in *standard* local time. A 2:00
        // daylight fall-back occurs at 1:00 on the standard clock.
        let recent = standard.tm_year >= 107;
        let (start, end) = if recent { (2, 10) } else { (3, 9) };
        let month = standard.tm_mon;
        if month != start && month != end {
            return month > start && month < end;
        }
        let first_sunday = 1 + (standard.tm_mday - 1 - standard.tm_wday).rem_euclid(7);
        let at = i64::from(standard.tm_mday) * 86_400
            + i64::from(standard.tm_hour * 3600 + standard.tm_min * 60 + standard.tm_sec);
        if month == start {
            let day = first_sunday + if recent { 7 } else { 0 };
            at >= i64::from(day) * 86_400 + 7200
        } else {
            let day = if recent {
                first_sunday
            } else {
                first_sunday + (31 - first_sunday) / 7 * 7
            };
            at < i64::from(day) * 86_400 + 7200 + i64::from(self.bias)
        }
    }

    fn local(self, seconds: i64) -> Option<libc::tm> {
        let standard = seconds.checked_sub(i64::from(self.west))?;
        let mut tm = host_tm(standard, false)?;
        if self.in_summer(&tm) {
            tm = host_tm(standard.checked_sub(i64::from(self.bias))?, false)?;
            tm.tm_isdst = 1;
        }
        Some(tm)
    }

    pub(super) fn make_time(self, wall: i64, daylight: i32) -> Option<(i64, libc::tm)> {
        let mut utc = wall.checked_add(i64::from(self.west))?;
        let mut local = self.local(utc)?;
        // During the repeated hour a negative flag selects standard time.
        // An explicit daylight flag disambiguates the earlier occurrence.
        if self.daylight && (daylight > 0 || (daylight < 0 && local.tm_isdst > 0)) {
            utc = utc.checked_add(i64::from(self.bias))?;
            local = self.local(utc)?;
        }
        Some((utc, local))
    }
}

fn host_default() -> Option<&'static (Rule, [String; 2])> {
    static HOST: OnceLock<Option<(Rule, [String; 2])>> = OnceLock::new();
    HOST.get_or_init(|| {
        let t = now();
        let year_start = t - (t % (365 * 86400));
        let jan = host_tm(year_start + 15 * 86400, true)?;
        let jul = host_tm(year_start + 196 * 86400, true)?;
        let (std_tm, dst_tm) = if jan.tm_gmtoff <= jul.tm_gmtoff {
            (jan, jul)
        } else {
            (jul, jan)
        };
        let name = |h: &libc::tm| {
            if h.tm_zone.is_null() {
                "UTC".to_owned()
            } else {
                unsafe { std::ffi::CStr::from_ptr(h.tm_zone) }
                    .to_string_lossy()
                    .into_owned()
            }
        };
        let rule = Rule {
            west: -(std_tm.tm_gmtoff as i32),
            daylight: dst_tm.tm_gmtoff != std_tm.tm_gmtoff,
            bias: -((dst_tm.tm_gmtoff - std_tm.tm_gmtoff) as i32),
        };
        Some((rule, [name(&std_tm), name(&dst_tm)]))
    })
    .as_ref()
}

// Keep the two public writable name buffers at stable addresses across
// _tzset calls. Replacing a slot in __tzname never redirects our writes.
struct Published {
    buffers: [usize; 2],
    guest: bool,
}
static PUBLISHED: Mutex<Published> = Mutex::new(Published {
    buffers: [0; 2],
    guest: false,
});
static GENERATION: AtomicU64 = AtomicU64::new(u64::MAX);

pub(super) fn ensure() {
    if GENERATION.load(Ordering::Acquire) != u64::from(crate::process::env_init_gen()) {
        refresh(false);
    }
}

pub(super) fn refresh(explicit: bool) {
    loop {
        // Snapshot before taking the time lock. CRT environment mutation
        // has its own lock, and SetEnvironmentVariable is Win32-only.
        let generation = crate::process::env_init_gen();
        let guest = if explicit || generation != 0 {
            super::super::runtime::getenv_string("TZ")
                .as_deref()
                .and_then(parse)
        } else {
            None
        };
        let (rule, names) = match &guest {
            Some(spec) => (
                Rule {
                    west: spec.west,
                    bias: -3600,
                    daylight: !spec.names[1].is_empty(),
                },
                &spec.names,
            ),
            None => {
                let Some((rule, names)) = host_default() else {
                    return;
                };
                (*rule, names)
            }
        };
        let mut published = crate::thread::defer_lock(&PUBLISHED);
        if crate::process::env_init_gen() != generation {
            continue;
        }
        if !explicit && GENERATION.load(Ordering::Relaxed) == u64::from(generation) {
            return;
        }
        for (index, name) in names.iter().enumerate() {
            let slot = &mut published.buffers[index];
            if *slot == 0 {
                *slot = Box::into_raw(Box::new([0u8; 64])) as usize;
            }
            let dst = *slot as *mut u8;
            let len = name.len().min(63);
            unsafe {
                std::ptr::copy_nonoverlapping(name.as_ptr(), dst, len);
                dst.add(len).write(0);
                (*TZNAME.0.get())[index] = dst;
            }
        }
        TIMEZONE.store(rule.west, Ordering::Relaxed);
        DAYLIGHT.store(i32::from(rule.daylight), Ordering::Relaxed);
        DSTBIAS.store(rule.bias, Ordering::Relaxed);
        published.guest = guest.is_some();
        GENERATION.store(u64::from(generation), Ordering::Release);
        return;
    }
}

pub(super) fn active() -> (Rule, bool) {
    ensure();
    let published = crate::thread::defer_lock(&PUBLISHED);
    let rule = Rule {
        west: TIMEZONE.load(Ordering::Relaxed),
        daylight: DAYLIGHT.load(Ordering::Relaxed) != 0,
        bias: DSTBIAS.load(Ordering::Relaxed),
    };
    (rule, published.guest)
}

pub(super) fn local(seconds: i64) -> Option<(libc::tm, i32)> {
    let (rule, guest) = active();
    let tm = if guest {
        rule.local(seconds)?
    } else {
        host_tm(seconds, true)?
    };
    Some((tm, rule.west))
}

pub(super) fn name(index: usize) -> Result<Option<Vec<u8>>, i32> {
    ensure();
    let _published = crate::thread::defer_lock(&PUBLISHED);
    let ptr = unsafe { (*TZNAME.0.get())[index] };
    if ptr.is_null() {
        return Ok(None);
    }
    crate::kernel32::memory::read_terminated_bytes::<1>(
        ptr as usize,
        crate::strings::DEFAULT_MAX_STR_LEN,
    )
    .map(Some)
    .map_err(time_text_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crt_zone_offsets_include_signed_minutes_seconds_and_optional_daylight() {
        for (text, west, names) in [
            ("UTC0", 0, ["UTC", ""]),
            ("GST-1GDT", -3_600, ["GST", "GDT"]),
            ("xxx+1:3:5zzz", 3_785, ["xxx", "zzz"]),
            ("IST-05:30", -19_800, ["IST", ""]),
            ("ABC-0:00:45", -45, ["ABC", ""]),
        ] {
            assert_eq!(
                parse(text),
                Some(Spec {
                    west,
                    names: names.map(String::from)
                })
            );
        }
        for text in [
            "",
            "AB",
            "ABCD",
            "PST8P",
            "TZ-3",
            "UTC01:99",
            "ABC-25",
            "America/New_York",
        ] {
            assert_eq!(parse(text), None);
        }
    }

    #[test]
    fn eastern_clock_obeys_both_us_transition_calendars_and_repeated_hours() {
        let eastern = Rule {
            west: 18_000,
            bias: -3_600,
            daylight: true,
        };
        for (spring, fall) in [
            (1_143_961_200, 1_162_101_600), // April and October 2006
            (1_173_596_400, 1_194_156_000), // March and November 2007
            (1_710_054_000, 1_730_613_600), // March and November 2024
        ] {
            for (t, expect) in [
                (spring - 1, (1, 59, 59, 0)),
                (spring, (3, 0, 0, 1)),
                (fall - 1, (1, 59, 59, 1)),
                (fall, (1, 0, 0, 0)),
            ] {
                let tm = eastern.local(t).unwrap();
                assert_eq!((tm.tm_hour, tm.tm_min, tm.tm_sec, tm.tm_isdst), expect);
                let wall = t - 18_000 + i64::from(tm.tm_isdst) * 3_600;
                assert_eq!(eastern.make_time(wall, tm.tm_isdst).unwrap().0, t);
            }
            let repeated = fall - 18_000 + 1_800;
            for (flag, t) in [(1, fall - 1_800), (0, fall + 1_800), (-1, fall + 1_800)] {
                assert_eq!(eastern.make_time(repeated, flag).unwrap().0, t);
            }
        }
        let east = Rule {
            west: -19_800,
            bias: -3_600,
            daylight: false,
        };
        let tm = east.local(0).unwrap();
        assert_eq!((tm.tm_hour, tm.tm_min, tm.tm_isdst), (5, 30, 0));
        assert_eq!(east.make_time(19_800, -1).unwrap().0, 0);
    }
}
