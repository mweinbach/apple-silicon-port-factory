//! ucrt time: `time_t` (64-bit) conversions, `strftime`, timezone globals,
//! and the `_Gettnames`/`_Getdays`/`_Getmonths` locale tables used by
//! msvcp140's time facets. Locale data follows the active LC_TIME category.
//!
//! Local time uses `localtime_r` (reentrant) — never `localtime()`, whose
//! TSD key aliases a Windows TEB slot under gs.

// Fixed-format strings, timezone queries and calendar conversion adapted
// from Wine 12.0-rc2 dlls/msvcrt/{time,locale}.c (LGPL-2.1-or-later).
// Copyright 1996, 1998 Marcus Meissner, 1996 Jukka Iivonen,
// 1997, 2000 Uwe Bonnes, 2000 Jon Griffiths, 2004 Hans Leidekker.

use super::errno::{self, EINVAL, ERANGE};
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, Ordering};

// @exports _getsystime
pub use crate::msvcrt::systime::_getsystime;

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
pub(super) const MAX_TIME64: i64 = 0x7_9340_6fff;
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

thread_local! {
    // The wrappers return this address to guest code. Keep no Rust borrow
    // across a validation callback, which may convert another timestamp.
    static TM_BUF: UnsafeCell<Tm> = UnsafeCell::new(Tm::default());
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// FILETIME and GetSystemTimePreciseAsFileTime share the guest clock.
// Win64 long is 32 bits, so leave the four trailing padding bytes intact.
pub unsafe extern "win64" fn _timespec64_get(out: *mut u8, base: i32) -> i32 {
    if out.is_null() {
        TimeCrt::Ucrt.invalid("_timespec64_get", EINVAL);
        return 0;
    }
    if base != 1 {
        return 0;
    }
    let ticks = crate::types::now_filetime();
    let seconds = (ticks / 10_000_000) as i64 - (crate::types::EPOCH_DIFF_100NS / 10_000_000) as i64;
    let nanos = ((ticks % 10_000_000) * 100) as i32;
    out.cast::<i64>().write_unaligned(seconds);
    out.add(8).cast::<i32>().write_unaligned(nanos);
    base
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

// The old calendar routines report bad timestamp ranges via errno only.
// Microsoft Learn gmtime_s and localtime_s distinguish a null source or
// destination from an out-of-range value. Only UCRT honors a TLS handler.
// The pre-VC8 null and short-buffer cases follow Wine dlls/msvcrt/time.c.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum TimeCrt {
    Legacy,
    Vc,
    Ucrt,
}

impl TimeCrt {
    fn invalid(self, name: &str, error: i32) -> i32 {
        errno::set(error);
        match self {
            Self::Legacy => crate::msvcrt::utility::legacy_invalid(name),
            Self::Vc => crate::msvcrt::compat::msvcr120_invalid_parameter(name),
            Self::Ucrt => super::runtime::invalid_parameter(name),
        }
        error
    }

    fn checked_from_vc8(self, name: &str, error: i32) -> i32 {
        if self == Self::Legacy { time_error(error) } else { self.invalid(name, error) }
    }
}

pub(crate) unsafe fn calendar_time<T: Copy + Into<i64>>(
    out: *mut Tm, t: *const T, local: bool, crt: TimeCrt,
) -> i32 {
    let name = if local { "localtime_s" } else { "gmtime_s" };
    if out.is_null() {
        return crt.checked_from_vc8(name, EINVAL);
    }
    if !t.is_null() {
        let seconds = t.read_unaligned().into();
        let range = if local { 0..=MAX_TIME64 } else { MIN_GMTIME64..=MAX_GMTIME64 };
        if range.contains(&seconds) {
            let value = if local {
                zone::local(seconds).map(|(tm, _)| tm)
            } else {
                host_tm(seconds, false)
            };
            if let Some(h) = value {
                out.write_unaligned(from_host(&h));
                return 0;
            }
        }
    }
    // Invalid inputs initialize all nine i32 members before any callback.
    out.cast::<u8>().write_bytes(0xff, std::mem::size_of::<Tm>());
    if t.is_null() { crt.checked_from_vc8(name, EINVAL) } else { time_error(EINVAL) }
}

pub unsafe extern "win64" fn _gmtime64_s(out: *mut Tm, t: *const i64) -> i32 {
    calendar_time(out, t, false, TimeCrt::Ucrt)
}
pub unsafe extern "win64" fn _gmtime32_s(out: *mut Tm, t: *const i32) -> i32 {
    calendar_time(out, t, false, TimeCrt::Ucrt)
}
pub unsafe extern "win64" fn _localtime64_s(out: *mut Tm, t: *const i64) -> i32 {
    calendar_time(out, t, true, TimeCrt::Ucrt)
}
pub unsafe extern "win64" fn _localtime32_s(out: *mut Tm, t: *const i32) -> i32 {
    calendar_time(out, t, true, TimeCrt::Ucrt)
}

pub(crate) unsafe fn calendar_tls<T: Copy + Into<i64>>(
    t: *const T, local: bool, crt: TimeCrt,
) -> *mut Tm {
    let out = TM_BUF.with(|buf| buf.get());
    crate::msvcrt::ptd::PTD.with(|ptd| ptd.tm.set(out));
    if calendar_time(out, t, local, crt) == 0 { out } else { std::ptr::null_mut() }
}

pub unsafe extern "win64" fn _gmtime64(t: *const i64) -> *mut Tm {
    calendar_tls(t, false, TimeCrt::Ucrt)
}
pub unsafe extern "win64" fn _localtime64(t: *const i64) -> *mut Tm {
    calendar_tls(t, true, TimeCrt::Ucrt)
}
pub unsafe extern "win64" fn _gmtime32(t: *const i32) -> *mut Tm {
    calendar_tls(t, false, TimeCrt::Ucrt)
}
pub unsafe extern "win64" fn _localtime32(t: *const i32) -> *mut Tm {
    calendar_tls(t, true, TimeCrt::Ucrt)
}

// The Win64 CRT performs normalization in the requested time_t width.
// A bad month can carry into an adjacent year. Do the carry before
// indexing the month table, avoiding overflowing additions on guest ints.
fn normalize_time(input: &mut Tm, utc: bool, narrow: bool, crt: TimeCrt) -> Option<i64> {
    let modern = crt == TimeCrt::Ucrt;
    let last_year = if narrow { 138 } else { 1100 };
    if modern && !(69..=last_year + 1).contains(&input.tm_year) {
        return None;
    }
    let year = i64::from(input.tm_year) + i64::from(input.tm_mon.div_euclid(12));
    input.tm_mon = input.tm_mon.rem_euclid(12);
    if modern {
        if !(69..=i64::from(last_year + 1)).contains(&year) {
            return None;
        }
    } else if !(70..=1100).contains(&year) {
        return None;
    }

    // First compute a wall-clock count, with January 1970 as the origin.
    // All operands are widened before arithmetic. The worst component
    // (an i32 day count) still fits in an i64 after scaling to seconds.
    let year = year + 1900;
    let leap_days = |y: i64| y / 4 - y / 100 + y / 400;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    const MONTH_START: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let day = (year - 1970) * 365 + leap_days(year - 1) - leap_days(1969)
        + MONTH_START[input.tm_mon as usize] + i64::from(leap && input.tm_mon > 1)
        + i64::from(input.tm_mday) - 1;
    let fit = |n: i64| (!modern || !narrow || i32::try_from(n).is_ok()).then_some(n);
    let accumulate = |base: i64, scale: i64, component: i32| fit(fit(base * scale)? + i64::from(component));
    let hour = accumulate(fit(day)?, 24, input.tm_hour)?;
    let minute = accumulate(hour, 60, input.tm_min)?;
    let wall = accumulate(minute, 60, input.tm_sec)?;
    // Account for the possible local offset. The CRT TZ setting and
    // default Darwin zone use the same paths as our localtime routines.
    if !(-86_400..=MAX_TIME64 + 86_400).contains(&wall) {
        return None;
    }
    let (seconds, calendar) = if utc {
        (wall, host_tm(wall, false)?)
    } else if let (rule, true) = zone::active() {
        rule.make_time(wall, input.tm_isdst)?
    } else {
        let mut h = host_tm(wall, false)?;
        h.tm_isdst = input.tm_isdst.signum();
        (unsafe { libc::mktime(&mut h) }, h)
    };
    if !(0..=MAX_TIME64).contains(&seconds) {
        return None;
    }
    // The older CRT computes the 64-bit value and writes the normalized
    // date before narrowing, even if the 32-bit result cannot represent it.
    let overflow = narrow && i32::try_from(seconds).is_err();
    if !overflow || !modern {
        *input = from_host(&calendar);
    }
    (!overflow).then_some(seconds)
}

pub(crate) unsafe fn make_time(tm: *mut Tm, utc: bool, narrow: bool, crt: TimeCrt) -> i64 {
    use crate::kernel32::memory;
    if tm.is_null() {
        crt.checked_from_vc8(if utc { "_mkgmtime" } else { "_mktime" }, EINVAL);
        return -1;
    }
    let mut bytes = [0; std::mem::size_of::<Tm>()];
    if !memory::guest_io_accessible(tm as usize, bytes.len(), false)
        || !memory::guest_io_accessible(tm as usize, bytes.len(), true)
        || memory::read_guest_io_bytes(tm.cast(), &mut bytes).is_err()
    {
        errno::set(errno::EFAULT);
        return -1;
    }
    let mut fields = bytes.as_ptr().cast::<Tm>().read_unaligned();
    let seconds = normalize_time(&mut fields, utc, narrow, crt);
    bytes.as_mut_ptr().cast::<Tm>().write_unaligned(fields);
    if memory::write_guest_io_bytes(tm.cast(), &bytes).is_err() {
        errno::set(errno::EFAULT);
        return -1;
    }
    match seconds {
        Some(value) => value,
        None => {
            errno::set(EINVAL);
            -1
        }
    }
}

pub unsafe extern "win64" fn _mktime64(tm: *mut Tm) -> i64 {
    make_time(tm, false, false, TimeCrt::Ucrt)
}
pub unsafe extern "win64" fn _mktime32(tm: *mut Tm) -> i32 {
    make_time(tm, false, true, TimeCrt::Ucrt) as i32
}
// Windows CRT time.h passes struct tm by reference and narrows the
// milliseconds to the WORD in SYSTEMTIME. The in-place calendar conversion
// remains visible even when the caller lacks SeSystemtimePrivilege.
pub unsafe extern "win64" fn _setsystime(source: *mut Tm, milliseconds: u32) -> u32 {
    if source.is_null() {
        return crate::types::err::ERROR_INVALID_PARAMETER;
    }
    // On Apple Silicon the caller's writable page can share a 16 KiB
    // mapping with a protected page. Normalize a private snapshot and
    // commit the entire tm before attempting the clock operation.
    use crate::kernel32::memory;
    let mut bytes = [0u8; std::mem::size_of::<Tm>()];
    let no_access = || {
        crate::teb::set_last_error(crate::types::err::ERROR_NOACCESS);
        crate::types::err::ERROR_NOACCESS
    };
    if !memory::guest_io_accessible(source as usize, bytes.len(), false)
        || !memory::guest_io_accessible(source as usize, bytes.len(), true)
        || memory::read_guest_io_bytes(source.cast(), &mut bytes).is_err()
    {
        return no_access();
    }
    _mktime32(bytes.as_mut_ptr().cast());
    if memory::write_guest_io_bytes(source.cast(), &bytes).is_err() {
        return no_access();
    }
    let tm = bytes.as_ptr().cast::<Tm>().read_unaligned();
    let local = crate::types::SYSTEMTIME {
        wYear: tm.tm_year.wrapping_add(1900) as u16,
        wMonth: tm.tm_mon.wrapping_add(1) as u16,
        wDayOfWeek: tm.tm_wday as u16,
        wDay: tm.tm_mday as u16,
        wHour: tm.tm_hour as u16,
        wMinute: tm.tm_min as u16,
        wSecond: tm.tm_sec as u16,
        wMilliseconds: milliseconds as u16,
    };
    if crate::kernel32::time::SetLocalTime(&local) == 0 {
        crate::teb::last_error()
    } else {
        0
    }
}

pub unsafe extern "win64" fn _mkgmtime64(tm: *mut Tm) -> i64 {
    make_time(tm, true, false, TimeCrt::Ucrt)
}
pub unsafe extern "win64" fn _mkgmtime32(tm: *mut Tm) -> i32 {
    make_time(tm, true, true, TimeCrt::Ucrt) as i32
}

// UCRT common_difftime accepts the Unix epoch. A negative operand
// signals EINVAL without entering the invalid-parameter handler.
pub extern "win64" fn _difftime64(a: i64, b: i64) -> f64 {
    if a < 0 || b < 0 {
        errno::set(EINVAL);
        return 0.0;
    }
    (a - b) as f64
}
pub extern "win64" fn _difftime32(a: i32, b: i32) -> f64 {
    _difftime64(i64::from(a), i64::from(b))
}

// Start alongside the CRT argument and environment data. Using the
// guest performance counter preserves the runtime's shadow-clock policy.
pub(super) fn clock_origin() -> u64 {
    static START: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *START.get_or_init(crate::kernel32::time::interrupt_time_100ns)
}

fn clock_millis(start: u64, end: u64) -> i32 {
    end.checked_sub(start)
        .and_then(|ticks| i32::try_from(ticks / 10_000).ok())
        .unwrap_or(-1)
}

pub extern "win64" fn clock() -> i32 {
    clock_millis(clock_origin(), crate::kernel32::time::interrupt_time_100ns())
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
    let (h, west) = zone::local(d.as_secs() as i64)?;
    Some(Timeb64 {
        time: d.as_secs() as i64,
        millitm: d.subsec_millis() as u16,
        timezone: (west / 60) as i16,
        dstflag: (h.tm_isdst > 0) as i16,
    })
}

pub unsafe extern "win64" fn _ftime64_s(tb: *mut Timeb64) -> i32 {
    ftime64(tb, TimeCrt::Ucrt)
}

pub(crate) unsafe fn ftime64(tb: *mut Timeb64, crt: TimeCrt) -> i32 {
    if tb.is_null() {
        return crt.invalid("_ftime64_s", EINVAL);
    }
    let Some(value) = current_timeb() else { return time_error(EINVAL) };
    tb.write_unaligned(value);
    0
}
pub unsafe extern "win64" fn _ftime64(tb: *mut Timeb64) {
    _ftime64_s(tb);
}
pub unsafe extern "win64" fn _ftime32_s(tb: *mut Timeb32) -> i32 {
    ftime32(tb, TimeCrt::Ucrt)
}

pub(crate) unsafe fn ftime32(tb: *mut Timeb32, crt: TimeCrt) -> i32 {
    if tb.is_null() {
        return crt.invalid("_ftime32_s", EINVAL);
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

pub(crate) static DAYLIGHT: AtomicI32 = AtomicI32::new(0);
pub(crate) static TIMEZONE: AtomicI32 = AtomicI32::new(0);
pub(crate) static DSTBIAS: AtomicI32 = AtomicI32::new(-3600);
struct TzNames(std::cell::UnsafeCell<[*mut u8; 2]>);
unsafe impl Sync for TzNames {}
static TZNAME: TzNames = TzNames(std::cell::UnsafeCell::new([std::ptr::null_mut(); 2]));

pub(crate) const DATA_TZNAME: crate::Ptr = crate::Ptr(TZNAME.0.get().cast());

mod zone;

pub(super) fn initialize_tz() {
    zone::ensure();
}

pub unsafe extern "win64" fn _tzset() {
    zone::refresh(true);
}

pub unsafe extern "win64" fn __daylight() -> *mut i32 {
    zone::ensure();
    DAYLIGHT.as_ptr()
}
pub unsafe extern "win64" fn __timezone() -> *mut i32 {
    zone::ensure();
    TIMEZONE.as_ptr()
}
pub unsafe extern "win64" fn __dstbias() -> *mut i32 {
    zone::ensure();
    DSTBIAS.as_ptr()
}
pub unsafe extern "win64" fn __tzname() -> *mut *mut u8 {
    zone::ensure();
    TZNAME.0.get() as *mut *mut u8
}
unsafe fn write_timezone(out: *mut u8, data: &[u8]) -> bool {
    use crate::kernel32::memory;
    memory::guest_io_accessible(out as usize, data.len(), true)
        && memory::write_guest_io_bytes(out, data).is_ok()
}

pub(crate) unsafe fn timezone_value(
    out: *mut i32, value: &AtomicI32, name: &str, crt: TimeCrt,
) -> i32 {
    if out.is_null() {
        return crt.invalid(name, EINVAL);
    }
    zone::ensure();
    if write_timezone(out.cast(), &value.load(Ordering::Relaxed).to_le_bytes()) {
        0
    } else {
        time_error(errno::EFAULT)
    }
}

pub unsafe extern "win64" fn _get_timezone(p: *mut i32) -> i32 {
    timezone_value(p, &TIMEZONE, "_get_timezone", TimeCrt::Ucrt)
}
pub unsafe extern "win64" fn _get_daylight(p: *mut i32) -> i32 {
    timezone_value(p, &DAYLIGHT, "_get_daylight", TimeCrt::Ucrt)
}
pub unsafe extern "win64" fn _get_dstbias(p: *mut i32) -> i32 {
    timezone_value(p, &DSTBIAS, "_get_dstbias", TimeCrt::Ucrt)
}

pub unsafe extern "win64" fn _get_tzname(len: *mut usize, buf: *mut u8, size: usize, index: i32) -> i32 {
    tzname_into(len, buf, size, index, TimeCrt::Ucrt)
}

pub(crate) unsafe fn tzname_into(
    len: *mut usize, buf: *mut u8, size: usize, index: i32, crt: TimeCrt,
) -> i32 {
    if buf.is_null() != (size == 0) {
        return crt.checked_from_vc8("_get_tzname", EINVAL);
    }
    // The newer CRTs clear valid storage before validating length/index.
    // Legacy returns with it untouched on invalid input.
    if crt != TimeCrt::Legacy && !buf.is_null() && !write_timezone(buf, &[0]) {
        return time_error(errno::EFAULT);
    }
    if !(0..=1).contains(&index) || len.is_null() {
        return crt.checked_from_vc8("_get_tzname", EINVAL);
    }
    let mut name = match zone::name(index as usize) {
        Ok(Some(name)) => name,
        Ok(None) => return time_error(EINVAL),
        Err(error) => return time_error(error),
    };
    name.push(0);
    let needed = name.len();
    if !write_timezone(len.cast(), &needed.to_le_bytes()) {
        return time_error(errno::EFAULT);
    }
    if !buf.is_null() {
        if needed > size {
            if !write_timezone(buf, &[0]) {
                return time_error(errno::EFAULT);
            }
            return ERANGE;
        }
        if !write_timezone(buf, &name) {
            return time_error(errno::EFAULT);
        }
    }
    0
}

// ---------------------------------------------------------------------------
// strftime
// ---------------------------------------------------------------------------

// Validate only the fields consumed by a conversion. A time-only caller can
// leave calendar fields out of range. In particular, avoid even adding the
// year offset or month increment until the relevant bound is known.
pub(crate) fn valid_time_fields(tm: &Tm, spec: u8) -> bool {
    let year = (-1900..=8099).contains(&tm.tm_year);
    let month = (0..=11).contains(&tm.tm_mon);
    let day = (1..=31).contains(&tm.tm_mday);
    let weekday = (0..=6).contains(&tm.tm_wday);
    let yearday = (0..=365).contains(&tm.tm_yday);
    let hour = (0..=23).contains(&tm.tm_hour);
    let minute = (0..=59).contains(&tm.tm_min);
    let second = (0..=60).contains(&tm.tm_sec);
    match spec {
        b'a' | b'A' | b'u' | b'w' => weekday,
        b'b' | b'B' | b'h' | b'm' => month,
        b'C' | b'Y' | b'y' => year,
        b'd' | b'e' => day,
        b'j' => yearday,
        b'g' | b'G' | b'V' => year && yearday && weekday,
        b'U' | b'W' => yearday && weekday,
        b'H' | b'I' | b'p' => hour,
        b'M' => minute,
        b'S' => second,
        b'R' => hour && minute,
        b'r' | b'T' | b'X' => hour && minute && second,
        b'D' | b'F' | b'x' => year && month && day,
        b'c' => year && month && day && hour && minute && second,
        _ => true,
    }
}

fn iso_week(tm: &Tm) -> Option<(i32, i32)> {
    if !valid_time_fields(tm, b'V') {
        return None;
    }
    // The Thursday of this week always belongs to its ISO year.
    let year_length = |year: i32| {
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        365 + i32::from(leap)
    };
    let mut year = tm.tm_year + 1900;
    let mut thursday = tm.tm_yday + 3 - (tm.tm_wday + 6) % 7;
    if thursday < 0 {
        year -= 1;
        thursday += year_length(year);
    } else if thursday >= year_length(year) {
        thursday -= year_length(year);
        year += 1;
    }
    Some((1 + thursday / 7, year))
}

fn format_win_picture(
    pic: &str,
    tm: &Tm,
    names: &super::locale::TimeLocaleNames,
    limit: usize,
) -> Result<String, i32> {
    let mut chars = pic.chars().peekable();
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        if out.len() > limit {
            return Err(ERANGE);
        }
        let mut count = 1;
        while chars.peek() == Some(&ch) {
            chars.next();
            count += 1;
        }
        if ch == '\'' {
            if count % 2 != 0 {
                out.extend(chars.by_ref().take_while(|&c| c != '\''));
            }
            continue;
        }
        // A run longer than a recognized picture keeps its excess letters
        // as a literal prefix. A lone 'y' is literal in the CRT.
        let (used, spec) = match ch {
            'd' if count >= 3 => (count.min(4), b'a'),
            'd' => (count, b'd'),
            'M' => (count.min(4), b'm'),
            'y' if count >= 4 => (4, b'Y'),
            'y' if count >= 2 => (2, b'y'),
            'h' | 'H' => (count.min(2), b'H'),
            'm' => (count.min(2), b'M'),
            's' => (count.min(2), b'S'),
            'a' | 'A' | 't' => (count, b'p'),
            _ => {
                out.extend(std::iter::repeat_n(ch, count));
                continue;
            }
        };
        if !valid_time_fields(tm, spec) {
            return Err(EINVAL);
        }
        out.extend(std::iter::repeat_n(ch, count - used));
        let number = |v: i32| format!("{v:0used$}");
        match ch {
            'd' if used == 4 => out.push_str(&names.days[tm.tm_wday as usize]),
            'd' if used == 3 => out.push_str(&names.days_abbr[tm.tm_wday as usize]),
            'd' => out.push_str(&number(tm.tm_mday)),
            'M' if used == 4 => out.push_str(&names.mons[tm.tm_mon as usize]),
            'M' if used == 3 => out.push_str(&names.mon_abbr[tm.tm_mon as usize]),
            'M' => out.push_str(&number(tm.tm_mon + 1)),
            'y' if used == 4 => out.push_str(&number(tm.tm_year + 1900)),
            'y' => out.push_str(&number((tm.tm_year + 1900) % 100)),
            'H' => out.push_str(&number(tm.tm_hour)),
            'h' => out.push_str(&number(1 + (tm.tm_hour + 11) % 12)),
            'm' => out.push_str(&number(tm.tm_min)),
            's' => out.push_str(&number(tm.tm_sec)),
            _ => {
                let marker = &names.ampm[usize::from(tm.tm_hour >= 12)];
                if ch == 't' && used == 1 {
                    out.extend(marker.chars().take(1));
                } else {
                    out.push_str(marker);
                }
            }
        }
    }
    if out.len() <= limit { Ok(out) } else { Err(ERANGE) }
}

fn zone_offset(timezone: i32, bias: i32, daylight: bool) -> Option<String> {
    // Both integers are guest-writable globals. Widen before negation.
    let west = i64::from(timezone) + if daylight { i64::from(bias) } else { 0 };
    let minutes = west.abs() / 60;
    if minutes / 60 > 99 {
        return None;
    }
    let sign = if west < 0 { '+' } else { '-' };
    Some(format!("{sign}{:02}{:02}", minutes / 60, minutes % 60))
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

pub(crate) fn strftime_str_with_names(
    fmt: &[u32],
    tm: &Tm,
    names: &super::locale::TimeLocaleNames,
) -> Option<String> {
    render_time(fmt, tm, names, MAX_FORMAT_BYTES).ok()
}

// Bound nested caller-supplied pictures independently of their own length.
// Four UTF-8 bytes per input scalar covers a full runtime-sized string.
const MAX_FORMAT_BYTES: usize = 4 * crate::strings::DEFAULT_MAX_STR_LEN;

fn render_time(
    fmt: &[u32],
    tm: &Tm,
    names: &super::locale::TimeLocaleNames,
    limit: usize,
) -> Result<String, i32> {
    let mut out = String::new();
    let mut i = 0;
    while i < fmt.len() {
        if out.len() > limit {
            return Err(ERANGE);
        }
        let c = fmt[i];
        i += 1;
        if c != '%' as u32 {
            out.push(char::from_u32(c).unwrap_or('?'));
            continue;
        }
        let alt = fmt.get(i) == Some(&('#' as u32));
        i += usize::from(alt);
        // UCRT accepts the alternate-digit modifier and uses ordinary digits.
        if fmt.get(i) == Some(&('O' as u32)) {
            i += 1;
        }
        let spec = u8::try_from(*fmt.get(i).ok_or(EINVAL)?).map_err(|_| EINVAL)?;
        i += 1;

        // Supplied LC_TIME snapshots, including ones copied from C, can
        // replace these pictures. Validate their individual fields instead
        // of assuming which parts of the calendar they use.
        if spec == b'x' || (spec == b'c' && (!names.is_c || alt)) {
            let picture = if alt { &names.long_date } else { &names.short_date };
            out.push_str(&format_win_picture(picture, tm, names, limit.saturating_sub(out.len()))?);
            if spec == b'c' {
                out.push(' ');
                out.push_str(&format_win_picture(&names.time_fmt, tm, names, limit.saturating_sub(out.len()))?);
            }
            continue;
        }
        if spec == b'X' || (spec == b'r' && !names.is_c) {
            out.push_str(&format_win_picture(&names.time_fmt, tm, names, limit.saturating_sub(out.len()))?);
            continue;
        }
        if !valid_time_fields(tm, spec) {
            return Err(EINVAL);
        }
        let num = |v: i32, w: usize| if alt { format!("{v}") } else { format!("{v:0w$}") };
        let h12 = || 1 + (tm.tm_hour + 11) % 12;
        let ampm = || &names.ampm[usize::from(tm.tm_hour >= 12)];
        let s = match spec {
            b'a' => names.days_abbr[tm.tm_wday as usize].clone(),
            b'A' => names.days[tm.tm_wday as usize].clone(),
            b'b' | b'h' => names.mon_abbr[tm.tm_mon as usize].clone(),
            b'B' => names.mons[tm.tm_mon as usize].clone(),
            b'c' => format!(
                "{} {} {:2} {:02}:{:02}:{:02} {:04}",
                names.days_abbr.get(tm.tm_wday as usize).ok_or(EINVAL)?,
                names.mon_abbr[tm.tm_mon as usize],
                tm.tm_mday,
                tm.tm_hour,
                tm.tm_min,
                tm.tm_sec,
                tm.tm_year + 1900,
            ),
            b'C' => num((tm.tm_year + 1900) / 100, 2),
            b'd' => num(tm.tm_mday, 2),
            b'D' => format!(
                "{}/{}/{}", num(tm.tm_mon + 1, 2), num(tm.tm_mday, 2), num((tm.tm_year + 1900) % 100, 2)
            ),
            b'e' if alt => tm.tm_mday.to_string(),
            b'e' => format!("{:2}", tm.tm_mday),
            b'F' => format!(
                "{}-{}-{}", num(tm.tm_year + 1900, 4), num(tm.tm_mon + 1, 2), num(tm.tm_mday, 2)
            ),
            b'g' => {
                let year = iso_week(tm).ok_or(EINVAL)?.1;
                if year < 0 {
                    return Err(EINVAL);
                }
                format!("{:02}", year % 100)
            }
            b'G' => {
                let year = iso_week(tm).ok_or(EINVAL)?.1;
                if !(0..=9999).contains(&year) {
                    return Err(EINVAL);
                }
                format!("{year:04}")
            }
            b'H' => num(tm.tm_hour, 2),
            b'I' => num(h12(), 2),
            b'j' => num(tm.tm_yday + 1, 3),
            b'm' => num(tm.tm_mon + 1, 2),
            b'M' => num(tm.tm_min, 2),
            b'n' => "\n".into(),
            b'p' => ampm().clone(),
            b'r' => format!("{}:{}:{} {}", num(h12(), 2), num(tm.tm_min, 2), num(tm.tm_sec, 2), ampm()),
            b'R' => format!("{}:{}", num(tm.tm_hour, 2), num(tm.tm_min, 2)),
            b'S' => num(tm.tm_sec, 2),
            b't' => "\t".into(),
            b'T' => format!("{}:{}:{}", num(tm.tm_hour, 2), num(tm.tm_min, 2), num(tm.tm_sec, 2)),
            b'u' => if tm.tm_wday == 0 { 7 } else { tm.tm_wday }.to_string(),
            b'U' => num((tm.tm_yday + 7 - tm.tm_wday) / 7, 2),
            b'V' => num(iso_week(tm).ok_or(EINVAL)?.0, 2),
            b'w' => tm.tm_wday.to_string(),
            b'W' => num((tm.tm_yday + 7 - (tm.tm_wday + 6) % 7) / 7, 2),
            b'y' => num((tm.tm_year + 1900) % 100, 2),
            b'Y' => num(tm.tm_year + 1900, 4),
            b'z' => {
                let (rule, _) = zone::active();
                zone_offset(rule.west, rule.bias, tm.tm_isdst != 0).ok_or(EINVAL)?
            }
            b'Z' => {
                let name = zone::name(usize::from(tm.tm_isdst != 0))?.unwrap_or_default();
                String::from_utf8_lossy(&name).into_owned()
            }
            b'%' => "%".into(),
            _ => return Err(EINVAL),
        };
        out.push_str(&s);
    }
    if out.len() <= limit { Ok(out) } else { Err(ERANGE) }
}

unsafe fn time_names_from_snapshot(ptr: *mut c_void) -> Result<super::locale::TimeLocaleNames, i32> {
    use crate::kernel32::memory;
    const HEADER: usize = std::mem::size_of::<LcTimeData>();
    const TRAILER: usize = std::mem::size_of::<TimeTrailer>();
    const LIMIT: usize = crate::strings::DEFAULT_MAX_STR_LEN;
    let base = ptr as usize;
    let src = ptr.cast::<u8>();
    if !memory::guest_io_accessible(base, HEADER, false) {
        return Err(errno::EFAULT);
    }
    let mut payload = Vec::new();
    let mut snapshot = None;
    if let Some(size) = crate::heap::size(ptr) {
        if size < HEADER {
            return Err(errno::EFAULT);
        }
        // The private trailer identifies our contiguous _Gettnames copy.
        // Stage that payload once, since it supplies all 43 strings. A
        // caller may still override a pointer to reference external text.
        if (HEADER + TRAILER..=LIMIT).contains(&size)
            && memory::guest_io_accessible(base + HEADER, size - HEADER, false)
        {
            let offset = size - TRAILER;
            let mut tail = [0; TRAILER];
            memory::read_guest_io_bytes(src.add(offset), &mut tail).map_err(|_| errno::EFAULT)?;
            let trailer = tail.as_ptr().cast::<TimeTrailer>().read_unaligned();
            if trailer.magic == LC_TIME_SNAPSHOT_MAGIC {
                snapshot = Some(trailer);
                payload.try_reserve_exact(offset - HEADER).map_err(|_| errno::ENOMEM)?;
                payload.resize(offset - HEADER, 0);
                memory::read_guest_io_bytes(src.add(HEADER), &mut payload).map_err(|_| errno::EFAULT)?;
            }
        }
    }
    // A VC110+ locale can share this LC_TIME block between threads.
    // Its atomic reference count may change while we format. Only a
    // foreign header uses that field as a C-locale hint.
    let refs = std::mem::offset_of!(LcTimeData, refcount);
    let after = refs + std::mem::size_of::<i32>();
    let prefix_len = if snapshot.is_some() { refs } else { after };
    let mut header = [0; HEADER];
    memory::read_guest_io_bytes(src, &mut header[..prefix_len]).map_err(|_| errno::EFAULT)?;
    memory::read_guest_io_bytes(src.add(after), &mut header[after..]).map_err(|_| errno::EFAULT)?;
    let d = header.as_ptr().cast::<LcTimeData>().read_unaligned();
    let mut budget = LIMIT;
    let mut read_pair = |w: *const u16, a: *const u8, fallback: &str| -> Result<String, i32> {
        if w.is_null() && a.is_null() {
            return Ok(fallback.to_owned());
        }
        let wide = !w.is_null();
        let address = if wide { w as usize } else { a as usize };
        let offset = address.checked_sub(base + HEADER);
        let value = if let Some(bytes) = offset.and_then(|i| payload.get(i..)).filter(|b| !b.is_empty()) {
            if wide {
                let len = bytes.chunks_exact(2).position(|w| w == [0, 0]).ok_or(errno::EFAULT)?;
                let units = bytes.chunks_exact(2).take(len).map(|b| u16::from_le_bytes([b[0], b[1]]));
                char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
            } else {
                let end = bytes.iter().position(|&b| b == 0).ok_or(errno::EFAULT)?;
                String::from_utf8_lossy(&bytes[..end]).into_owned()
            }
        } else {
            memory::read_terminated_text(address, wide, budget).map_err(time_text_error)?
        };
        budget = budget.checked_sub(value.len() + 1).ok_or(ERANGE)?;
        Ok(value)
    };
    fn list<const N: usize>(
        wide: [*const u16; N],
        ansi: [*const u8; N],
        fallback: [&str; N],
        mut read: impl FnMut(*const u16, *const u8, &str) -> Result<String, i32>,
    ) -> Result<[String; N], i32> {
        let mut strings = [const { String::new() }; N];
        for i in 0..N {
            strings[i] = read(wide[i], ansi[i], fallback[i])?;
        }
        Ok(strings)
    }
    let bcp47 = read_pair(d.w_ww_locale_name, std::ptr::null(), "")?;
    let days_abbr = list(d.w_wday_abbr, d.wday_abbr, DAYS_ABBR, &mut read_pair)?;
    let days = list(d.w_wday, d.wday, DAYS, &mut read_pair)?;
    let mon_abbr = list(d.w_month_abbr, d.month_abbr, MON_ABBR, &mut read_pair)?;
    let mons = list(d.w_month, d.month, MONS, &mut read_pair)?;
    let ampm = list(d.w_ampm, d.ampm, ["AM", "PM"], &mut read_pair)?;
    let short_date = read_pair(d.w_ww_sdatefmt, d.ww_sdatefmt, "MM/dd/yy")?;
    let long_date = read_pair(d.w_ww_ldatefmt, d.ww_ldatefmt, "dddd, MMMM dd, yyyy")?;
    let time_fmt = read_pair(d.w_ww_timefmt, d.ww_timefmt, "HH:mm:ss")?;
    // An owned C snapshot can also back an _locale_t. Its refcount then
    // tracks active users, while the public name remains en-US.
    let is_c = snapshot.as_ref().map_or_else(
        || bcp47.is_empty() || (d.refcount == -1 && bcp47 == "en-US"),
        |tail| tail.is_c != 0,
    );
    let cp = if let Some(tail) = snapshot {
        tail.cp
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
                    let raw = memory::read_terminated_bytes::<1>(*ptr_a as usize, LIMIT)
                        .map_err(time_text_error)?;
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
    Ok(super::locale::TimeLocaleNames {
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
    })
}

fn time_text_error(error: u32) -> i32 {
    match error {
        crate::types::err::ERROR_NOT_ENOUGH_MEMORY => errno::ENOMEM,
        crate::types::err::ERROR_INSUFFICIENT_BUFFER => ERANGE,
        _ => errno::EFAULT,
    }
}

unsafe fn fail_time_format<const WIDTH: usize>(buf: *mut u8, max: usize, code: i32) -> usize {
    use crate::kernel32::memory;
    if !buf.is_null() && max > 0 && memory::guest_io_accessible(buf as usize, WIDTH, true) {
        let _ = memory::write_guest_io_bytes(buf, &[0; WIDTH]);
    }
    errno::set(code);
    if code == EINVAL {
        super::runtime::invalid_parameter("strftime: invalid argument, format or calendar field");
    }
    0
}

unsafe fn format_time_checked<const WIDTH: usize>(
    buf: *mut u8,
    max: usize,
    fmt: *const u8,
    tm: *const Tm,
    names: &super::locale::TimeLocaleNames,
) -> usize {
    use crate::kernel32::memory;
    let fail = |code| fail_time_format::<WIDTH>(buf, max, code);
    if buf.is_null() || fmt.is_null() || tm.is_null() || max == 0 {
        return fail(EINVAL);
    }
    let mut fields = [0u8; std::mem::size_of::<Tm>()];
    if !memory::guest_io_accessible(tm as usize, fields.len(), false)
        || memory::read_guest_io_bytes(tm.cast(), &mut fields).is_err()
    {
        return fail(errno::EFAULT);
    }
    let tm = fields.as_ptr().cast::<Tm>().read_unaligned();
    let raw = match memory::read_terminated_bytes::<WIDTH>(
        fmt as usize, crate::strings::DEFAULT_MAX_STR_LEN,
    ) {
        Ok(bytes) => bytes,
        Err(error) => return fail(time_text_error(error)),
    };
    let format: Vec<u32> = if WIDTH == 2 {
        let units = raw.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]]));
        char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER) as u32).collect()
    } else if names.cp == 0 {
        raw.iter().copied().map(u32::from).collect()
    } else if names.cp == 65001 {
        String::from_utf8_lossy(&raw).chars().map(u32::from).collect()
    } else {
        let Ok(wide) = crate::kernel32::string::decode_cp_to_utf16(names.cp, &raw) else {
            return fail(errno::EILSEQ);
        };
        String::from_utf16_lossy(&wide).chars().map(u32::from).collect()
    };
    // The final encoded count is checked below. Stop nested expansion
    // early even if a small caller's buffer sees a long repeated name.
    let limit = (max - 1).saturating_mul(4).min(MAX_FORMAT_BYTES);
    let rendered = match render_time(&format, &tm, names, limit) {
        Ok(text) => text,
        Err(code) => return fail(code),
    };
    let mut bytes = if WIDTH == 2 {
        rendered.encode_utf16().flat_map(u16::to_le_bytes).collect()
    } else {
        super::locale::encode_in_cp(&rendered, names.cp)
    };
    let count = bytes.len() / WIDTH;
    if count >= max {
        return fail(ERANGE);
    }
    bytes.extend_from_slice(&[0; WIDTH]);
    if !memory::guest_io_accessible(buf as usize, bytes.len(), true)
        || memory::write_guest_io_bytes(buf, &bytes).is_err()
    {
        return fail(errno::EFAULT);
    }
    count
}

