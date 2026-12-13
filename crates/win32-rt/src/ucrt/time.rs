//! ucrt time: `time_t` (64-bit) conversions, `strftime`, timezone globals,
//! and the `_Gettnames`/`_Getdays`/`_Getmonths` locale tables used by
//! msvcp140's time facets. Locale data is the "C" locale.
//!
//! Local time uses `localtime_r` (reentrant) — never `localtime()`, whose
//! TSD key aliases a Windows TEB slot under gs.

// Fixed-format strings, timezone queries and calendar conversion adapted
// from Wine 12.0-rc2 dlls/msvcrt/time.c (LGPL-2.1-or-later).
// Copyright 1996, 1998 Marcus Meissner, 1996 Jukka Iivonen,
// 1997, 2000 Uwe Bonnes, 2000 Jon Griffiths, 2004 Hans Leidekker.

use super::errno::{self, EINVAL, ERANGE};
use crate::strings::{cstr_slice, wide_vec_unaligned};
use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, Ordering};

/// Windows `struct tm`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Tm {
    pub tm_sec: i32,
    pub tm_min: i32,
    pub tm_hour: i32,
    pub tm_mday: i32,
    pub tm_mon: i32,
    pub tm_year: i32,
    pub tm_wday: i32,
    pub tm_yday: i32,
    pub tm_isdst: i32,
}

const DAYS_ABBR: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MON_ABBR: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const MONS: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

// UCRT applies distinct limits to UTC and local calendar conversion.
const MAX_TIME64: i64 = 0x7_9340_6fff;
const MIN_GMTIME64: i64 = -43_200;
const MAX_GMTIME64: i64 = MAX_TIME64 + 1_605_600;

fn host_tm(t: i64, local: bool) -> Option<libc::tm> {
    unsafe {
        let tt: libc::time_t = t;
        let mut tm: libc::tm = std::mem::zeroed();
        let r = if local { libc::localtime_r(&tt, &mut tm) } else { libc::gmtime_r(&tt, &mut tm) };
        if r.is_null() {
            None
        } else {
            Some(tm)
        }
    }
}

fn from_host(h: &libc::tm) -> Tm {
    Tm {
        tm_sec: h.tm_sec,
        tm_min: h.tm_min,
        tm_hour: h.tm_hour,
        tm_mday: h.tm_mday,
        tm_mon: h.tm_mon,
        tm_year: h.tm_year,
        tm_wday: h.tm_wday,
        tm_yday: h.tm_yday,
        tm_isdst: (h.tm_isdst > 0) as i32,
    }
}

fn to_host(t: &Tm) -> libc::tm {
    let mut h: libc::tm = unsafe { std::mem::zeroed() };
    h.tm_sec = t.tm_sec;
    h.tm_min = t.tm_min;
    h.tm_hour = t.tm_hour;
    h.tm_mday = t.tm_mday;
    h.tm_mon = t.tm_mon;
    h.tm_year = t.tm_year;
    h.tm_isdst = t.tm_isdst;
    h
}

thread_local! {
    static TM_BUF: RefCell<Box<Tm>> = RefCell::new(Box::default());
}

fn tls_tm(v: Tm) -> *mut Tm {
    TM_BUF.with(|b| {
        let mut b = b.borrow_mut();
        **b = v;
        &mut **b as *mut Tm
    })
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub unsafe extern "win64" fn _timespec32_get(out: *mut u8, base: i32) -> i32 {
    if out.is_null() || base != 1 {
        return 0;
    }
    // The 32-bit CRT layout has two LONG fields. Check for the 2038
    // overflow before modifying either of the caller's fields.
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    if libc::clock_gettime(libc::CLOCK_REALTIME, &mut ts) != 0 {
        return 0;
    }
    let Ok(seconds) = i32::try_from(ts.tv_sec) else {
        return 0;
    };
    out.cast::<[i32; 2]>().write_unaligned([seconds, ts.tv_nsec as i32]);
    base
}

pub unsafe extern "win64" fn _time64(out: *mut i64) -> i64 {
    let t = now();
    if !out.is_null() {
        out.write_unaligned(t);
    }
    t
}
pub unsafe extern "win64" fn _time32(out: *mut i32) -> i32 {
    let t = i32::try_from(now()).unwrap_or(-1);
    if !out.is_null() {
        out.write_unaligned(t);
    }
    t
}

fn time_error(error: i32) -> i32 {
    errno::set(error);
    error
}

fn bad_parameter(name: &str) -> i32 {
    errno::set(EINVAL);
    super::runtime::invalid_parameter(name);
    EINVAL
}

unsafe fn calendar_time<T: Copy + Into<i64>>(out: *mut Tm, t: *const T, local: bool) -> i32 {
    if out.is_null() {
        return time_error(EINVAL);
    }
    if !t.is_null() {
        let seconds = t.read_unaligned().into();
        let range = if local { 0..=MAX_TIME64 } else { MIN_GMTIME64..=MAX_GMTIME64 };
        if range.contains(&seconds) {
            if let Some(h) = host_tm(seconds, local) {
                out.write_unaligned(from_host(&h));
                return 0;
            }
        }
    }
    // An invalid time initializes all nine i32 members to -1.
    out.cast::<u8>().write_bytes(0xff, std::mem::size_of::<Tm>());
    time_error(EINVAL)
}

pub unsafe extern "win64" fn _gmtime64_s(out: *mut Tm, t: *const i64) -> i32 {
    calendar_time(out, t, false)
}
pub unsafe extern "win64" fn _gmtime32_s(out: *mut Tm, t: *const i32) -> i32 {
    calendar_time(out, t, false)
}
pub unsafe extern "win64" fn _localtime64_s(out: *mut Tm, t: *const i64) -> i32 {
    calendar_time(out, t, true)
}
pub unsafe extern "win64" fn _localtime32_s(out: *mut Tm, t: *const i32) -> i32 {
    calendar_time(out, t, true)
}

unsafe fn calendar_tls<T: Copy + Into<i64>>(t: *const T, local: bool) -> *mut Tm {
    let mut tm = Tm::default();
    if calendar_time(&mut tm, t, local) != 0 {
        return std::ptr::null_mut();
    }
    tls_tm(tm)
}

pub unsafe extern "win64" fn _gmtime64(t: *const i64) -> *mut Tm {
    calendar_tls(t, false)
}
pub unsafe extern "win64" fn _localtime64(t: *const i64) -> *mut Tm {
    calendar_tls(t, true)
}
pub unsafe extern "win64" fn _gmtime32(t: *const i32) -> *mut Tm {
    if t.is_null() { std::ptr::null_mut() } else { calendar_tls(t, false) }
}
pub unsafe extern "win64" fn _localtime32(t: *const i32) -> *mut Tm {
    if t.is_null() { std::ptr::null_mut() } else { calendar_tls(t, true) }
}

pub unsafe extern "win64" fn _mktime64(tm: *mut Tm) -> i64 {
    if tm.is_null() {
        super::errno::set(super::errno::EINVAL);
        return -1;
    }
    let mut h = to_host(&tm.read_unaligned());
    let t = libc::mktime(&mut h);
    if t < 0 || t > MAX_TIME64 {
        super::errno::set(super::errno::EINVAL);
        return -1;
    }
    tm.write_unaligned(from_host(&h));
    t
}
pub unsafe extern "win64" fn _mktime32(tm: *mut Tm) -> i32 {
    let t = _mktime64(tm);
    if t > i32::MAX as i64 {
        return -1;
    }
    t as i32
}
pub unsafe extern "win64" fn _mkgmtime64(tm: *mut Tm) -> i64 {
    if tm.is_null() {
        super::errno::set(super::errno::EINVAL);
        return -1;
    }
    let mut h = to_host(&tm.read_unaligned());
    let t = libc::timegm(&mut h);
    if t < 0 || t > MAX_TIME64 {
        return -1;
    }
    h.tm_isdst = 0;
    tm.write_unaligned(from_host(&h));
    t
}
pub unsafe extern "win64" fn _mkgmtime32(tm: *mut Tm) -> i32 {
    i32::try_from(_mkgmtime64(tm)).unwrap_or(-1)
}

pub extern "win64" fn _difftime64(a: i64, b: i64) -> f64 {
    a.wrapping_sub(b) as f64
}
pub extern "win64" fn _difftime32(a: i32, b: i32) -> f64 {
    (a as i64 - b as i64) as f64
}

/// `clock()`: milliseconds of wall time since process start (Windows semantics).
pub extern "win64" fn clock() -> i32 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as i32
}

/// `struct __timeb64 { __time64_t time; unsigned short millitm; short timezone; short dstflag; }`
#[repr(C)]
pub struct Timeb64 {
    time: i64,
    millitm: u16,
    timezone: i16,
    dstflag: i16,
}

#[repr(C)]
pub struct Timeb32 {
    time: i32,
    millitm: u16,
    timezone: i16,
    dstflag: i16,
}

const _: () = assert!(std::mem::size_of::<Timeb32>() == 12);
const _: () = assert!(std::mem::size_of::<Timeb64>() == 16);

unsafe fn current_timeb() -> Option<Timeb64> {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?;
    _tzset();
    let h = host_tm(d.as_secs() as i64, true)?;
    Some(Timeb64 {
        time: d.as_secs() as i64,
        millitm: d.subsec_millis() as u16,
        timezone: (TIMEZONE.load(Ordering::Relaxed) / 60) as i16,
        dstflag: (h.tm_isdst > 0) as i16,
    })
}

pub unsafe extern "win64" fn _ftime64_s(tb: *mut Timeb64) -> i32 {
    if tb.is_null() {
        return bad_parameter("_ftime64_s");
    }
    let Some(value) = current_timeb() else { return time_error(EINVAL) };
    tb.write_unaligned(value);
    0
}
pub unsafe extern "win64" fn _ftime64(tb: *mut Timeb64) {
    _ftime64_s(tb);
}
pub unsafe extern "win64" fn _ftime32_s(tb: *mut Timeb32) -> i32 {
    if tb.is_null() {
        return bad_parameter("_ftime32_s");
    }
    let Some(value) = current_timeb() else { return time_error(EINVAL) };
    tb.write_unaligned(Timeb32 {
        time: value.time as i32,
        millitm: value.millitm,
        timezone: value.timezone,
        dstflag: value.dstflag,
    });
    0
}
pub unsafe extern "win64" fn _ftime32(tb: *mut Timeb32) {
    _ftime32_s(tb);
}

// ---------------------------------------------------------------------------
// Timezone globals
// ---------------------------------------------------------------------------

static DAYLIGHT: AtomicI32 = AtomicI32::new(0);
static TIMEZONE: AtomicI32 = AtomicI32::new(0);
static DSTBIAS: AtomicI32 = AtomicI32::new(-3600);
struct TzNames(std::cell::UnsafeCell<[*mut u8; 2]>);
unsafe impl Sync for TzNames {}
static TZNAME: TzNames = TzNames(std::cell::UnsafeCell::new([std::ptr::null_mut(); 2]));

pub unsafe extern "win64" fn _tzset() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let t = now();
        // Probe January and July to find standard vs daylight offsets.
        let year_start = t - (t % (365 * 86400));
        let jan = host_tm(year_start + 15 * 86400, true);
        let jul = host_tm(year_start + 196 * 86400, true);
        let (std_tm, dst_tm) = match (jan, jul) {
            (Some(a), Some(b)) if a.tm_gmtoff <= b.tm_gmtoff => (a, b),
            (Some(a), Some(b)) => (b, a),
            _ => return,
        };
        TIMEZONE.store(-(std_tm.tm_gmtoff as i32), Ordering::Relaxed);
        DAYLIGHT.store((dst_tm.tm_gmtoff != std_tm.tm_gmtoff) as i32, Ordering::Relaxed);
        DSTBIAS.store(-((dst_tm.tm_gmtoff - std_tm.tm_gmtoff) as i32), Ordering::Relaxed);
        let name = |h: &libc::tm| {
            if h.tm_zone.is_null() {
                "UTC".to_string()
            } else {
                std::ffi::CStr::from_ptr(h.tm_zone).to_string_lossy().into_owned()
            }
        };
        let names = &mut *TZNAME.0.get();
        names[0] = crate::strings::leak_ansi_z(&name(&std_tm));
        names[1] = crate::strings::leak_ansi_z(&name(&dst_tm));
    });
}

pub unsafe extern "win64" fn __daylight() -> *mut i32 {
    _tzset();
    DAYLIGHT.as_ptr()
}
pub unsafe extern "win64" fn __timezone() -> *mut i32 {
    _tzset();
    TIMEZONE.as_ptr()
}
pub unsafe extern "win64" fn __dstbias() -> *mut i32 {
    _tzset();
    DSTBIAS.as_ptr()
}
pub unsafe extern "win64" fn __tzname() -> *mut *mut u8 {
    _tzset();
    TZNAME.0.get() as *mut *mut u8
}
unsafe fn timezone_value(out: *mut i32, value: &AtomicI32, name: &str) -> i32 {
    if out.is_null() {
        return bad_parameter(name);
    }
    _tzset();
    out.write_unaligned(value.load(Ordering::Relaxed));
    0
}

pub unsafe extern "win64" fn _get_timezone(p: *mut i32) -> i32 {
    timezone_value(p, &TIMEZONE, "_get_timezone")
}
pub unsafe extern "win64" fn _get_daylight(p: *mut i32) -> i32 {
    timezone_value(p, &DAYLIGHT, "_get_daylight")
}
pub unsafe extern "win64" fn _get_dstbias(p: *mut i32) -> i32 {
    timezone_value(p, &DSTBIAS, "_get_dstbias")
}

pub unsafe extern "win64" fn _get_tzname(len: *mut usize, buf: *mut u8, size: usize, index: i32) -> i32 {
    if !(0..=1).contains(&index) || len.is_null() || buf.is_null() != (size == 0) {
        return time_error(EINVAL);
    }
    let name = __tzname().add(index as usize).read_unaligned();
    if name.is_null() {
        return time_error(EINVAL);
    }
    let needed = crate::strings::strlen(name) + 1;
    len.write_unaligned(needed);
    if !buf.is_null() {
        if needed > size {
            buf.write(0);
            return ERANGE;
        }
        std::ptr::copy(name, buf, needed);
    }
    0
}

// ---------------------------------------------------------------------------
// strftime
// ---------------------------------------------------------------------------