unsafe fn format_time_snapshot<const WIDTH: usize>(
    buf: *mut u8,
    max: usize,
    fmt: *const u8,
    tm: *const Tm,
    names: *mut c_void,
) -> usize {
    if buf.is_null() || fmt.is_null() || tm.is_null() || max == 0 {
        return fail_time_format::<WIDTH>(buf, max, EINVAL);
    }
    let mut snapshot;
    let active = if names.is_null() {
        super::locale::time_locale_names(std::ptr::null_mut())
    } else {
        snapshot = match time_names_from_snapshot(names) {
            Ok(value) => value,
            Err(code) => return fail_time_format::<WIDTH>(buf, max, code),
        };
        snapshot.is_c = false; // Explicit snapshots always supply their own pictures.
        &snapshot
    };
    format_time_checked::<WIDTH>(buf, max, fmt, tm, active)
}

unsafe fn strftime_with_names(
    buf: *mut u8,
    max: usize,
    fmt: *const u8,
    tm: *const Tm,
    names: &super::locale::TimeLocaleNames,
) -> usize {
    format_time_checked::<1>(buf, max, fmt, tm, names)
}

unsafe fn wcsftime_with_names(
    buf: *mut u16,
    max: usize,
    fmt: *const u16,
    tm: *const Tm,
    names: &super::locale::TimeLocaleNames,
) -> usize {
    format_time_checked::<2>(buf.cast(), max, fmt.cast(), tm, names)
}