fn iso_week(tm: &Tm) -> (i32, i32) {
    // ISO 8601 week number and year.
    let wday = (tm.tm_wday + 6) % 7; // Monday = 0
    let mut year = tm.tm_year + 1900;
    let mut week = (tm.tm_yday - wday + 10) / 7;
    let is_leap = |y: i32| (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    if week < 1 {
        year -= 1;
        let dec31_yday = if is_leap(year) { 365 } else { 364 };
        let dec31_wday = (wday - tm.tm_yday - 1).rem_euclid(7);
        week = (dec31_yday - dec31_wday + 10) / 7;
    } else {
        let days_in_year = if is_leap(year) { 366 } else { 365 };
        if week == 53 && (days_in_year - tm.tm_yday) <= (3 - wday).max(0) {
            week = 1;
            year += 1;
        }
    }
    (week, year)
}

fn format_win_picture(pic: &str, tm: &Tm, names: &super::locale::TimeLocaleNames) -> String {
    let chars: Vec<char> = pic.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let wd = tm.tm_wday.clamp(0, 6) as usize;
    let mo = tm.tm_mon.clamp(0, 11) as usize;
    let year = tm.tm_year + 1900;
    let h12 = if tm.tm_hour % 12 == 0 { 12 } else { tm.tm_hour % 12 };
    let ampm = &names.ampm[(tm.tm_hour >= 12) as usize];
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\'' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if i + 1 < chars.len() && chars[i + 1] == '\'' {
                        out.push('\'');
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    out.push(chars[i]);
                    i += 1;
                }
            }
            continue;
        }
        if matches!(ch, 'd' | 'M' | 'y' | 'H' | 'h' | 'm' | 's' | 't') {
            let start = i;
            while i < chars.len() && chars[i] == ch {
                i += 1;
            }
            let n = i - start;
            match ch {
                'd' => match n {
                    1 => out.push_str(&format!("{}", tm.tm_mday)),
                    2 => out.push_str(&format!("{:02}", tm.tm_mday)),
                    3 => out.push_str(&names.days_abbr[wd]),
                    _ => out.push_str(&names.days[wd]),
                },
                'M' => match n {
                    1 => out.push_str(&format!("{}", tm.tm_mon + 1)),
                    2 => out.push_str(&format!("{:02}", tm.tm_mon + 1)),
                    3 => out.push_str(&names.mon_abbr[mo]),
                    _ => out.push_str(&names.mons[mo]),
                },
                'y' => {
                    if n >= 4 {
                        out.push_str(&format!("{year:04}"));
                    } else if n == 2 {
                        out.push_str(&format!("{:02}", year.rem_euclid(100)));
                    } else {
                        out.push_str(&format!("{}", year.rem_euclid(100)));
                    }
                }
                'H' => {
                    if n >= 2 {
                        out.push_str(&format!("{:02}", tm.tm_hour));
                    } else {
                        out.push_str(&format!("{}", tm.tm_hour));
                    }
                }
                'h' => {
                    if n >= 2 {
                        out.push_str(&format!("{h12:02}"));
                    } else {
                        out.push_str(&format!("{h12}"));
                    }
                }
                'm' => {
                    if n >= 2 {
                        out.push_str(&format!("{:02}", tm.tm_min));
                    } else {
                        out.push_str(&format!("{}", tm.tm_min));
                    }
                }
                's' => {
                    if n >= 2 {
                        out.push_str(&format!("{:02}", tm.tm_sec));
                    } else {
                        out.push_str(&format!("{}", tm.tm_sec));
                    }
                }
                't' => {
                    if n >= 2 {
                        out.push_str(ampm);
                    } else if let Some(first) = ampm.chars().next() {
                        out.push(first);
                    }
                }
                _ => {}
            }
        } else {
            out.push(ch);
            i += 1;
        }
    }
    out
}

/// Format per C-locale strftime. Returns `None` for invalid input.
pub fn strftime_str(fmt: &[u32], tm: &Tm) -> Option<String> {
    let names = super::locale::TimeLocaleNames {
        is_c: true,
        cp: 0,
        bcp47: String::new(),
        days_abbr: DAYS_ABBR.map(String::from),
        days: DAYS.map(String::from),
        mon_abbr: MON_ABBR.map(String::from),
        mons: MONS.map(String::from),
        ampm: ["AM".into(), "PM".into()],
        short_date: "MM/dd/yy".into(),
        long_date: "dddd, MMMM dd, yyyy".into(),
        time_fmt: "HH:mm:ss".into(),
    };
    strftime_str_with_names(fmt, tm, &names)
}

fn strftime_str_with_names(fmt: &[u32], tm: &Tm, names: &super::locale::TimeLocaleNames) -> Option<String> {
    let mut out = String::new();
    let mut i = 0;
    let wd = tm.tm_wday.clamp(0, 6) as usize;
    let mo = tm.tm_mon.clamp(0, 11) as usize;
    while i < fmt.len() {
        let c = fmt[i];
        if c != '%' as u32 {
            out.push(char::from_u32(c).unwrap_or('?'));
            i += 1;
            continue;
        }
        i += 1;
        let mut alt = false;
        if i < fmt.len() && fmt[i] == '#' as u32 {
            alt = true;
            i += 1;
        }
        if i >= fmt.len() {
            return None;
        }
        let spec = char::from_u32(fmt[i]).unwrap_or('?');
        i += 1;
        let num = |v: i32, w: usize| if alt { format!("{v}") } else { format!("{v:0w$}") };
        let h12 = if tm.tm_hour % 12 == 0 { 12 } else { tm.tm_hour % 12 };
        let ampm = &names.ampm[(tm.tm_hour >= 12) as usize];
        let s = match spec {
            'a' => names.days_abbr[wd].clone(),
            'A' => names.days[wd].clone(),
            'b' | 'h' => names.mon_abbr[mo].clone(),
            'B' => names.mons[mo].clone(),
            'c' => {
                if names.is_c {
                    if alt {
                        format!(
                            "{}, {} {:02}, {} {:02}:{:02}:{:02}",
                            names.days[wd],
                            names.mons[mo],
                            tm.tm_mday,
                            tm.tm_year + 1900,
                            tm.tm_hour,
                            tm.tm_min,
                            tm.tm_sec
                        )
                    } else {
                        format!(
                            "{:02}/{:02}/{:02} {:02}:{:02}:{:02}",
                            tm.tm_mon + 1,
                            tm.tm_mday,
                            (tm.tm_year + 1900) % 100,
                            tm.tm_hour,
                            tm.tm_min,
                            tm.tm_sec
                        )
                    }
                } else {
                    let d = format_win_picture(if alt { &names.long_date } else { &names.short_date }, tm, names);
                    let t = format_win_picture(&names.time_fmt, tm, names);
                    format!("{d} {t}")
                }
            }
            'C' => num((tm.tm_year + 1900) / 100, 2),
            'd' => num(tm.tm_mday, 2),
            'D' => format!("{:02}/{:02}/{:02}", tm.tm_mon + 1, tm.tm_mday, (tm.tm_year + 1900) % 100),
            'e' => format!("{:2}", tm.tm_mday),
            'F' => format!("{:04}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday),
            'g' => num(iso_week(tm).1 % 100, 2),
            'G' => format!("{}", iso_week(tm).1),
            'H' => num(tm.tm_hour, 2),
            'I' => num(h12, 2),
            'j' => num(tm.tm_yday + 1, 3),
            'm' => num(tm.tm_mon + 1, 2),
            'M' => num(tm.tm_min, 2),
            'n' => "\n".into(),
            'p' => ampm.clone(),
            'r' => format!("{:02}:{:02}:{:02} {}", h12, tm.tm_min, tm.tm_sec, ampm),
            'R' => format!("{:02}:{:02}", tm.tm_hour, tm.tm_min),
            'S' => num(tm.tm_sec, 2),
            't' => "\t".into(),
            'T' => format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec),
            'X' => {
                if names.is_c {
                    format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
                } else {
                    format_win_picture(&names.time_fmt, tm, names)
                }
            }
            'u' => format!("{}", if tm.tm_wday == 0 { 7 } else { tm.tm_wday }),
            'U' => num((tm.tm_yday + 7 - tm.tm_wday) / 7, 2),
            'V' => num(iso_week(tm).0, 2),
            'w' => format!("{}", tm.tm_wday),
            'W' => num((tm.tm_yday + 7 - (tm.tm_wday + 6) % 7) / 7, 2),
            'x' => {
                if names.is_c {
                    if alt {
                        format!("{}, {} {:02}, {}", names.days[wd], names.mons[mo], tm.tm_mday, tm.tm_year + 1900)
                    } else {
                        format!("{:02}/{:02}/{:02}", tm.tm_mon + 1, tm.tm_mday, (tm.tm_year + 1900) % 100)
                    }
                } else {
                    format_win_picture(if alt { &names.long_date } else { &names.short_date }, tm, names)
                }
            }
            'y' => num((tm.tm_year + 1900) % 100, 2),
            'Y' => format!("{}", tm.tm_year + 1900),
            'z' => {
                let off = -unsafe {
                    _tzset();
                    TIMEZONE.load(Ordering::Relaxed)
                } + if tm.tm_isdst > 0 { -DSTBIAS.load(Ordering::Relaxed) } else { 0 };
                format!("{}{:02}{:02}", if off < 0 { '-' } else { '+' }, off.abs() / 3600, (off.abs() % 3600) / 60)
            }
            'Z' => unsafe {
                _tzset();
                let p = (*TZNAME.0.get())[(tm.tm_isdst > 0) as usize];
                if p.is_null() {
                    String::new()
                } else {
                    String::from_utf8_lossy(cstr_slice(p)).into_owned()
                }
            },
            '%' => "%".into(),
            _ => return None,
        };
        out.push_str(&s);
    }
    Some(out)
}

unsafe fn time_names_from_snapshot(ptr: *mut c_void) -> super::locale::TimeLocaleNames {
    let d = std::ptr::read_unaligned(ptr as *const LcTimeData);
    let snapshot_cp = if crate::heap::size(ptr).is_some_and(|sz| sz >= std::mem::size_of::<LcTimeSnapshot>()) {
        let snap = std::ptr::read_unaligned(ptr as *const LcTimeSnapshot);
        if snap.magic == LC_TIME_SNAPSHOT_MAGIC {
            Some(snap.cp)
        } else {
            None
        }
    } else {
        None
    };
    let read_pair = |w: *const u16, a: *const u8, fallback: &str| -> String {
        if !w.is_null() {
            crate::strings::from_wide(w)
        } else if !a.is_null() {
            String::from_utf8_lossy(cstr_slice(a)).into_owned()
        } else {
            fallback.to_string()
        }
    };
    let bcp47 = if !d.w_ww_locale_name.is_null() {
        crate::strings::from_wide(d.w_ww_locale_name)
    } else {
        String::new()
    };
    let days_abbr: [String; 7] = std::array::from_fn(|i| read_pair(d.w_wday_abbr[i], d.wday_abbr[i], DAYS_ABBR[i]));
    let days: [String; 7] = std::array::from_fn(|i| read_pair(d.w_wday[i], d.wday[i], DAYS[i]));
    let mon_abbr: [String; 12] = std::array::from_fn(|i| read_pair(d.w_month_abbr[i], d.month_abbr[i], MON_ABBR[i]));
    let mons: [String; 12] = std::array::from_fn(|i| read_pair(d.w_month[i], d.month[i], MONS[i]));
    let ampm = [
        read_pair(d.w_ampm[0], d.ampm[0], "AM"),
        read_pair(d.w_ampm[1], d.ampm[1], "PM"),
    ];
    let short_date = read_pair(d.w_ww_sdatefmt, d.ww_sdatefmt, "MM/dd/yy");
    let long_date = read_pair(d.w_ww_ldatefmt, d.ww_ldatefmt, "dddd, MMMM dd, yyyy");
    let time_fmt = read_pair(d.w_ww_timefmt, d.ww_timefmt, "HH:mm:ss");
    let is_c = bcp47.is_empty();
    let cp = if let Some(cp) = snapshot_cp {
        cp
    } else if is_c {
        0
    } else {
        let default_cp = crate::kernel32::string::resolve_locale_tag(&bcp47)
            .and_then(|loc| crate::kernel32::string::locale_info_for(&loc, 0x1004))
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&c| c != 0 && crate::kernel32::string::valid_cp(c))
            .unwrap_or(65001);
        // Fallback for caller-synthesized `LcTimeData` without our trailing snapshot trailer:
        // distinguish `<locale>.utf8` from `<locale>.<ansi_cp>` via stored narrow strings.
        let mut is_utf8 = default_cp == 65001;
        if !is_utf8 {
            for (ptr_a, s) in d
                .month
                .iter()
                .zip(mons.iter())
                .chain(d.wday.iter().zip(days.iter()))
            {
                if !ptr_a.is_null() && !s.is_ascii() {
                    let raw = cstr_slice(*ptr_a);
                    let cp_enc = super::locale::encode_in_cp(s, default_cp);
                    if raw == s.as_bytes() && raw != cp_enc.as_slice() {
                        is_utf8 = true;
                        break;
                    }
                }
            }
        }
        if is_utf8 { 65001 } else { default_cp }
    };
    super::locale::TimeLocaleNames {
        is_c,
        cp,
        bcp47,
        days_abbr,
        days,
        mon_abbr,
        mons,
        ampm,
        short_date,
        long_date,
        time_fmt,
    }
}

unsafe fn strftime_with_names(
    buf: *mut u8,
    max: usize,
    fmt: *const u8,
    tm: *const Tm,
    names: &super::locale::TimeLocaleNames,
) -> usize {
    if buf.is_null() || fmt.is_null() || tm.is_null() || max == 0 {
        super::errno::set(super::errno::EINVAL);
        return 0;
    }
    let raw = cstr_slice(fmt);
    let f: Vec<u32> = if names.cp != 0 && names.cp != 65001 {
        let w = crate::kernel32::string::decode_cp_to_utf16(names.cp, raw)
            .unwrap_or_else(|_| String::from_utf8_lossy(raw).encode_utf16().collect());
        String::from_utf16_lossy(&w).chars().map(|c| c as u32).collect()
    } else if names.cp == 65001 {
        String::from_utf8_lossy(raw).chars().map(|c| c as u32).collect()
    } else {
        raw.iter().map(|&b| b as u32).collect()
    };
    let Some(s) = strftime_str_with_names(&f, &tm.read_unaligned(), names) else {
        buf.write_unaligned(0);
        super::errno::set(super::errno::EINVAL);
        super::runtime::invalid_parameter("strftime: bad format");
        return 0;
    };
    let bytes = super::locale::encode_in_cp(&s, names.cp);
    if bytes.len() >= max {
        *buf = 0;
        super::errno::set(super::errno::ERANGE);
        return 0;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
    *buf.add(bytes.len()) = 0;
    bytes.len()
}

unsafe fn wcsftime_with_names(
    buf: *mut u16,
    max: usize,
    fmt: *const u16,
    tm: *const Tm,
    names: &super::locale::TimeLocaleNames,
) -> usize {
    if buf.is_null() || fmt.is_null() || tm.is_null() || max == 0 {
        super::errno::set(super::errno::EINVAL);
        return 0;
    }
    let f: Vec<u32> = String::from_utf16_lossy(&wide_vec_unaligned(fmt)).chars().map(|c| c as u32).collect();
    let Some(s) = strftime_str_with_names(&f, &tm.read_unaligned(), names) else {
        buf.write_unaligned(0);
        super::errno::set(super::errno::EINVAL);
        return 0;
    };
    let w: Vec<u16> = s.encode_utf16().collect();
    if w.len() >= max {
        std::ptr::write_unaligned(buf, 0);
        super::errno::set(super::errno::ERANGE);
        return 0;
    }
    std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, buf as *mut u8, w.len() * 2);
    std::ptr::write_unaligned(buf.add(w.len()), 0);
    w.len()
}