pub unsafe extern "win64" fn strftime(buf: *mut u8, max: usize, fmt: *const u8, tm: *const Tm) -> usize {
    strftime_with_names(buf, max, fmt, tm, super::locale::time_locale_names(std::ptr::null_mut()))
}
pub unsafe extern "win64" fn _strftime_l(buf: *mut u8, max: usize, fmt: *const u8, tm: *const Tm, l: *mut c_void) -> usize {
    strftime_with_names(buf, max, fmt, tm, super::locale::time_locale_names(l))
}
pub unsafe extern "win64" fn _Strftime(buf: *mut u8, max: usize, fmt: *const u8, tm: *const Tm, names: *mut c_void) -> usize {
    format_time_snapshot::<1>(buf, max, fmt, tm, names)
}
pub unsafe extern "win64" fn wcsftime(buf: *mut u16, max: usize, fmt: *const u16, tm: *const Tm) -> usize {
    wcsftime_with_names(buf, max, fmt, tm, super::locale::time_locale_names(std::ptr::null_mut()))
}
pub unsafe extern "win64" fn _wcsftime_l(buf: *mut u16, max: usize, fmt: *const u16, tm: *const Tm, l: *mut c_void) -> usize {
    wcsftime_with_names(buf, max, fmt, tm, super::locale::time_locale_names(l))
}
pub unsafe extern "win64" fn _Wcsftime(buf: *mut u16, max: usize, fmt: *const u16, tm: *const Tm, names: *mut c_void) -> usize {
    format_time_snapshot::<2>(buf.cast(), max, fmt.cast(), tm, names)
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

pub(crate) unsafe fn fixed_now<T: From<u8>>(
    out: *mut T, size: usize, date: bool, crt: TimeCrt,
) -> i32 {
    let name = if date { "_strdate_s" } else { "_strtime_s" };
    if out.is_null() || (size == 0 && crt != TimeCrt::Legacy) {
        return crt.checked_from_vc8(name, EINVAL);
    }
    if size < 9 {
        if size != 0 {
            out.write_unaligned(T::from(0));
        }
        return crt.checked_from_vc8(name, ERANGE);
    }
    let Some((local, _)) = zone::local(now()) else {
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
    ($plain:ident, $secure:ident, $unit:ty, $date:literal, $crt:path) => {
        pub unsafe extern "win64" fn $plain(out: *mut $unit) -> *mut $unit {
            if $crate::ucrt::time::fixed_now(out, 9, $date, $crt) == 0 { out } else { std::ptr::null_mut() }
        }
        pub unsafe extern "win64" fn $secure(out: *mut $unit, size: usize) -> i32 {
            $crate::ucrt::time::fixed_now(out, size, $date, $crt)
        }
    };
}

pub(crate) use fixed_time;

fixed_time!(_strdate, _strdate_s, u8, true, TimeCrt::Ucrt);
fixed_time!(_strtime, _strtime_s, u8, false, TimeCrt::Ucrt);
fixed_time!(_wstrdate, _wstrdate_s, u16, true, TimeCrt::Ucrt);
fixed_time!(_wstrtime, _wstrtime_s, u16, false, TimeCrt::Ucrt);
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
    out: *mut T, size: usize, tm: *const Tm, crt: TimeCrt, secure: bool,
) -> i32 {
    if !out.is_null() && size != 0 {
        out.write_unaligned(T::from(0));
    }
    if !out.is_null() && size >= 26 && !tm.is_null() {
        if let Some(text) = fixed_calendar(tm.read_unaligned(), crt != TimeCrt::Ucrt) {
            write_fixed(out, &text);
            return 0;
        }
    }
    if secure { crt.invalid("asctime_s", EINVAL) } else { time_error(EINVAL) }
}

pub(crate) unsafe fn asctime_narrow(tm: *const Tm, crt: TimeCrt) -> *mut u8 {
    let out = ASC.with(|cell| cell.get().cast::<u8>());
    crate::msvcrt::ptd::PTD.with(|ptd| ptd.asctime.set(out));
    if asctime_into(out, 26, tm, crt, false) == 0 { out } else { std::ptr::null_mut() }
}

pub(crate) unsafe fn asctime_wide(tm: *const Tm, crt: TimeCrt) -> *mut u16 {
    let out = WASC.with(|cell| cell.get().cast::<u16>());
    crate::msvcrt::ptd::PTD.with(|ptd| ptd.wasctime.set(out));
    if asctime_into(out, 26, tm, crt, false) == 0 { out } else { std::ptr::null_mut() }
}

pub unsafe extern "win64" fn asctime_s(buf: *mut u8, size: usize, tm: *const Tm) -> i32 {
    asctime_into(buf, size, tm, TimeCrt::Ucrt, true)
}

pub unsafe extern "win64" fn _wasctime_s(buf: *mut u16, size: usize, tm: *const Tm) -> i32 {
    asctime_into(buf, size, tm, TimeCrt::Ucrt, true)
}

pub unsafe extern "win64" fn asctime(tm: *const Tm) -> *mut u8 {
    asctime_narrow(tm, TimeCrt::Ucrt)
}

pub unsafe extern "win64" fn _wasctime(tm: *const Tm) -> *mut u16 {
    asctime_wide(tm, TimeCrt::Ucrt)
}

pub(crate) unsafe fn ctime_into<T: Copy + Into<i64>, U: From<u8>>(
    out: *mut U, size: usize, seconds: *const T, crt: TimeCrt,
) -> i32 {
    let wide = std::mem::size_of::<U>() == 2;
    // Wine time.c: old narrow ctime_s rejects a short buffer before
    // writing. UCRT clears any nonempty buffer, narrow or wide, first.
    if out.is_null() || size == 0 || (crt != TimeCrt::Ucrt && !wide && size < 26) {
        return crt.invalid("ctime_s", EINVAL);
    }
    out.write_unaligned(U::from(0));
    if (crt == TimeCrt::Ucrt && size < 26) || seconds.is_null() {
        return crt.invalid("ctime_s", EINVAL);
    }
    let t = seconds.read_unaligned().into();
    if !(0..=MAX_TIME64).contains(&t) {
        return if wide && crt != TimeCrt::Ucrt {
            crt.invalid("_wctime_s", EINVAL)
        } else {
            time_error(EINVAL)
        };
    }
    let mut tm = Tm::default();
    let rc = calendar_time(&mut tm, &t, true, crt);
    if rc != 0 { return rc; }
    asctime_into(out, size, &tm, crt, true)
}

// Win64 ctime aliases use a 64-bit timestamp. The older runtimes use zero
// padding for single-digit days while UCRT uses the C89 space padding.
macro_rules! calendar_exports {
    ($name:ident, $secure:ident, $time:ty, $unit:ty, $local:ident, $fmt:ident, $crt:path) => {
        pub unsafe extern "win64" fn $name(t: *const $time) -> *mut $unit {
            let tm = $local(t);
            if tm.is_null() { std::ptr::null_mut() } else { $fmt(tm) }
        }
        pub unsafe extern "win64" fn $secure(out: *mut $unit, size: usize, t: *const $time) -> i32 {
            $crate::ucrt::time::ctime_into(out, size, t, $crt)
        }
    };
}
pub(crate) use calendar_exports;

calendar_exports!(_ctime32, _ctime32_s, i32, u8, _localtime32, asctime, TimeCrt::Ucrt);
calendar_exports!(_ctime64, _ctime64_s, i64, u8, _localtime64, asctime, TimeCrt::Ucrt);
calendar_exports!(_wctime32, _wctime32_s, i32, u16, _localtime32, _wasctime, TimeCrt::Ucrt);
calendar_exports!(_wctime64, _wctime64_s, i64, u16, _localtime64, _wasctime, TimeCrt::Ucrt);
// @exports _ctime32 _ctime32_s _ctime64 _ctime64_s _wctime32 _wctime32_s _wctime64 _wctime64_s

// ---------------------------------------------------------------------------
// Locale time tables (msvcp140 time_get / time_put)
// ---------------------------------------------------------------------------

fn malloc_copy(bytes: &[u8]) -> *mut u8 {
    unsafe {
        let p = crate::heap::alloc(bytes.len(), false) as *mut u8;
        if p.is_null() {
            errno::set(errno::ENOMEM);
            return p;
        }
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

/// VC110 and later use a 704-byte prefix followed by 43 terminated
/// narrow strings and 43 terminated UTF-16 strings. The locale name
/// pointer in the prefix remains interned.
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

const _: () = assert!(std::mem::size_of::<LcTimeData>() == 704);
const _: () = assert!(std::mem::offset_of!(LcTimeData, refcount) == 348);
const _: () = assert!(std::mem::offset_of!(LcTimeData, w_wday_abbr) == 352);

impl LcTimeData {
    fn narrow(&mut self) -> impl Iterator<Item = &mut *const u8> {
        self.wday_abbr.iter_mut().chain(&mut self.wday)
            .chain(&mut self.month_abbr).chain(&mut self.month).chain(&mut self.ampm)
            .chain([&mut self.ww_sdatefmt, &mut self.ww_ldatefmt, &mut self.ww_timefmt])
    }

    fn wide(&mut self) -> impl Iterator<Item = &mut *const u16> {
        self.w_wday_abbr.iter_mut().chain(&mut self.w_wday)
            .chain(&mut self.w_month_abbr).chain(&mut self.w_month).chain(&mut self.w_ampm)
            .chain([&mut self.w_ww_sdatefmt, &mut self.w_ww_ldatefmt, &mut self.w_ww_timefmt])
    }
}

/// Retain non-default code pages (e.g. ".850") after the guest-visible
/// payload. The first day abbreviation must start at offset 704.
#[repr(C)]
struct TimeTrailer {
    magic: u64,
    cp: u32,
    is_c: u32,
}

pub unsafe extern "win64" fn _Gettnames() -> *mut c_void {
    time_snapshot(super::locale::time_locale_names(std::ptr::null_mut()))
}

pub(super) unsafe fn time_snapshot(names: &super::locale::TimeLocaleNames) -> *mut c_void {
    let cp = names.cp;
    let a = |s: &str| super::locale::intern_in_cp_str(s, cp);
    let w = |s: &str| super::locale::intern_wide_str(s);
    let mut d = LcTimeData {
        wday_abbr: std::array::from_fn(|i| a(&names.days_abbr[i])),
        wday: std::array::from_fn(|i| a(&names.days[i])),
        month_abbr: std::array::from_fn(|i| a(&names.mon_abbr[i])),
        month: std::array::from_fn(|i| a(&names.mons[i])),
        ampm: [a(&names.ampm[0]), a(&names.ampm[1])],
        ww_sdatefmt: a(&names.short_date),
        ww_ldatefmt: a(&names.long_date),
        ww_timefmt: a(&names.time_fmt),
        ww_caltype: 1,
        refcount: if names.is_c { -1 } else { 1 },
        w_wday_abbr: std::array::from_fn(|i| w(&names.days_abbr[i])),
        w_wday: std::array::from_fn(|i| w(&names.days[i])),
        w_month_abbr: std::array::from_fn(|i| w(&names.mon_abbr[i])),
        w_month: std::array::from_fn(|i| w(&names.mons[i])),
        w_ampm: [w(&names.ampm[0]), w(&names.ampm[1])],
        w_ww_sdatefmt: w(&names.short_date),
        w_ww_ldatefmt: w(&names.long_date),
        w_ww_timefmt: w(&names.time_fmt),
        w_ww_locale_name: w(if names.is_c { "en-US" } else { &names.bcp47 }),
    };
    let header = std::mem::size_of::<LcTimeData>();
    let narrow_end = d.narrow().try_fold(header, |n, p| {
        n.checked_add(crate::strings::strlen(*p))?.checked_add(1)
    });
    let total = narrow_end.and_then(|n| {
        d.wide().try_fold(n, |n, p| {
            n.checked_add(crate::strings::wcslen(*p).checked_add(1)?.checked_mul(2)?)
        })
    }).and_then(|n| n.checked_add(std::mem::size_of::<TimeTrailer>()));
    let Some(size) = total else {
        errno::set(errno::ENOMEM);
        return std::ptr::null_mut();
    };
    let block = crate::heap::alloc(size, false).cast::<u8>();
    if block.is_null() {
        errno::set(errno::ENOMEM);
        return std::ptr::null_mut();
    }
    let mut cursor = block.add(header);
    for p in d.narrow() {
        let bytes = crate::strings::strlen(*p) + 1;
        std::ptr::copy_nonoverlapping(*p, cursor, bytes);
        *p = cursor;
        cursor = cursor.add(bytes);
    }
    for p in d.wide() {
        let bytes = (crate::strings::wcslen(*p) + 1) * 2;
        // The preceding narrow payload can have an odd byte count.
        std::ptr::copy_nonoverlapping((*p).cast::<u8>(), cursor, bytes);
        *p = cursor.cast();
        cursor = cursor.add(bytes);
    }
    block.cast::<LcTimeData>().write_unaligned(d);
    cursor.cast::<TimeTrailer>().write_unaligned(TimeTrailer {
        magic: LC_TIME_SNAPSHOT_MAGIC,
        cp,
        is_c: u32::from(names.is_c),
    });
    block.cast()
}
pub unsafe extern "win64" fn _W_Gettnames() -> *mut c_void {
    _Gettnames()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::cstr_slice;
    #[test]
    fn setsystime_normalizes_before_validation_and_guest_privilege_checks() {
        use crate::types::err::{ERROR_INVALID_PARAMETER, ERROR_PRIVILEGE_NOT_HELD};
        let set: unsafe extern "win64" fn(*mut Tm, u32) -> u32 = _setsystime;
        assert_eq!(crate::lookup("ucrtbase.dll", "_setsystime"), Some(set as *const ()));
        let last_error = crate::teb::last_error();
        let old_errno = errno::get();
        unsafe {
            crate::teb::set_last_error(42);
            errno::set(7);
            assert_eq!(set(std::ptr::null_mut(), 0), ERROR_INVALID_PARAMETER);
            assert_eq!((crate::teb::last_error(), errno::get()), (42, 7));

            let mut bytes = [0xabu8; 38];
            let out = bytes.as_mut_ptr().add(1).cast::<Tm>();
            let source = Tm {
                tm_year: 124, tm_mon: 1, tm_mday: 28, tm_hour: 35, tm_min: 61, tm_sec: 120,
                tm_wday: -1, tm_yday: -1, tm_isdst: -1,
            };
            for (ms, error) in [
                (1000, ERROR_INVALID_PARAMETER), (999, ERROR_PRIVILEGE_NOT_HELD),
                (0x1_0000 + 999, ERROR_PRIVILEGE_NOT_HELD),
            ] {
                out.write_unaligned(source);
                assert_eq!(set(out, ms), error);
                assert_eq!(crate::teb::last_error(), error);
                assert_eq!(errno::get(), 7);
                let value = out.read_unaligned();
                assert_eq!((value.tm_year, value.tm_mon, value.tm_mday), (124, 1, 29));
                assert_eq!((value.tm_hour, value.tm_min, value.tm_sec), (12, 3, 0));
                assert_eq!((value.tm_wday, value.tm_yday), (4, 59));
                assert!(matches!(value.tm_isdst, 0 | 1));
                assert_eq!((bytes[0], bytes[37]), (0xab, 0xab));
            }
        }
        errno::set(old_errno);
        crate::teb::set_last_error(last_error);
    }

    #[test]
    fn setsystime_respects_the_calendar_storage_boundary() {
        use crate::kernel32::memory::*;
        use crate::types::err::{ERROR_NOACCESS, ERROR_PRIVILEGE_NOT_HELD};
        let last_error = crate::teb::last_error();
        let old_errno = errno::get();
        unsafe {
            let base = VirtualAlloc(
                std::ptr::null_mut(), 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE,
            ).cast::<u8>();
            assert!(!base.is_null());
            let guard = base.add(0x1000);
            let calendar = guard.sub(37).cast::<Tm>();
            calendar.write_unaligned(Tm {
                tm_year: 124, tm_mon: 2, tm_mday: 0, tm_hour: 12, tm_isdst: -1,
                ..Tm::default()
            });
            let mut old = 0;
            let flags = PAGE_READWRITE | PAGE_GUARD;
            assert_ne!(VirtualProtect(guard.cast(), 0x1000, flags, &mut old), 0);
            assert_eq!(_setsystime(calendar, 500), ERROR_PRIVILEGE_NOT_HELD);
            assert_eq!(_setsystime(guard.sub(35).cast(), 0), ERROR_NOACCESS);
            assert_eq!(query(guard as usize).unwrap().protect, flags);
            assert_ne!(VirtualProtect(guard.cast(), 0x1000, PAGE_READWRITE, &mut old), 0);
            let value = calendar.read_unaligned();
            assert_eq!((value.tm_mon, value.tm_mday, value.tm_yday), (1, 29, 59));
            assert_ne!(VirtualFree(base.cast(), 0, MEM_RELEASE), 0);
        }
        errno::set(old_errno);
        crate::teb::set_last_error(last_error);
    }

    #[test]
    fn gettnames_owns_contiguous_narrow_and_wide_strings_and_trailing_codepage() {
        use crate::ucrt::locale::{_create_locale, _free_locale, time_locale_names};
        unsafe {
            for name in [b"C\0".as_slice(), b"de-DE.850\0", b"de-DE.utf8\0"] {
                let locale = _create_locale(5, name.as_ptr());
                assert!(!locale.is_null());
                let names = time_locale_names(locale);
                let block = time_snapshot(names);
                assert!(!block.is_null());
                _free_locale(locale);
                let mut d = block.cast::<LcTimeData>().read_unaligned();
                let mut cursor = block.cast::<u8>().add(704);
                assert_eq!(d.narrow().count(), 43);
                for field in d.narrow() {
                    assert_eq!(*field, cursor.cast_const());
                    cursor = cursor.add(crate::strings::strlen(*field) + 1);
                }
                assert_eq!(d.wide().count(), 43);
                for field in d.wide() {
                    assert_eq!((*field).cast::<u8>(), cursor.cast_const());
                    cursor = cursor.add((crate::strings::wcslen(*field) + 1) * 2);
                }
                let n = crate::heap::size(block).unwrap();
                assert_eq!(
                    cursor.add(std::mem::size_of::<TimeTrailer>()),
                    block.cast::<u8>().add(n),
                );
                if names.is_c {
                    let mut packed = [0xabu8; 706];
                    let foreign = packed.as_mut_ptr().add(1);
                    std::ptr::copy_nonoverlapping(block.cast::<u8>(), foreign, 704);
                    assert!(time_names_from_snapshot(foreign.cast()).unwrap().is_c);
                    assert_eq!((packed[0], packed[705]), (0xab, 0xab));

                    // VC110+ handles share this owned C calendar. Its
                    // reference count is not a stable locale discriminator.
                    let field = std::ptr::addr_of_mut!((*block.cast::<LcTimeData>()).refcount);
                    let refs = std::sync::atomic::AtomicI32::from_ptr(field);
                    let relaxed = std::sync::atomic::Ordering::Relaxed;
                    refs.store(2, relaxed);
                    std::thread::scope(|scope| {
                        scope.spawn(|| {
                            for _ in 0..4096 {
                                refs.fetch_add(1, relaxed);
                                refs.fetch_sub(1, relaxed);
                            }
                        });
                        for _ in 0..16 {
                            let view = time_names_from_snapshot(block).unwrap();
                            assert!(view.is_c);
                            assert_eq!(view.days, names.days);
                        }
                    });
                    assert_eq!(refs.load(relaxed), 2);
                }
                let view = time_names_from_snapshot(block).unwrap();
                assert_eq!(view.cp, names.cp);
                assert_eq!(view.is_c, names.is_c);
                assert_eq!(view.mons, names.mons);
                assert_eq!(view.days, names.days);
                assert!(crate::heap::free(block));
            }
        }
    }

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

    unsafe fn check_time_error(expected: i32, check: impl FnOnce() -> i32) {
        use std::sync::atomic::{AtomicU32, Ordering};
        static CALLS: AtomicU32 = AtomicU32::new(0);
        unsafe extern "win64" fn count(
            _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            CALLS.fetch_add(1, Ordering::Relaxed);
            0
        }
        CALLS.store(0, Ordering::Relaxed);
        let prior = errno::get();
        let setter = crate::ucrt::runtime::_set_thread_local_invalid_parameter_handler;
        let old = setter(count as *const () as usize);
        let actual = check();
        let error = errno::get();
        setter(old);
        errno::set(prior);
        assert_eq!((actual, error, CALLS.load(Ordering::Relaxed)), (expected, expected, 1));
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
            check_time_error(ERANGE, || _strdate_s(buf.as_mut_ptr(), 8));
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
    fn timespec64_respects_the_guest_clock_and_win64_padding() {
        unsafe extern "win64" fn ignore(_: *const u16, _: *const u16, _: *const u16, _: u32, _: usize) {}
        unsafe {
            let old = errno::get();
            let set = super::super::runtime::_set_thread_local_invalid_parameter_handler;
            let saved = set(ignore as *const () as usize);
            let mut buf = [0xa5; 18];
            let out = buf.as_mut_ptr().add(1);
            assert_eq!(crate::lookup("ucrtbase.dll", "_o__timespec64_get"), Some(_timespec64_get as *const ()));
            errno::set(35);
            assert_eq!(_timespec64_get(out, -1), 0);
            assert_eq!(buf, [0xa5; 18]);
            let before = crate::types::now_filetime();
            assert_eq!(_timespec64_get(out, 1), 1);
            let after = crate::types::now_filetime();
            let sec = out.cast::<i64>().read_unaligned();
            let ns = out.add(8).cast::<i32>().read_unaligned();
            assert!((0..1_000_000_000).contains(&ns));
            assert_eq!(ns % 100, 0);
            let ticks = crate::types::unix_to_filetime(sec, i64::from(ns));
            assert!((before.min(after)..=before.max(after)).contains(&ticks));
            assert_eq!((buf[0], &buf[13..]), (0xa5, &[0xa5; 5][..]));
            assert_eq!(errno::get(), 35);
            assert_eq!(_timespec64_get(std::ptr::null_mut(), 1), 0);
            assert_eq!(errno::get(), EINVAL);
            set(saved);
            errno::set(old);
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
            check_time_error(EINVAL, || _get_tzname(size, std::ptr::null_mut(), 0, 2));
        }
    }

    #[test]
    fn calendar_normalization_checks_input_and_result_widths() {
        let epoch = Tm { tm_year: 70, tm_mday: 1, tm_wday: 4, ..Tm::default() };
        let input = Tm {
            tm_year: 71, tm_mon: -13, tm_mday: 31, tm_hour: 23,
            tm_min: 58, tm_sec: 120, tm_wday: i32::MAX,
            tm_yday: i32::MIN, tm_isdst: 1,
        };
        let saved = errno::get();
        unsafe {
            let mut bytes = [0x4fu8; 38];
            let tm = bytes.as_mut_ptr().add(1).cast::<Tm>();
            for narrow in [false, true] {
                tm.write_unaligned(input);
                errno::set(123);
                assert_eq!(make_time(tm, true, narrow, TimeCrt::Ucrt), 0);
                assert_eq!(tm.read_unaligned(), epoch);
                assert_eq!(errno::get(), 123);
            }
            let boundary = Tm {
                tm_year: 138, tm_mday: 19, tm_hour: 3, tm_min: 14, tm_sec: 7,
                ..Tm::default()
            };
            tm.write_unaligned(boundary);
            assert_eq!(_mkgmtime32(tm), i32::MAX);
            let over = Tm { tm_sec: 8, ..boundary };
            tm.write_unaligned(over);
            assert_eq!(_mkgmtime32(tm), -1);
            assert_eq!((errno::get(), tm.read_unaligned()), (EINVAL, over));
            assert_eq!(_mkgmtime64(tm), 1i64 << 31);
            let end = Tm {
                tm_year: 1100, tm_mon: 11, tm_mday: 31, tm_hour: 23,
                tm_min: 59, tm_sec: 59, ..Tm::default()
            };
            tm.write_unaligned(end);
            assert_eq!(_mkgmtime64(tm), 32_535_215_999);
            for bad in [
                Tm { tm_year: i32::MAX, ..end }, Tm { tm_year: i32::MIN, ..end },
                Tm { tm_mon: i32::MIN, ..epoch }, Tm { tm_mon: i32::MAX, ..end },
                Tm { tm_mday: i32::MAX, ..epoch }, Tm { tm_hour: i32::MIN, ..epoch },
                Tm { tm_mday: 33, ..end }, Tm { tm_hour: -1, ..epoch },
            ] {
                tm.write_unaligned(bad);
                errno::set(123);
                assert_eq!(_mkgmtime64(tm), -1);
                assert_eq!(errno::get(), EINVAL);
            }
            assert_eq!(_mkgmtime64(usize::MAX as *mut Tm), -1);
            assert_eq!(errno::get(), errno::EFAULT);
            assert_eq!((bytes[0], bytes[37]), (0x4f, 0x4f));
        }
        errno::set(saved);
    }

    #[test]
    fn clock_and_difftime_boundaries_do_not_wrap() {
        let saved = errno::get();
        errno::set(91);
        assert_eq!(_difftime32(0, 60), -60.0);
        assert_eq!(_difftime64(i64::MAX, i64::MAX - 7), 7.0);
        assert_eq!(errno::get(), 91);
        assert_eq!(_difftime32(i32::MIN, i32::MAX), 0.0);
        assert_eq!(errno::get(), EINVAL);
        errno::set(91);
        assert_eq!(_difftime64(1, i64::MIN), 0.0);
        assert_eq!(errno::get(), EINVAL);
        errno::set(saved);
        let last = i32::MAX as u64 * 10_000;
        assert_eq!(clock_millis(0, 9_999), 0);
        assert_eq!(clock_millis(7, 10_007), 1);
        assert_eq!(clock_millis(0, last + 9_999), i32::MAX);
        assert_eq!(clock_millis(0, last + 10_000), -1);
        assert_eq!(clock_millis(1, 0), -1);
    }

    #[test]
    fn strftime_checks_selected_fields_and_uses_the_active_picture() {
        let epoch = Tm { tm_mday: 1, tm_wday: 4, tm_year: 70, ..Tm::default() };
        let format = |s: &str| s.chars().map(u32::from).collect::<Vec<_>>();
        let result = |s: &str, tm: &Tm| strftime_str(&format(s), tm);
        assert_eq!(result("%c", &epoch).as_deref(), Some("Thu Jan  1 00:00:00 1970"));
        assert_eq!(result("%#c", &epoch).as_deref(), Some("Thursday, January 01, 1970 00:00:00"));
        assert_eq!(result("%#D %#F %#R %#T %#r", &epoch).as_deref(),
                   Some("1/1/70 1970-1-1 0:0 0:0:0 12:0:0 AM"));
        assert_eq!(result("%Oe %Om %OY %Ou", &epoch).as_deref(), Some(" 1 01 1970 4"));
        let early = Tm { tm_year: -1893, tm_wday: 2, tm_mday: 2, tm_yday: 1, ..epoch };
        assert_eq!(result("%Y %#Y %G %#G %g", &early).as_deref(), Some("0007 7 0007 0007 07"));
        let boundary = Tm { tm_year: 121, tm_wday: 5, ..epoch };
        assert_eq!(result("%G-W%V-%u", &boundary).as_deref(), Some("2020-W53-5"));

        for value in [i32::MAX, i32::MIN] {
            let malformed = Tm { tm_year: value, tm_wday: value, tm_yday: value, tm_mon: value, ..epoch };
            assert_eq!(result("%X", &malformed).as_deref(), Some("00:00:00"));
            let names = unsafe { super::super::locale::time_locale_names(std::ptr::null_mut()) };
            assert_eq!(format_win_picture("HH:mm:ss", &malformed, names, 8).as_deref(), Ok("00:00:00"));
            assert_eq!(format_win_picture("HH:mm:ss", &malformed, names, 7), Err(ERANGE));
            assert!(result("%G", &malformed).is_none());
            assert!(result("%U", &malformed).is_none());
            assert!(result("%x", &malformed).is_none());
            assert!(result("%j", &malformed).is_none());
            assert!(zone_offset(value, value, true).is_none());
        }
        assert_eq!(zone_offset(18_000, -3600, true).as_deref(), Some("-0400"));
        assert_eq!(zone_offset(-19_800, 0, false).as_deref(), Some("+0530"));
    }

    #[test]
    fn strftime_narrow_and_wide_validate_once_and_keep_adjacent_bytes() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn invalid(
            _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64,
        ) -> u64 {
            CALLS.fetch_add(1, Ordering::Relaxed);
            0
        }
        let mut tm = [0x5au8; 38];
        let mut a = [0xa5u8; 12];
        let mut w = [0xa5u8; 12];
        unsafe {
            let fields = tm.as_mut_ptr().add(1).cast::<Tm>();
            fields.write_unaligned(Tm { tm_year: -1893, ..Tm::default() });
            let narrow = a.as_mut_ptr().add(1);
            let wide = w.as_mut_ptr().add(1).cast::<u16>();
            let fmt = crate::strings::to_wide_z("%Y");
            assert_eq!(strftime(narrow, 5, b"%Y\0".as_ptr(), fields), 4);
            assert_eq!(wcsftime(wide, 5, fmt.as_ptr(), fields), 4);
            assert_eq!(&a[..7], b"\xa50007\0\xa5");
            assert_eq!(crate::strings::from_wide(wide), "0007");
            assert_eq!((w[0], w[11]), (0xa5, 0xa5));

            fields.write_unaligned(Tm { tm_year: i32::MAX, ..Tm::default() });
            CALLS.store(0, Ordering::Relaxed);
            let set = super::super::runtime::_set_thread_local_invalid_parameter_handler;
            let old = set(invalid as *const () as usize);
            let bad_a = strftime(narrow, 5, b"%Y\0".as_ptr(), fields);
            let bad_w = wcsftime(wide, 5, fmt.as_ptr(), fields);
            let bad_error = errno::get();
            let too_small = strftime(narrow, 1, b"%H\0".as_ptr(), fields);
            let range_error = errno::get();
            set(old);
            assert_eq!((bad_a, bad_w, too_small), (0, 0, 0));
            assert_eq!((bad_error, range_error), (EINVAL, ERANGE));
            assert_eq!(CALLS.load(Ordering::Relaxed), 2);
            assert_eq!((a[1], w[1], w[2], tm[0], tm[37]), (0, 0, 0, 0x5a, 0x5a));
        }
    }

    #[test]
    fn strftime_snapshot_checks_packed_header_and_overridden_strings() {
        unsafe {
            let mut packed = [0u8; 706];
            packed[0] = 0xec;
            packed[705] = 0xec;
            let data = packed.as_mut_ptr().add(1).cast::<LcTimeData>();
            let picture: Vec<_> = "HH:mm:ss\0".encode_utf16().collect();
            let field = std::ptr::addr_of_mut!((*data).w_ww_timefmt);
            field.write_unaligned(picture.as_ptr());
            let tm = Tm { tm_hour: 3, tm_sec: 1, tm_year: i32::MAX, ..Tm::default() };
            let fmt = b"%X\0".as_ptr();
            let mut a = [0xabu8; 11];
            let buf = a.as_mut_ptr().add(1);
            assert_eq!(_Strftime(buf, 9, fmt, &tm, data.cast()), 8);
            assert_eq!(&a, b"\xab03:00:01\0\xab");
            field.write_unaligned(usize::MAX as *const u16);
            assert_eq!(_Strftime(buf, 9, fmt, &tm, data.cast()), 0);
            assert_eq!((errno::get(), a[1]), (errno::EFAULT, 0));
            let mut w = [0xabu8; 20];
            let wfmt = [b'%' as u16, b'X' as u16, 0];
            assert_eq!(_Wcsftime(
                w.as_mut_ptr().add(1).cast(), 9, wfmt.as_ptr(), &tm, usize::MAX as *mut c_void,
            ), 0);
            assert_eq!((errno::get(), w[0], w[1], w[2], w[3]), (errno::EFAULT, 0xab, 0, 0, 0xab));
            assert_eq!((packed[0], packed[705]), (0xec, 0xec));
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