pub unsafe extern "win64" fn strftime(buf: *mut u8, max: usize, fmt: *const u8, tm: *const Tm) -> usize {
    strftime_with_names(buf, max, fmt, tm, super::locale::time_locale_names(std::ptr::null_mut()))
}
pub unsafe extern "win64" fn _strftime_l(buf: *mut u8, max: usize, fmt: *const u8, tm: *const Tm, l: *mut c_void) -> usize {
    strftime_with_names(buf, max, fmt, tm, super::locale::time_locale_names(l))
}
pub unsafe extern "win64" fn _Strftime(buf: *mut u8, max: usize, fmt: *const u8, tm: *const Tm, names: *mut c_void) -> usize {
    if names.is_null() {
        strftime_with_names(buf, max, fmt, tm, super::locale::time_locale_names(std::ptr::null_mut()))
    } else {
        let snap = time_names_from_snapshot(names);
        strftime_with_names(buf, max, fmt, tm, &snap)
    }
}
pub unsafe extern "win64" fn wcsftime(buf: *mut u16, max: usize, fmt: *const u16, tm: *const Tm) -> usize {
    wcsftime_with_names(buf, max, fmt, tm, super::locale::time_locale_names(std::ptr::null_mut()))
}
pub unsafe extern "win64" fn _wcsftime_l(buf: *mut u16, max: usize, fmt: *const u16, tm: *const Tm, l: *mut c_void) -> usize {
    wcsftime_with_names(buf, max, fmt, tm, super::locale::time_locale_names(l))
}
pub unsafe extern "win64" fn _Wcsftime(buf: *mut u16, max: usize, fmt: *const u16, tm: *const Tm, names: *mut c_void) -> usize {
    if names.is_null() {
        wcsftime_with_names(buf, max, fmt, tm, super::locale::time_locale_names(std::ptr::null_mut()))
    } else {
        let snap = time_names_from_snapshot(names);
        wcsftime_with_names(buf, max, fmt, tm, &snap)
    }
}

// These fixed, locale-independent formats always include their terminator.
// Use byte-sized local storage and widen one unit at a time for odd guest
// pointers. No host strftime locale or time-zone string is involved.
unsafe fn write_fixed<T: From<u8>>(out: *mut T, text: &[u8]) {
    for (i, &b) in text.iter().enumerate() {
        out.add(i).write_unaligned(T::from(b));
    }
}

fn digits2(v: i32) -> [u8; 2] {
    [b'0' + (v / 10 % 10) as u8, b'0' + (v % 10) as u8]
}

unsafe fn fixed_now<T: From<u8>>(out: *mut T, size: usize, date: bool) -> i32 {
    if out.is_null() {
        return time_error(EINVAL);
    }
    if size < 9 {
        if size != 0 {
            out.write_unaligned(T::from(0));
        }
        return time_error(ERANGE);
    }
    let Some(local) = host_tm(now(), true) else {
        out.write_unaligned(T::from(0));
        return time_error(EINVAL);
    };
    let (a, b, c, sep) = if date {
        (local.tm_mon + 1, local.tm_mday, local.tm_year, b'/')
    } else {
        (local.tm_hour, local.tm_min, local.tm_sec, b':')
    };
    let mut text = [0u8; 9];
    text[0..2].copy_from_slice(&digits2(a));
    text[2] = sep;
    text[3..5].copy_from_slice(&digits2(b));
    text[5] = sep;
    text[6..8].copy_from_slice(&digits2(c));
    write_fixed(out, &text);
    0
}

macro_rules! fixed_time {
    ($plain:ident, $secure:ident, $unit:ty, $date:literal) => {
        pub unsafe extern "win64" fn $plain(out: *mut $unit) -> *mut $unit {
            if fixed_now(out, 9, $date) == 0 { out } else { std::ptr::null_mut() }
        }
        pub unsafe extern "win64" fn $secure(out: *mut $unit, size: usize) -> i32 {
            fixed_now(out, size, $date)
        }
    };
}

fixed_time!(_strdate, _strdate_s, u8, true);
fixed_time!(_strtime, _strtime_s, u8, false);
fixed_time!(_wstrdate, _wstrdate_s, u16, true);
fixed_time!(_wstrtime, _wstrtime_s, u16, false);
// @exports _strdate _strdate_s _strtime _strtime_s _wstrdate _wstrdate_s _wstrtime _wstrtime_s

thread_local! {
    static ASC: std::cell::UnsafeCell<[u8; 26]> = const { std::cell::UnsafeCell::new([0; 26]) };
    static WASC: std::cell::UnsafeCell<[u16; 26]> = const { std::cell::UnsafeCell::new([0; 26]) };
}

fn fixed_calendar(tm: Tm, legacy: bool) -> Option<[u8; 26]> {
    let weekday = DAYS_ABBR.get(tm.tm_wday as usize)?;
    let month = MON_ABBR.get(tm.tm_mon as usize)?;
    let year = i64::from(tm.tm_year) + 1900;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = [31, 28 + i32::from(leap), 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if tm.tm_year < 0 || !(0..=days[tm.tm_mon as usize]).contains(&tm.tm_mday)
        || !(0..24).contains(&tm.tm_hour) || !(0..60).contains(&tm.tm_min)
        || !(0..60).contains(&tm.tm_sec)
    {
        return None;
    }
    let mut text = *b"Sun Jan 00 00:00:00 0000\n\0";
    text[0..3].copy_from_slice(weekday.as_bytes());
    text[4..7].copy_from_slice(month.as_bytes());
    text[8..10].copy_from_slice(&digits2(tm.tm_mday));
    if !legacy && text[8] == b'0' {
        text[8] = b' ';
    }
    text[11..13].copy_from_slice(&digits2(tm.tm_hour));
    text[14..16].copy_from_slice(&digits2(tm.tm_min));
    text[17..19].copy_from_slice(&digits2(tm.tm_sec));
    // MSVCRT preserves its 26-byte layout even beyond 9999. Wine tests
    // explicitly exercise both 10000 and 266000, which both yield ":000".
    text[20] = b'0'.wrapping_add((year / 1000) as u8);
    text[21] += (year / 100 % 10) as u8;
    text[22..24].copy_from_slice(&digits2((year % 100) as i32));
    Some(text)
}

pub(crate) unsafe fn asctime_into<T: From<u8>>(
    out: *mut T, size: usize, tm: *const Tm, legacy: bool, secure: bool,
) -> i32 {
    if !out.is_null() && size != 0 {
        out.write_unaligned(T::from(0));
    }
    if !out.is_null() && size >= 26 && !tm.is_null() {
        if let Some(text) = fixed_calendar(tm.read_unaligned(), legacy) {
            write_fixed(out, &text);
            return 0;
        }
    }
    if secure { bad_parameter("asctime_s") } else { time_error(EINVAL) }
}

pub(crate) unsafe fn asctime_narrow(tm: *const Tm, legacy: bool) -> *mut u8 {
    let out = ASC.with(|cell| cell.get().cast::<u8>());
    if asctime_into(out, 26, tm, legacy, false) == 0 { out } else { std::ptr::null_mut() }
}

pub(crate) unsafe fn asctime_wide(tm: *const Tm, legacy: bool) -> *mut u16 {
    let out = WASC.with(|cell| cell.get().cast::<u16>());
    if asctime_into(out, 26, tm, legacy, false) == 0 { out } else { std::ptr::null_mut() }
}

pub unsafe extern "win64" fn asctime_s(buf: *mut u8, size: usize, tm: *const Tm) -> i32 {
    asctime_into(buf, size, tm, false, true)
}

pub unsafe extern "win64" fn _wasctime_s(buf: *mut u16, size: usize, tm: *const Tm) -> i32 {
    asctime_into(buf, size, tm, false, true)
}

pub unsafe extern "win64" fn asctime(tm: *const Tm) -> *mut u8 {
    asctime_narrow(tm, false)
}

pub unsafe extern "win64" fn _wasctime(tm: *const Tm) -> *mut u16 {
    asctime_wide(tm, false)
}

pub(crate) unsafe fn ctime_into<T: Copy + Into<i64>, U: From<u8>>(
    out: *mut U, size: usize, seconds: *const T, legacy: bool,
) -> i32 {
    let wide = std::mem::size_of::<U>() == 2;
    if out.is_null() || size == 0 || (!wide && size < 26) {
        return bad_parameter("ctime_s");
    }
    out.write_unaligned(U::from(0));
    if seconds.is_null() {
        return bad_parameter("ctime_s");
    }
    let t = seconds.read_unaligned().into();
    if !(0..=MAX_TIME64).contains(&t) {
        return if wide { bad_parameter("_wctime_s") } else { time_error(EINVAL) };
    }
    let mut tm = Tm::default();
    let rc = _localtime64_s(&mut tm, &t);
    if rc != 0 { return rc; }
    asctime_into(out, size, &tm, legacy, true)
}

// Win64 ctime aliases use a 64-bit timestamp. The older runtimes use zero
// padding for single-digit days while UCRT uses the C89 space padding.
macro_rules! calendar_exports {
    ($name:ident, $secure:ident, $time:ty, $unit:ty, $local:ident, $fmt:ident, $legacy:literal) => {
        pub unsafe extern "win64" fn $name(t: *const $time) -> *mut $unit {
            let tm = $crate::ucrt::time::$local(t);
            if tm.is_null() { std::ptr::null_mut() } else { $fmt(tm) }
        }
        pub unsafe extern "win64" fn $secure(out: *mut $unit, size: usize, t: *const $time) -> i32 {
            $crate::ucrt::time::ctime_into(out, size, t, $legacy)
        }
    };
}
pub(crate) use calendar_exports;

calendar_exports!(_ctime32, _ctime32_s, i32, u8, _localtime32, asctime, false);
calendar_exports!(_ctime64, _ctime64_s, i64, u8, _localtime64, asctime, false);
calendar_exports!(_wctime32, _wctime32_s, i32, u16, _localtime32, _wasctime, false);
calendar_exports!(_wctime64, _wctime64_s, i64, u16, _localtime64, _wasctime, false);
// @exports _ctime32 _ctime32_s _ctime64 _ctime64_s _wctime32 _wctime32_s _wctime64 _wctime64_s

// ---------------------------------------------------------------------------
// Locale time tables (msvcp140 time_get / time_put)
// ---------------------------------------------------------------------------

fn malloc_copy(bytes: &[u8]) -> *mut u8 {
    unsafe {
        let p = crate::heap::alloc(bytes.len(), false) as *mut u8;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        p
    }
}

fn days_string(names: &super::locale::TimeLocaleNames) -> String {
    let mut s = String::new();
    for d in 0..7 {
        s.push_str(&format!(":{}:{}", names.days_abbr[d], names.days[d]));
    }
    s
}
fn months_string(names: &super::locale::TimeLocaleNames) -> String {
    let mut s = String::new();
    for m in 0..12 {
        s.push_str(&format!(":{}:{}", names.mon_abbr[m], names.mons[m]));
    }
    s
}

pub unsafe extern "win64" fn _Getdays() -> *mut u8 {
    let names = super::locale::time_locale_names(std::ptr::null_mut());
    let mut b = super::locale::encode_in_cp(&days_string(names), names.cp);
    b.push(0);
    malloc_copy(&b)
}
pub unsafe extern "win64" fn _Getmonths() -> *mut u8 {
    let names = super::locale::time_locale_names(std::ptr::null_mut());
    let mut b = super::locale::encode_in_cp(&months_string(names), names.cp);
    b.push(0);
    malloc_copy(&b)
}
pub unsafe extern "win64" fn _W_Getdays() -> *mut u16 {
    let names = super::locale::time_locale_names(std::ptr::null_mut());
    let w = crate::strings::to_wide_z(&days_string(names));
    malloc_copy(std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2)) as *mut u16
}
pub unsafe extern "win64" fn _W_Getmonths() -> *mut u16 {
    let names = super::locale::time_locale_names(std::ptr::null_mut());
    let w = crate::strings::to_wide_z(&months_string(names));
    malloc_copy(std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2)) as *mut u16
}

/// `__crt_lc_time_data` for the active `LC_TIME`. The caller frees the block with `free`;
/// the strings it points to are static.
#[repr(C)]
struct LcTimeData {
    wday_abbr: [*const u8; 7],
    wday: [*const u8; 7],
    month_abbr: [*const u8; 12],
    month: [*const u8; 12],
    ampm: [*const u8; 2],
    ww_sdatefmt: *const u8,
    ww_ldatefmt: *const u8,
    ww_timefmt: *const u8,
    ww_caltype: i32,
    refcount: i32,
    w_wday_abbr: [*const u16; 7],
    w_wday: [*const u16; 7],
    w_month_abbr: [*const u16; 12],
    w_month: [*const u16; 12],
    w_ampm: [*const u16; 2],
    w_ww_sdatefmt: *const u16,
    w_ww_ldatefmt: *const u16,
    w_ww_timefmt: *const u16,
    w_ww_locale_name: *const u16,
}

const LC_TIME_SNAPSHOT_MAGIC: u64 = 0x544E_414D_4553_4350; // "TNAMESCP"

/// Heap block returned by `_Gettnames`: exact 704-byte `__crt_lc_time_data` prefix followed by
/// the captured `LC_TIME` code page so `_Strftime` preserves non-default selections (e.g. `.850`).
#[repr(C)]
struct LcTimeSnapshot {
    data: LcTimeData,
    magic: u64,
    cp: u32,
    _pad: u32,
}

pub unsafe extern "win64" fn _Gettnames() -> *mut c_void {
    let names = super::locale::time_locale_names(std::ptr::null_mut());
    let cp = names.cp;
    let a = |s: &str| super::locale::intern_in_cp_str(s, cp);
    let w = |s: &str| super::locale::intern_wide_str(s);
    let d = LcTimeData {
        wday_abbr: std::array::from_fn(|i| a(&names.days_abbr[i])),
        wday: std::array::from_fn(|i| a(&names.days[i])),
        month_abbr: std::array::from_fn(|i| a(&names.mon_abbr[i])),
        month: std::array::from_fn(|i| a(&names.mons[i])),
        ampm: [a(&names.ampm[0]), a(&names.ampm[1])],
        ww_sdatefmt: a(&names.short_date),
        ww_ldatefmt: a(&names.long_date),
        ww_timefmt: a(&names.time_fmt),
        ww_caltype: 1,
        refcount: 0,
        w_wday_abbr: std::array::from_fn(|i| w(&names.days_abbr[i])),
        w_wday: std::array::from_fn(|i| w(&names.days[i])),
        w_month_abbr: std::array::from_fn(|i| w(&names.mon_abbr[i])),
        w_month: std::array::from_fn(|i| w(&names.mons[i])),
        w_ampm: [w(&names.ampm[0]), w(&names.ampm[1])],
        w_ww_sdatefmt: w(&names.short_date),
        w_ww_ldatefmt: w(&names.long_date),
        w_ww_timefmt: w(&names.time_fmt),
        w_ww_locale_name: w(&names.bcp47),
    };
    let snap = LcTimeSnapshot {
        data: d,
        magic: LC_TIME_SNAPSHOT_MAGIC,
        cp,
        _pad: 0,
    };
    let p = crate::heap::alloc(std::mem::size_of::<LcTimeSnapshot>(), false) as *mut LcTimeSnapshot;
    std::ptr::write(p, snap);
    p as *mut c_void
}
pub unsafe extern "win64" fn _W_Gettnames() -> *mut c_void {
    _Gettnames()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn narrow_and_wide_fixed_dates_keep_the_win64_layout() {
        unsafe {
            let mut raw_tm = [0xccu8; 38];
            let tm = raw_tm.as_mut_ptr().add(1).cast::<Tm>();
            let ts = [0u8; 6];
            assert_eq!(_gmtime32_s(tm, ts.as_ptr().add(1).cast()), 0);
            let epoch = tm.read_unaligned();
            assert_eq!((epoch.tm_year, epoch.tm_mon, epoch.tm_mday, epoch.tm_wday), (70, 0, 1, 4));
            let mut bytes = [0xabu8; 54];
            let wide = bytes.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(_wasctime_s(wide, 26, tm), 0);
            for (i, c) in "Thu Jan  1 00:00:00 1970\n\0".encode_utf16().enumerate() {
                assert_eq!(wide.add(i).read_unaligned(), c);
            }
            assert_eq!((bytes[0], bytes[53]), (0xab, 0xab));
            assert_eq!(cstr_slice(asctime(tm)), b"Thu Jan  1 00:00:00 1970\n");
            assert_eq!(cstr_slice(crate::msvcrt::asctime(tm)), b"Thu Jan 01 00:00:00 1970\n");
            for year in [8100, 264100] {
                tm.write_unaligned(Tm { tm_year: year, ..epoch });
                assert_eq!(cstr_slice(asctime(tm)), b"Thu Jan  1 00:00:00 :000\n");
            }
            tm.write_unaligned(Tm { tm_year: 100, tm_mon: 1, tm_mday: 29, ..epoch });
            assert!(!asctime(tm).is_null());
            tm.write_unaligned(Tm { tm_year: 0, tm_mon: 1, tm_mday: 29, ..epoch });
            assert!(asctime(tm).is_null());
            assert_eq!(errno::get(), EINVAL);
            assert_eq!(_localtime32_s(tm, &-1), EINVAL);
            assert_eq!(&raw_tm[1..37], &[0xff; 36]);
            assert_eq!((raw_tm[0], raw_tm[37]), (0xcc, 0xcc));
            assert_eq!(_gmtime64_s(tm, &MIN_GMTIME64), 0);
            assert_eq!(_gmtime64_s(tm, &(MIN_GMTIME64 - 1)), EINVAL);
            assert_eq!(_gmtime64_s(tm, &(MAX_GMTIME64 + 1)), EINVAL);
        }
    }

    #[test]
    fn fixed_local_time_uses_local_calendar_and_checks_lengths() {
        unsafe {
            let stamp = 1_700_000_000i32;
            let mut local = Tm::default();
            assert_eq!(_localtime32_s(&mut local, &stamp), 0);
            let mut expected = [0u8; 26];
            assert_eq!(asctime_s(expected.as_mut_ptr(), 26, &local), 0);
            let mut result = [0xccu8; 27];
            assert_eq!(_ctime32_s(result.as_mut_ptr(), 26, &stamp), 0);
            assert_eq!(result[..26], expected);
            assert_eq!(result[26], 0xcc);
            let mut wide = [0xccccu16; 27];
            assert_eq!(_wctime64_s(wide.as_mut_ptr(), 26, &i64::from(stamp)), 0);
            assert_eq!(wide[..26], expected.map(u16::from));
            assert_eq!(wide[26], 0xcccc);
            assert_eq!(_ctime64_s(result.as_mut_ptr(), 26, &-1), EINVAL);
            assert_eq!(result[0], 0);

            let mut buf = [0xddu8; 10];
            assert_eq!(_strdate_s(buf.as_mut_ptr(), 8), ERANGE);
            assert_eq!(buf[0], 0);
            assert_eq!(_strdate_s(buf.as_mut_ptr(), 9), 0);
            assert_eq!((buf[2], buf[5], buf[8], buf[9]), (b'/', b'/', 0, 0xdd));
            let mut raw = [0xccu8; 20];
            let time = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(_wstrtime_s(time, 9), 0);
            for i in 0..8 {
                let c = time.add(i).read_unaligned();
                if i == 2 || i == 5 {
                    assert_eq!(c, b':' as u16);
                } else {
                    assert!((48..=57).contains(&c));
                }
            }
            assert_eq!(time.add(8).read_unaligned(), 0);
            assert_eq!((raw[0], raw[19]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn time32_and_timezone_outputs_accept_odd_addresses() {
        unsafe {
            let mut raw = [0xaau8; 14];
            let p = raw.as_mut_ptr().add(1);
            if now() <= i32::MAX as i64 {
                assert_eq!(_timespec32_get(p, 0), 0);
                assert_eq!(raw, [0xaa; 14]);
                let before = now();
                assert_eq!(_timespec32_get(p, 1), 1);
                assert!((before..=now()).contains(&i64::from(p.cast::<i32>().read_unaligned())));
                assert!((0..1_000_000_000).contains(&p.add(4).cast::<i32>().read_unaligned()));
                assert_eq!(&raw[9..], &[0xaa; 5]);
            }
            assert_eq!(_ftime32_s(p.cast()), 0);
            assert!(p.add(4).cast::<u16>().read_unaligned() < 1000);
            assert_eq!((raw[0], raw[13]), (0xaa, 0xaa));
            let size = p.cast::<usize>();
            for index in 0..=1 {
                assert_eq!(_get_tzname(size, std::ptr::null_mut(), 0, index), 0);
                let name = cstr_slice(__tzname().add(index as usize).read_unaligned());
                let needed = size.read_unaligned();
                assert_eq!(needed, name.len() + 1);
                let mut buf = vec![0xccu8; needed + 1];
                assert_eq!(_get_tzname(size, buf.as_mut_ptr(), needed, index), 0);
                assert_eq!(&buf[..name.len()], name);
                assert_eq!(&buf[name.len()..], &[0, 0xcc]);
                if needed > 1 {
                    assert_eq!(_get_tzname(size, buf.as_mut_ptr(), needed - 1, index), ERANGE);
                    assert_eq!(buf[0], 0);
                }
            }
            assert_eq!(_get_tzname(size, std::ptr::null_mut(), 0, 2), EINVAL);
        }
    }

    #[test]
    fn gm_and_strftime() {
        unsafe {
            let t: i64 = 1_700_000_000; // 2023-11-14 22:13:20 UTC (Tuesday)
            let tm = *_gmtime64(&t);
            assert_eq!((tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_hour, tm.tm_wday), (123, 10, 14, 22, 2));
            let mut tm2 = tm;
            assert_eq!(_mkgmtime64(&mut tm2), t);
            let f: Vec<u32> = "%Y-%m-%d %H:%M:%S %a %b %j %p %#d".chars().map(|c| c as u32).collect();
            assert_eq!(strftime_str(&f, &tm).unwrap(), "2023-11-14 22:13:20 Tue Nov 318 PM 14");
            let mut buf = [0u8; 8];
            assert_eq!(strftime(buf.as_mut_ptr(), 8, b"%Y-%m-%d\0".as_ptr(), &tm), 0, "too small -> 0");
            assert_eq!(std::mem::size_of::<LcTimeData>(), 704);

            // LC_TIME = de-DE formats localized German weekday/month names in strftime, wcsftime,
            // _strftime_l, _wcsftime_l, and _Gettnames.
            assert!(!crate::ucrt::locale::setlocale(5 /* LC_TIME */, b"de-DE\0".as_ptr()).is_null());
            let mut nbuf = [0u8; 64];
            let n = strftime(nbuf.as_mut_ptr(), nbuf.len(), b"%A %B\0".as_ptr(), &tm);
            assert!(n > 0);
            assert_eq!(&nbuf[..n], b"Dienstag November");
            let mut wbuf = [0u16; 64];
            let wfmt: Vec<u16> = "%A %B\0".encode_utf16().collect();
            let wn = wcsftime(wbuf.as_mut_ptr(), wbuf.len(), wfmt.as_ptr(), &tm);
            assert!(wn > 0);
            assert_eq!(String::from_utf16_lossy(&wbuf[..wn]), "Dienstag November");
            // Restore global "C" and verify explicit _locale_t honors LC_TIME independently.
            assert!(!crate::ucrt::locale::setlocale(5, b"C\0".as_ptr()).is_null());
            let loc_de = crate::ucrt::locale::_create_locale(5, b"de-DE\0".as_ptr());
            assert!(!loc_de.is_null());
            let n2 = _strftime_l(nbuf.as_mut_ptr(), nbuf.len(), b"%A %B\0".as_ptr(), &tm, loc_de);
            assert_eq!(&nbuf[..n2], b"Dienstag November");
            let wn2 = _wcsftime_l(wbuf.as_mut_ptr(), wbuf.len(), wfmt.as_ptr(), &tm, loc_de);
            assert_eq!(String::from_utf16_lossy(&wbuf[..wn2]), "Dienstag November");
            // Global "C" still produces English names.
            let nc = strftime(nbuf.as_mut_ptr(), nbuf.len(), b"%A %B\0".as_ptr(), &tm);
            assert_eq!(&nbuf[..nc], b"Tuesday November");
            crate::ucrt::locale::_free_locale(loc_de);

            // Captured _Gettnames() snapshots are honored by _Strftime / _Wcsftime regardless of
            // subsequent global LC_TIME changes (matching MSVC STL std::time_put).
            let tn_c = _Gettnames();
            assert!(!tn_c.is_null());
            assert!(!crate::ucrt::locale::setlocale(5, b"de-DE\0".as_ptr()).is_null());
            let tn_de = _Gettnames();
            assert!(!tn_de.is_null());
            let n_c_snap = _Strftime(nbuf.as_mut_ptr(), nbuf.len(), b"%A %B\0".as_ptr(), &tm, tn_c);
            assert_eq!(&nbuf[..n_c_snap], b"Tuesday November");
            assert!(!crate::ucrt::locale::setlocale(5, b"C\0".as_ptr()).is_null());
            let n_de_snap = _Strftime(nbuf.as_mut_ptr(), nbuf.len(), b"%A %B\0".as_ptr(), &tm, tn_de);
            assert_eq!(&nbuf[..n_de_snap], b"Dienstag November");
            let wn_de_snap = _Wcsftime(wbuf.as_mut_ptr(), wbuf.len(), wfmt.as_ptr(), &tm, tn_de);
            assert_eq!(String::from_utf16_lossy(&wbuf[..wn_de_snap]), "Dienstag November");
            crate::heap::free(tn_c);
            crate::heap::free(tn_de);

            // Explicit non-default code pages (e.g. de-DE.850 vs de-DE CP1252 vs de-DE.utf8)
            // are preserved in _Gettnames() snapshots and honored by _Strftime.
            let mut tm_mar = tm;
            tm_mar.tm_mon = 2; // March -> German "März"
            assert!(!crate::ucrt::locale::setlocale(5, b"de-DE.850\0".as_ptr()).is_null());
            let tn_de850 = _Gettnames();
            assert!(!tn_de850.is_null());
            assert!(!crate::ucrt::locale::setlocale(5, b"de-DE\0".as_ptr()).is_null());
            let tn_de1252 = _Gettnames();
            assert!(!tn_de1252.is_null());
            assert!(!crate::ucrt::locale::setlocale(5, b"de-DE.utf8\0".as_ptr()).is_null());
            let tn_deu8 = _Gettnames();
            assert!(!tn_deu8.is_null());
            assert!(!crate::ucrt::locale::setlocale(5, b"C\0".as_ptr()).is_null());
            let n850 = _Strftime(nbuf.as_mut_ptr(), nbuf.len(), b"%B\0".as_ptr(), &tm_mar, tn_de850);
            assert_eq!(&nbuf[..n850], &[0x4D, 0x84, 0x72, 0x7A]); // CP850 "März"
            let n1252 = _Strftime(nbuf.as_mut_ptr(), nbuf.len(), b"%B\0".as_ptr(), &tm_mar, tn_de1252);
            assert_eq!(&nbuf[..n1252], &[0x4D, 0xE4, 0x72, 0x7A]); // CP1252 "März"
            let nu8 = _Strftime(nbuf.as_mut_ptr(), nbuf.len(), b"%B\0".as_ptr(), &tm_mar, tn_deu8);
            assert_eq!(&nbuf[..nu8], "März".as_bytes()); // UTF-8 "März"
            crate::heap::free(tn_de850);
            crate::heap::free(tn_de1252);
            crate::heap::free(tn_deu8);
        }
    }
}
