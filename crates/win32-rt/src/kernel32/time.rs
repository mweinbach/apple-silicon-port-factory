//! Time: performance counter, tick count, system/local time, sleeping.
//!
//! Windows time conversions, calendar enumeration and timer entry points adapted
//! from Wine 12.0-rc2, dlls/{kernel32,kernelbase}/{file,locale,process,sync,thread}.c.
//! Copyright 1993 John Burton; 1995 Martin von Loewis; 1998 David Lee Lambert;
//! 2000 Julio César Gázquez; 1996, 1998, 2002, 2004, 2019 Alexandre Julliard
//! (including CodeWeavers); 2003 Jon Griffiths; 2005 Dmitry Timoshkov;
//! 2008 Jeff Zaroyko. Adapted portions are LGPL-2.1-or-later.

use crate::types::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

mod settings;
pub(crate) use settings::set_zone_info;
// @exports SetTimeZoneInformation SetSystemTimeAdjustment
pub use settings::{
    SetTimeZoneInformation, SetSystemTimeAdjustment,
};

mod zone_data;
mod zones;
pub(crate) use zones::for_each_zone_value;

/// Shared lock-free fast-path state for `QueryPerformanceCounter`, read both by Rust
/// [`interrupt_time_100ns`] and directly by inlined ARM64 JIT/AOT code.
#[repr(C, align(16))]
pub struct QpcFastState {
    /// `0` = uninitialized, `1` = raw `CNTVCT_EL0` fast path active, `2` = fallback (`mach`/shadow).
    pub mode: AtomicU64,
    /// `CNTVCT_EL0` ticks -> 100 ns as a Q64 fraction (`1e7 * 2^64 / CNTFRQ_EL0`).
    pub mult: AtomicU64,
    /// Offset added to scaled `CNTVCT_EL0` so raw reads match `mach_absolute_time` (100 ns).
    pub offset: AtomicU64,
}

static QPC_STATE: QpcFastState = QpcFastState {
    mode: AtomicU64::new(0),
    mult: AtomicU64::new(0),
    offset: AtomicU64::new(0),
};

/// Address of the process-wide [`QpcFastState`] for inlined ARM64 `QueryPerformanceCounter`.
/// Eagerly initializes the clock state when safe so the very first inlined call takes the fast path.
pub fn qpc_fast_state_ptr() -> usize {
    if QPC_STATE.mode.load(Ordering::Acquire) == 0 && crate::shadow::frozen_100ns().is_none() {
        let _ = init_clock_fast();
    }
    &QPC_STATE as *const QpcFastState as usize
}

/// Force `QueryPerformanceCounter` onto its slow path (used when shadow clock freezing activates).
pub fn disable_qpc_fast_path() {
    QPC_STATE.mode.store(2, Ordering::Release);
}

#[repr(C)]
struct MachTimebaseInfo {
    numer: u32,
    denom: u32,
}

extern "C" {
    fn mach_timebase_info(info: *mut MachTimebaseInfo) -> i32;
    fn mach_absolute_time() -> u64;
    fn mach_continuous_time() -> u64;
}

fn timebase() -> (u32, u32) {
    static TB: OnceLock<(u32, u32)> = OnceLock::new();
    *TB.get_or_init(|| {
        let mut info = MachTimebaseInfo { numer: 0, denom: 0 };
        unsafe { mach_timebase_info(&mut info) };
        (info.numer, info.denom)
    })
}

/// Tick source and scale for [`interrupt_time_100ns`].
struct Clock {
    /// Added to the scaled counter so raw reads agree with the
    /// `mach_absolute_time` clock (100 ns units).
    offset: u64,
    /// `CNTVCT_EL0` ticks -> 100 ns as a Q64 fraction (`1e7 / CNTFRQ_EL0`).
    mult: u64,
    /// Read the counter directly (no ISB) instead of `mach_absolute_time`.
    raw: bool,
}

#[derive(Clone, Copy)]
struct MachScale {
    num: u64,
    den: u64,
    mult: u64,
    sh1: u8,
    sh2: u8,
    fits_u64: bool,
}

impl MachScale {
    fn from_timebase(n: u32, d: u32) -> Self {
        let mut num = n as u64;
        let mut den = (d.max(1) as u64) * 100;
        if num == 0 {
            return Self { num: 0, den: 1, mult: 0, sh1: 0, sh2: 0, fits_u64: true };
        }
        let (mut a, mut b) = (num, den);
        while b != 0 {
            let t = a % b;
            a = b;
            b = t;
        }
        num /= a;
        den /= a;
        let (mult, sh1, sh2) = if den <= 1 {
            (0, 0, 0)
        } else {
            let l = (den - 1).ilog2() + 1;
            if den.is_power_of_two() {
                (0, 1, (l - 1) as u8)
            } else {
                let m = ((((1u128 << l) - den as u128) << 64) / den as u128) as u64 + 1;
                (m, 1, (l - 1) as u8)
            }
        };
        Self {
            num,
            den,
            mult,
            sh1,
            sh2,
            fits_u64: (den - 1) <= u64::MAX / num,
        }
    }

    #[inline(always)]
    fn div(self, x: u64) -> u64 {
        let t = ((x as u128 * self.mult as u128) >> 64) as u64;
        (t.wrapping_add(x.wrapping_sub(t) >> self.sh1)) >> self.sh2
    }

    #[inline(always)]
    fn scale(self, ticks: u64) -> u64 {
        if self.num == 0 || ticks == 0 {
            return 0;
        }
        if self.den == 1 {
            return ticks.wrapping_mul(self.num);
        }
        if self.fits_u64 {
            let q = self.div(ticks);
            let r = ticks - q * self.den;
            let rem_q = if self.num == 1 { 0 } else { self.div(r * self.num) };
            q.wrapping_mul(self.num).wrapping_add(rem_q)
        } else {
            ((ticks as u128 * self.num as u128) / self.den as u128) as u64
        }
    }
}

pub(crate) fn mach_abs_to_100ns(ticks: u64) -> u64 {
    if ticks == 0 {
        return 0;
    }
    static SCALE: OnceLock<MachScale> = OnceLock::new();
    let s = *SCALE.get_or_init(|| {
        let (n, d) = timebase();
        MachScale::from_timebase(n, d)
    });
    s.scale(ticks)
}

fn mach_100ns() -> u64 {
    mach_abs_to_100ns(unsafe { mach_absolute_time() })
}

fn clock() -> &'static Clock {
    static C: OnceLock<Clock> = OnceLock::new();
    C.get_or_init(|| {
        // CNTVCT_EL0 runs at CNTFRQ_EL0, which need not match mach's timebase
        // (1 GHz vs 24 MHz on recent Apple silicon).
        let frq = cntfrq();
        let raw = cfg!(target_arch = "aarch64")
            && frq > QPC_FREQUENCY as u64
            && !std::env::var("AW2_QPC_ISB").is_ok_and(|v| v == "1");
        if !raw {
            return Clock { offset: 0, mult: 0, raw: false };
        }
        let mult = (((QPC_FREQUENCY as u128) << 64) / frq as u128) as u64;
        let scaled = ((cntvct() as u128 * mult as u128) >> 64) as u64;
        Clock { offset: mach_100ns().wrapping_sub(scaled), mult, raw }
    })
}

#[inline(always)]
fn cntfrq() -> u64 {
    #[cfg(target_arch = "aarch64")]
    {
        let v: u64;
        unsafe { std::arch::asm!("mrs {}, cntfrq_el0", out(reg) v, options(nomem, nostack, preserves_flags)) };
        v
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        0
    }
}

/// `CNTVCT_EL0` without the ISB that `mach_absolute_time` issues first: the
/// read may be performed a few instructions early, far below the 100 ns QPC
/// resolution that callers ever compare across threads.
#[inline(always)]
fn cntvct() -> u64 {
    #[cfg(target_arch = "aarch64")]
    {
        let v: u64;
        unsafe { std::arch::asm!("mrs {}, cntvct_el0", out(reg) v, options(nomem, nostack, preserves_flags)) };
        v
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        #[allow(deprecated)]
        unsafe {
            libc::mach_absolute_time()
        }
    }
}

#[cold]
#[inline(never)]
fn init_clock_fast() -> u64 {
    if crate::shadow::frozen_100ns().is_some() {
        QPC_STATE.mode.store(2, Ordering::Release);
        return 2;
    }
    let c = clock();
    if c.raw {
        QPC_STATE.mult.store(c.mult, Ordering::Relaxed);
        QPC_STATE.offset.store(c.offset, Ordering::Relaxed);
        QPC_STATE.mode.store(1, Ordering::Release);
        1
    } else {
        QPC_STATE.mode.store(2, Ordering::Release);
        2
    }
}

/// Monotonic time since boot in 100ns units (Windows "interrupt time").
#[inline(always)]
pub fn interrupt_time_100ns() -> u64 {
    if let Some(v) = crate::shadow::frozen_100ns() {
        return v;
    }
    let mut mode = QPC_STATE.mode.load(Ordering::Acquire);
    if mode == 0 {
        mode = init_clock_fast();
    }
    if mode == 1 {
        let mult = QPC_STATE.mult.load(Ordering::Relaxed);
        let offset = QPC_STATE.offset.load(Ordering::Relaxed);
        return (((cntvct() as u128 * mult as u128) >> 64) as u64).wrapping_add(offset);
    }
    mach_100ns()
}

pub const QPC_FREQUENCY: i64 = 10_000_000;

#[inline(never)]
pub unsafe extern "win64" fn QueryPerformanceCounter(out: *mut i64) -> BOOL {
    out.write_unaligned(interrupt_time_100ns() as i64);
    TRUE
}

#[inline(never)]
pub unsafe extern "win64" fn QueryPerformanceFrequency(out: *mut i64) -> BOOL {
    out.write_unaligned(QPC_FREQUENCY);
    TRUE
}

pub unsafe extern "win64" fn GetTickCount() -> u32 {
    (interrupt_time_100ns() / 10_000) as u32
}

pub unsafe extern "win64" fn GetTickCount64() -> u64 {
    interrupt_time_100ns() / 10_000
}

pub unsafe extern "win64" fn QueryInterruptTime(out: *mut u64) {
    // Interrupt time includes sleep. The absolute (QPC) clock excludes it.
    out.write_unaligned(crate::shadow::frozen_100ns().unwrap_or_else(|| mach_abs_to_100ns(mach_continuous_time())));
}

pub unsafe extern "win64" fn QueryInterruptTimePrecise(out: *mut u64) {
    // The host already reads a hardware clock on every query.
    QueryInterruptTime(out);
}

pub unsafe extern "win64" fn QueryUnbiasedInterruptTime(out: *mut u64) -> BOOL {
    if out.is_null() {
        return invalid_time_parameter();
    }
    out.write_unaligned(interrupt_time_100ns());
    TRUE
}

pub unsafe extern "win64" fn QueryUnbiasedInterruptTimePrecise(out: *mut u64) {
    out.write_unaligned(crate::shadow::frozen_100ns().unwrap_or_else(mach_100ns));
}

// Kernel32 and winmm callers must share resolution requests and the same epoch.
pub unsafe extern "win64" fn timeBeginPeriod(period: u32) -> u32 {
    crate::misc::winmm::timeBeginPeriod(period)
}

pub unsafe extern "win64" fn timeEndPeriod(period: u32) -> u32 {
    crate::misc::winmm::timeEndPeriod(period)
}

pub unsafe extern "win64" fn timeGetDevCaps(caps: *mut crate::misc::winmm::TIMECAPS, size: u32) -> u32 {
    crate::misc::winmm::timeGetDevCaps(caps, size)
}

pub unsafe extern "win64" fn timeGetTime() -> u32 {
    crate::misc::winmm::timeGetTime()
}

pub unsafe extern "win64" fn timeGetSystemTime(time: *mut u8, size: u32) -> u32 {
    crate::misc::winmm::timeGetSystemTime(time.cast(), size)
}

// Wine 12.0-rc2 dlls/ntdll/unix/system.c, SystemTimeAdjustmentInformation.
// Copyright 1996-1998 Marcus Meissner. LGPL-2.1-or-later.
// KUSER_SHARED_DATA advances in 15.625 ms ticks. A timer-resolution request
// changes the scheduler's wake interval, not this wall-clock increment.
pub(crate) const SYSTEM_TIME_INCREMENT: u32 = 156_250;

pub unsafe extern "win64" fn GetSystemTimeAdjustment(
    adjustment: *mut u32,
    increment: *mut u32,
    disabled: *mut BOOL,
) -> BOOL {
    if adjustment.is_null() || increment.is_null() || disabled.is_null() {
        return invalid_time_parameter();
    }
    // Host timekeeping is automatic. No periodic guest correction is active.
    adjustment.write_unaligned(SYSTEM_TIME_INCREMENT);
    increment.write_unaligned(SYSTEM_TIME_INCREMENT);
    disabled.write_unaligned(TRUE);
    TRUE
}

pub unsafe extern "win64" fn GetSystemTimeAsFileTime(ft: *mut FILETIME) {
    ft.write_unaligned(FILETIME::from_u64(now_filetime()));
}

pub unsafe extern "win64" fn GetSystemTimePreciseAsFileTime(ft: *mut FILETIME) {
    ft.write_unaligned(FILETIME::from_u64(now_filetime()));
}

// Civil date conversion (Howard Hinnant's algorithms).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp as i64 + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// FILETIME (100ns since 1601) -> SYSTEMTIME (no time zone conversion).
pub fn filetime_to_systemtime(ft: u64) -> SYSTEMTIME {
    let total_ms = ft / 10_000;
    let ms = (total_ms % 1000) as u16;
    let secs = total_ms / 1000;
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // 1601-01-01 is day -134774 relative to 1970-01-01.
    let (y, m, d) = civil_from_days(days - 134774);
    SYSTEMTIME {
        wYear: y as u16,
        wMonth: m as u16,
        wDayOfWeek: ((days + 1) % 7) as u16, // 1601-01-01 was a Monday
        wDay: d as u16,
        wHour: (rem / 3600) as u16,
        wMinute: (rem % 3600 / 60) as u16,
        wSecond: (rem % 60) as u16,
        wMilliseconds: ms,
    }
}

pub fn systemtime_to_filetime(st: &SYSTEMTIME) -> Option<u64> {
    if !(1..=12).contains(&st.wMonth)
        || st.wDay == 0
        || st.wDay as u32 > days_in_month(st.wYear as i64, st.wMonth as u32)
        || st.wHour > 23 || st.wMinute > 59 || st.wSecond > 59
        || st.wMilliseconds > 999 || st.wYear < 1601
    {
        return None;
    }
    let days = days_from_civil(st.wYear as i64, st.wMonth as u32, st.wDay as u32) + 134774;
    let secs = days as u64 * 86400 + st.wHour as u64 * 3600 + st.wMinute as u64 * 60 + st.wSecond as u64;
    let ticks = (secs * 1000 + st.wMilliseconds as u64).checked_mul(10_000)?;
    (ticks <= i64::MAX as u64).then_some(ticks)
}

/// Host UTC offset in seconds for the requested instant (positive east of UTC).
pub fn local_utc_offset_secs(at_unix: i64) -> i64 {
    unsafe {
        let t: libc::time_t = at_unix;
        let mut tm: libc::tm = std::mem::zeroed();
        // localtime_r (reentrant) — NOT localtime(), which uses TSD slot 12 (our PEB).
        libc::localtime_r(&t, &mut tm);
        tm.tm_gmtoff
    }
}

fn now_unix() -> i64 {
    (now_filetime() as i64 - EPOCH_DIFF_100NS as i64).div_euclid(10_000_000)
}

fn invalid_time_parameter() -> BOOL {
    crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
    FALSE
}

pub unsafe extern "win64" fn GetSystemTime(st: *mut SYSTEMTIME) {
    st.write_unaligned(filetime_to_systemtime(now_filetime()));
}

pub unsafe extern "win64" fn GetLocalTime(st: *mut SYSTEMTIME) {
    let ticks = now_filetime() as i64;
    let off = local_utc_offset_secs((ticks - EPOCH_DIFF_100NS as i64).div_euclid(10_000_000));
    st.write_unaligned(filetime_to_systemtime((ticks + off * 10_000_000) as u64));
}

// Wine 12.0-rc2 dlls/kernelbase/file.c validates the calendar before
// attempting a clock change. SetLocalTime uses the current UTC offset,
// including the current DST setting, even for a date in another season.
fn requested_utc_ticks(st: &SYSTEMTIME, offset_seconds: i64) -> Option<i64> {
    // The documented SYSTEMTIME range ends at the last complete FILETIME
    // year. Weekday is informational and ignored by the conversion.
    if st.wYear > 30_827 {
        return None;
    }
    let ticks = systemtime_to_filetime(st)?;
    let utc = i128::from(ticks) - i128::from(offset_seconds) * 10_000_000;
    i64::try_from(utc).ok().filter(|value| *value >= 0)
}

fn clock_change_error(st: &SYSTEMTIME, offset_seconds: i64, has_privilege: impl FnOnce() -> bool) -> u32 {
    if requested_utc_ticks(st, offset_seconds).is_none() {
        return err::ERROR_INVALID_PARAMETER;
    }
    // Win32 temporarily enables SeSystemtimePrivilege if held by the
    // process. Check possession without changing the guest or host token.
    if !has_privilege() {
        return err::ERROR_PRIVILEGE_NOT_HELD;
    }
    // The wall clock is read-only. Wine's NtSetSystemTime also accepts a
    // request within half a second of now without changing the clock. A
    // nearby value alone cannot establish a successful clock change here.
    err::ERROR_NOT_SUPPORTED
}

unsafe fn set_wall_time(st: *const SYSTEMTIME, local: bool) -> BOOL {
    if st.is_null() {
        return invalid_time_parameter();
    }
    let mut bytes = [0; std::mem::size_of::<SYSTEMTIME>()];
    if !super::memory::guest_io_accessible(st as usize, bytes.len(), false)
        || super::memory::read_guest_io_bytes(st.cast(), &mut bytes).is_err()
    {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    let time = bytes.as_ptr().cast::<SYSTEMTIME>().read_unaligned();
    let offset = if local { local_utc_offset_secs(now_unix()) } else { 0 };
    let error = clock_change_error(&time, offset, crate::advapi32::has_systemtime_privilege);
    if error == err::ERROR_NOT_SUPPORTED {
        let api = if local { "SetLocalTime" } else { "SetSystemTime" };
        log::warn!("{api} denied a privileged request because the guest clock is read-only (ERROR_NOT_SUPPORTED)");
    }
    crate::teb::set_last_error(error);
    if local {
        crate::misc::kernelbase::invalidate_tz_specific_cache();
    }
    FALSE
}

pub unsafe extern "win64" fn SetLocalTime(st: *const SYSTEMTIME) -> BOOL {
    set_wall_time(st, true)
}

pub unsafe extern "win64" fn SetSystemTime(st: *const SYSTEMTIME) -> BOOL {
    set_wall_time(st, false)
}

pub unsafe extern "win64" fn FileTimeToSystemTime(ft: *const FILETIME, st: *mut SYSTEMTIME) -> BOOL {
    if ft.is_null() || st.is_null() {
        return invalid_time_parameter();
    }
    let v = ft.read_unaligned().to_u64();
    if v >= 0x8000_0000_0000_0000 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    st.write_unaligned(filetime_to_systemtime(v));
    TRUE
}

pub unsafe extern "win64" fn DosDateTimeToFileTime(date: u16, time: u16, ft: *mut FILETIME) -> BOOL {
    if ft.is_null() {
        return invalid_time_parameter();
    }
    let st = SYSTEMTIME {
        wYear: 1980 + (date >> 9),
        wMonth: (date >> 5) & 15,
        wDay: date & 31,
        wHour: time >> 11,
        wMinute: (time >> 5) & 63,
        wSecond: (time & 31) * 2,
        ..SYSTEMTIME::default()
    };
    // Wine returns FALSE without changing LastError for invalid packed fields.
    let Some(ticks) = systemtime_to_filetime(&st) else { return FALSE };
    ft.write_unaligned(FILETIME::from_u64(ticks));
    TRUE
}

pub unsafe extern "win64" fn FileTimeToDosDateTime(
    ft: *const FILETIME,
    fat_date: *mut u16,
    fat_time: *mut u16,
) -> BOOL {
    if ft.is_null() || fat_date.is_null() || fat_time.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let v = std::ptr::read_unaligned(ft).to_u64();
    // The conversion tests whole milliseconds, discarding sub-ms ticks
    // before rounding up to the next even second.
    let Some(rounded) = (v - v % 10_000).checked_add(19_999_999) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let st = filetime_to_systemtime(rounded);
    if st.wYear < 1980 || st.wYear > 2107 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let d = ((st.wYear - 1980) << 9) | (st.wMonth << 5) | st.wDay;
    let t = (st.wHour << 11) | (st.wMinute << 5) | (st.wSecond / 2);
    std::ptr::write_unaligned(fat_date, d);
    std::ptr::write_unaligned(fat_time, t);
    TRUE
}

pub unsafe extern "win64" fn SystemTimeToFileTime(st: *const SYSTEMTIME, ft: *mut FILETIME) -> BOOL {
    if st.is_null() || ft.is_null() {
        return invalid_time_parameter();
    }
    match systemtime_to_filetime(&st.read_unaligned()) {
        Some(v) => {
            ft.write_unaligned(FILETIME::from_u64(v));
            TRUE
        }
        None => {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn FileTimeToLocalFileTime(ft: *const FILETIME, out: *mut FILETIME) -> BOOL {
    convert_local_filetime(ft, out, 1)
}

pub unsafe extern "win64" fn LocalFileTimeToFileTime(ft: *const FILETIME, out: *mut FILETIME) -> BOOL {
    convert_local_filetime(ft, out, -1)
}

unsafe fn convert_local_filetime(ft: *const FILETIME, out: *mut FILETIME, direction: i64) -> BOOL {
    if ft.is_null() || out.is_null() {
        return invalid_time_parameter();
    }
    // Rtl{SystemTimeToLocalTime,LocalTimeToSystemTime} use the current bias.
    // Date-specific transition rules belong to the SYSTEMTIME APIs below.
    let delta = direction * local_utc_offset_secs(now_unix()) * 10_000_000;
    let ticks = ft.read_unaligned().to_u64();
    out.write_unaligned(FILETIME::from_u64(ticks.wrapping_add_signed(delta)));
    TRUE
}

pub unsafe extern "win64" fn CompareFileTime(a: *const FILETIME, b: *const FILETIME) -> i32 {
    match a.read_unaligned().to_u64().cmp(&b.read_unaligned().to_u64()) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

const TIME_ZONE_ID_UNKNOWN: u32 = 0;
const TIME_ZONE_ID_STANDARD: u32 = 1;
const TIME_ZONE_ID_DAYLIGHT: u32 = 2;
const TIME_ZONE_ID_INVALID: u32 = 0xFFFF_FFFF;

fn days_in_month(y: i64, m: u32) -> u32 {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    (days_from_civil(ny, nm, 1) - days_from_civil(y, m, 1)) as u32
}

#[derive(Clone, Copy)]
struct LocalProbe {
    isdst: bool,
    gmtoff: i64,
}

unsafe fn probe_local_fast(t: i64) -> LocalProbe {
    let tt: libc::time_t = t;
    let mut tm: libc::tm = std::mem::zeroed();
    // localtime_r (reentrant) — NOT localtime(), which uses TSD slot 12 (our PEB).
    libc::localtime_r(&tt, &mut tm);
    LocalProbe { isdst: tm.tm_isdst > 0, gmtoff: tm.tm_gmtoff }
}

unsafe fn probe_local_full(t: i64) -> (LocalProbe, i64, String) {
    let tt: libc::time_t = t;
    let mut tm: libc::tm = std::mem::zeroed();
    libc::localtime_r(&tt, &mut tm);
    let name = if tm.tm_zone.is_null() {
        "UTC".into()
    } else {
        std::ffi::CStr::from_ptr(tm.tm_zone).to_string_lossy().into_owned()
    };
    (
        LocalProbe { isdst: tm.tm_isdst > 0, gmtoff: tm.tm_gmtoff },
        tm.tm_year as i64 + 1900,
        name,
    )
}

/// Encode a DST transition instant `trans_unix` using the pre-transition UTC offset
/// `pre_gmtoff` into Windows recurring `SYSTEMTIME` format (`wYear = 0`, `wDay` = 1..5).
/// Returns `(local_year, SYSTEMTIME)`.
fn encode_transition_systemtime(trans_unix: i64, pre_gmtoff: i64) -> (i64, SYSTEMTIME) {
    let local_secs = trans_unix + pre_gmtoff;
    let days = local_secs.div_euclid(86_400);
    let sec_of_day = local_secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    // 1970-01-01 (days == 0) was Thursday (4); Windows Sunday == 0 .. Saturday == 6.
    let dow = (days + 4).rem_euclid(7) as u16;
    let dim = days_in_month(y, m);
    // Windows recurring format: 1..4 = nth occurrence in month, 5 = last occurrence.
    let nth = if d + 7 > dim { 5 } else { (d - 1) / 7 + 1 } as u16;
    let st = SYSTEMTIME {
        wYear: 0,
        wMonth: m as u16,
        wDayOfWeek: dow,
        wDay: nth,
        wHour: (sec_of_day / 3600) as u16,
        wMinute: ((sec_of_day % 3600) / 60) as u16,
        wSecond: 0,
        wMilliseconds: 0,
    };
    (y, st)
}

unsafe fn write_wide_fixed32(dst: *mut u8, s: &str) {
    for (i, c) in s.encode_utf16().take(31).enumerate() {
        std::ptr::write_unaligned(dst.add(i * 2) as *mut u16, c);
    }
}

/// Populate `TIME_ZONE_INFORMATION` (172 bytes) for the specified Unix timestamp `now`.
unsafe fn fill_tzi_at(p: *mut u8, now: i64) -> u32 {
    if p.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return TIME_ZONE_ID_INVALID;
    }
    std::ptr::write_bytes(p, 0, 172);

    let (now_probe, year, now_name) = probe_local_full(now);

    // Scan the full local calendar year with ±15h UTC padding so every UTC offset
    // (-12..+14) is covered on minute-aligned boundaries.
    let jan1_utc = days_from_civil(year, 1, 1) * 86_400;
    let next_jan1_utc = days_from_civil(year + 1, 1, 1) * 86_400;
    let scan_start = jan1_utc - 15 * 3600;
    let scan_end = next_jan1_utc + 15 * 3600;

    let mut std_date = SYSTEMTIME::default();
    let mut dst_date = SYSTEMTIME::default();
    let mut has_std_trans = false;
    let mut has_dst_trans = false;
    let mut std_sample: Option<(i64, i64)> = None;
    let mut dst_sample: Option<(i64, i64)> = None;

    let mut prev_t = scan_start;
    let mut prev = probe_local_fast(prev_t);
    while prev_t < scan_end {
        let cur_t = (prev_t + 86_400).min(scan_end);
        let cur = probe_local_fast(cur_t);
        if cur.isdst != prev.isdst {
            // Binary search within (prev_t, cur_t] down to the exact minute of the flip.
            let mut lo_min = prev_t.div_euclid(60);
            let mut hi_min = cur_t.div_euclid(60);
            while hi_min - lo_min > 1 {
                let mid = lo_min + (hi_min - lo_min) / 2;
                if probe_local_fast(mid * 60).isdst == prev.isdst {
                    lo_min = mid;
                } else {
                    hi_min = mid;
                }
            }
            let pre_t = lo_min * 60;
            let trans_t = hi_min * 60;
            let pre_probe = probe_local_fast(pre_t);
            let post_probe = probe_local_fast(trans_t);
            let (ty, st) = encode_transition_systemtime(trans_t, pre_probe.gmtoff);
            if ty == year {
                if !pre_probe.isdst && post_probe.isdst {
                    // 0 -> 1: transition into Daylight Saving Time (DaylightDate).
                    dst_date = st;
                    has_dst_trans = true;
                    std_sample.get_or_insert((pre_t, pre_probe.gmtoff));
                    dst_sample.get_or_insert((trans_t, post_probe.gmtoff));
                } else if pre_probe.isdst && !post_probe.isdst {
                    // 1 -> 0: transition back to Standard Time (StandardDate).
                    std_date = st;
                    has_std_trans = true;
                    dst_sample.get_or_insert((pre_t, pre_probe.gmtoff));
                    std_sample.get_or_insert((trans_t, post_probe.gmtoff));
                }
            }
        }
        prev_t = cur_t;
        prev = cur;
    }

    if has_std_trans || has_dst_trans {
        let (std_t, std_off) = std_sample.unwrap_or((now, now_probe.gmtoff));
        let (dst_t, dst_off) = dst_sample.unwrap_or((now, now_probe.gmtoff));
        let (_, _, std_name) = probe_local_full(std_t);
        let (_, _, dst_name) = probe_local_full(dst_t);

        let bias = (-std_off / 60) as i32;
        let std_bias = 0i32;
        let dst_bias = ((std_off - dst_off) / 60) as i32;

        std::ptr::write_unaligned(p as *mut i32, bias);
        write_wide_fixed32(p.add(4), &std_name);
        std::ptr::write_unaligned(p.add(68) as *mut SYSTEMTIME, std_date);
        std::ptr::write_unaligned(p.add(84) as *mut i32, std_bias);
        write_wide_fixed32(p.add(88), &dst_name);
        std::ptr::write_unaligned(p.add(152) as *mut SYSTEMTIME, dst_date);
        std::ptr::write_unaligned(p.add(168) as *mut i32, dst_bias);

        if now_probe.isdst {
            TIME_ZONE_ID_DAYLIGHT
        } else {
            TIME_ZONE_ID_STANDARD
        }
    } else {
        let bias = (-now_probe.gmtoff / 60) as i32;
        std::ptr::write_unaligned(p as *mut i32, bias);
        write_wide_fixed32(p.add(4), &now_name);
        write_wide_fixed32(p.add(88), &now_name);
        TIME_ZONE_ID_UNKNOWN
    }
}

/// TIME_ZONE_INFORMATION (172 bytes).
pub unsafe fn fill_tzi(p: *mut u8) -> u32 {
    let now = now_unix();
    let result = fill_tzi_at(p, now);
    if result != TIME_ZONE_ID_INVALID {
        let host = p.cast::<ZoneInfo>().read_unaligned();
        p.cast::<ZoneInfo>().write_unaligned(host.with_host_names(local_year(now)));
    }
    result
}

pub unsafe extern "win64" fn GetTimeZoneInformation(p: *mut u8) -> u32 {
    fill_tzi(p)
}

pub unsafe extern "win64" fn GetDynamicTimeZoneInformation(p: *mut u8) -> u32 {
    if p.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return TIME_ZONE_ID_INVALID;
    }
    std::ptr::write_bytes(p, 0, 432);
    let r = fill_tzi(p);
    // TimeZoneKeyName[128] at 172 (copy StandardName[32] = 64 bytes),
    // DynamicDaylightTimeDisabled at 428 stays 0 (FALSE).
    std::ptr::copy_nonoverlapping(p.add(4), p.add(172), 64);
    r
}

pub unsafe extern "win64" fn GetDaylightFlag() -> BOOL {
    probe_local_fast(now_unix()).isdst as BOOL
}

// The fixed prefix of DYNAMIC_TIME_ZONE_INFORMATION is TIME_ZONE_INFORMATION.
// Keeping the field offsets explicit in one C layout also lets callers supply
// an unaligned guest buffer, or use the same SYSTEMTIME for input and output.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ZoneInfo {
    bias: i32,
    standard_name: [u16; 32],
    standard_date: SYSTEMTIME,
    standard_bias: i32,
    daylight_name: [u16; 32],
    daylight_date: SYSTEMTIME,
    daylight_bias: i32,
}

const _: () = assert!(std::mem::size_of::<ZoneInfo>() == 172);
const TICKS_PER_MINUTE: i128 = 600_000_000;
const TICKS_PER_DAY: i128 = 1440 * TICKS_PER_MINUTE;

fn local_year(now: i64) -> u16 {
    civil_from_days((now + local_utc_offset_secs(now)).div_euclid(86_400)).0 as u16
}

fn local_zone(year: u16) -> ZoneInfo {
    let ts = if year == 0 {
        now_unix()
    } else {
        // Sample well away from either year boundary. fill_tzi_at then scans
        // the complete local year, including southern hemisphere transitions.
        days_from_civil(year as i64, 7, 1) * 86_400
    };
    let mut info = ZoneInfo::default();
    unsafe { fill_tzi_at((&mut info as *mut ZoneInfo).cast(), ts) };
    info
}

// As in Wine's compare_tzdate, wYear == 0 specifies an nth weekday, with
// occurrence five meaning "last". Otherwise wDay is a calendar day.
fn transition_ticks(rule: SYSTEMTIME, year: i64) -> Option<i128> {
    if !(1..=12).contains(&rule.wMonth) || rule.wDay == 0
        || rule.wHour > 23 || rule.wMinute > 59
    {
        return None;
    }
    let month = rule.wMonth as u32;
    let last = days_in_month(year, month);
    let day = if rule.wYear == 0 {
        if rule.wDay > 5 || rule.wDayOfWeek > 6 {
            return None;
        }
        let first_dow = (days_from_civil(year, month, 1) + 4).rem_euclid(7) as u32;
        let first = 1 + (7 + rule.wDayOfWeek as u32 - first_dow) % 7;
        let nth = first + 7 * (rule.wDay as u32 - 1);
        if nth > last { nth - 7 } else { nth }
    } else if rule.wDay as u32 <= last {
        rule.wDay as u32
    } else {
        return None;
    };
    let days = days_from_civil(year, month, day) + 134774;
    let minutes = rule.wHour as i128 * 60 + rule.wMinute as i128;
    Some(days as i128 * TICKS_PER_DAY + minutes * TICKS_PER_MINUTE)
}

impl ZoneInfo {
    fn to_bytes(self) -> [u8; 172] {
        let mut raw = [0u8; 172];
        unsafe { raw.as_mut_ptr().cast::<Self>().write_unaligned(self) };
        raw
    }

    fn from_bytes(raw: [u8; 172]) -> Self {
        unsafe { raw.as_ptr().cast::<Self>().read_unaligned() }
    }

    fn with_host_names(self, year: u16) -> Self {
        zones::host_key().and_then(|key| self.with_windows_names(&key, year)).unwrap_or(self)
    }

    // Like Wine 12.0-rc2 dlls/ntdll/unix/system.c, match the host zone
    // against registry dates for this year before using its Windows names.
    // Copyright 1996-1998 Marcus Meissner. LGPL-2.1-or-later.
    fn with_windows_names(self, key: &str, year: u16) -> Option<Self> {
        let named = zones::for_year(key, year, false).ok()?;
        // GetDynamicTimeZoneInformation also uses the standard name as
        // its key. Keep the host's names when the two would diverge.
        let standard = named.standard_name.iter().copied().take_while(|&c| c != 0);
        if !standard.eq(key.encode_utf16()) || named.bias != self.bias
            || named.standard_bias != self.standard_bias
            || (self.daylight_date.wMonth != 0 && named.daylight_bias != self.daylight_bias)
        {
            return None;
        }
        for (local, registered) in [
            (self.standard_date, named.standard_date),
            (self.daylight_date, named.daylight_date),
        ] {
            if local.wMonth == 0 && registered.wMonth == 0 {
                continue;
            }
            if transition_ticks(local, i64::from(year))? != transition_ticks(registered, i64::from(year))? {
                return None;
            }
        }
        Some(Self {
            standard_name: named.standard_name,
            daylight_name: named.daylight_name,
            ..self
        })
    }

    fn convert(&self, ticks: u64, to_utc: bool) -> Option<SYSTEMTIME> {
        // Transitions are wall-clock times *before* the change. For a UTC
        // input, use the standard clock to decide when daylight starts and
        // the daylight clock to decide when it ends. For a local input this
        // reproduces Windows' choice at repeated and skipped wall times.
        let bias = self.bias as i128 * TICKS_PER_MINUTE;
        let raw = ticks as i128;
        let mut shift = bias;
        if self.daylight_date.wMonth != 0 {
            let base = if to_utc { raw } else { raw - bias };
            let year = civil_from_days(base.div_euclid(TICKS_PER_DAY) as i64 - 134774).0;
            let (start, end) = crate::misc::kernelbase::lookup_or_compute_cutovers(
                &self.to_bytes(), year, || Some((
                    transition_ticks(self.daylight_date, year)?,
                    transition_ticks(self.standard_date, year)?,
                )),
            )?;
            let daylight = self.daylight_bias as i128 * TICKS_PER_MINUTE;
            let standard = self.standard_bias as i128 * TICKS_PER_MINUTE;
            let after_start = (if to_utc { base } else { base - standard }) >= start;
            let before_end = (if to_utc { base } else { base - daylight }) < end;
            let dst = if start < end {
                after_start && before_end
            } else {
                after_start || before_end
            };
            shift += if dst { daylight } else { standard };
        }
        let adjusted = if to_utc { raw + shift } else { raw - shift };
        (0..=i64::MAX as i128).contains(&adjusted).then(|| filetime_to_systemtime(adjusted as u64))
    }
}

unsafe fn convert_zone_time(
    zone: *const u8,
    source: *const SYSTEMTIME,
    dest: *mut SYSTEMTIME,
    to_utc: bool,
    dynamic: bool,
) -> BOOL {
    if source.is_null() || dest.is_null() {
        return invalid_time_parameter();
    }
    let date = match super::guest::read::<16>(source.cast()) {
        Ok(raw) => raw.as_ptr().cast::<SYSTEMTIME>().read_unaligned(),
        Err(e) => {
            crate::teb::set_last_error(e);
            return FALSE;
        }
    };
    let Some(ticks) = systemtime_to_filetime(&date) else { return invalid_time_parameter() };
    let info = if dynamic || zone.is_null() {
        zone_for_year(zone, if dynamic { date.wYear } else { 0 })
    } else {
        super::guest::read(zone).map(ZoneInfo::from_bytes)
    };
    let info = match info {
        Ok(info) => info,
        Err(e) => {
            crate::teb::set_last_error(e);
            return FALSE;
        }
    };
    let Some(mut result) = info.convert(ticks, to_utc) else { return invalid_time_parameter() };
    if dynamic && !to_utc && result.wYear != date.wYear {
        // The local year selects the dynamic rule, including for UTC instants
        // which fall on the other side of midnight on December 31 / January 1.
        let other = match zone_for_year(zone, result.wYear) {
            Ok(info) => info,
            Err(e) => {
                crate::teb::set_last_error(e);
                return FALSE;
            }
        };
        let Some(corrected) = other.convert(ticks, false) else { return invalid_time_parameter() };
        result = corrected;
    }
    let mut bytes = [0u8; size_of::<SYSTEMTIME>()];
    bytes.as_mut_ptr().cast::<SYSTEMTIME>().write_unaligned(result);
    if let Err(e) = super::guest::write(dest, &bytes) {
        crate::teb::set_last_error(e);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn SystemTimeToTzSpecificLocalTime(
    zone: *const u8,
    utc: *const SYSTEMTIME,
    local: *mut SYSTEMTIME,
) -> BOOL {
    convert_zone_time(zone, utc, local, false, false)
}

pub unsafe extern "win64" fn TzSpecificLocalTimeToSystemTime(
    zone: *const u8,
    local: *const SYSTEMTIME,
    utc: *mut SYSTEMTIME,
) -> BOOL {
    convert_zone_time(zone, local, utc, true, false)
}

pub unsafe extern "win64" fn SystemTimeToTzSpecificLocalTimeEx(
    zone: *const u8,
    utc: *const SYSTEMTIME,
    local: *mut SYSTEMTIME,
) -> BOOL {
    convert_zone_time(zone, utc, local, false, true)
}

pub unsafe extern "win64" fn TzSpecificLocalTimeToSystemTimeEx(
    zone: *const u8,
    local: *const SYSTEMTIME,
    utc: *mut SYSTEMTIME,
) -> BOOL {
    convert_zone_time(zone, local, utc, true, true)
}

unsafe fn zone_key(zone: *const u8) -> Result<String, u32> {
    if zone.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if (zone as usize).checked_add(428).is_none() {
        return Err(err::ERROR_NOACCESS);
    }
    let units = super::guest::wide(zone.wrapping_add(172).cast(), 128)?;
    let key = String::from_utf16(&units).map_err(|_| err::ERROR_INVALID_PARAMETER)?;
    if key.contains(['/', '\\']) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(key)
}

unsafe fn zone_for_year(zone: *const u8, year: u16) -> Result<ZoneInfo, u32> {
    use crate::misc::kernelbase::lookup_or_compute_zone_for_year;
    if zone.is_null() {
        return lookup_or_compute_zone_for_year(None, year, false, || {
            let host = local_zone(year);
            let effective = if year == 0 { local_year(now_unix()) } else { year };
            Ok(host.with_host_names(effective).to_bytes())
        }).map(ZoneInfo::from_bytes);
    }
    let key = zone_key(zone)?;
    let disabled = super::guest::read::<1>(zone.wrapping_add(428))?[0] != 0;
    lookup_or_compute_zone_for_year(Some(&key), year, disabled, || {
        named_zone_for_year(&key, year, disabled).map(ZoneInfo::to_bytes)
    }).map(ZoneInfo::from_bytes)
}

fn named_zone_for_year(key: &str, year: u16, disabled: bool) -> Result<ZoneInfo, u32> {
    let named = zones::for_year(key, year, disabled);
    if matches!(named, Err(err::ERROR_FILE_NOT_FOUND)) {
        // An unmatched current zone keeps its host abbreviation. In that
        // case the host can still supply historical rules for that zone.
        let current = local_zone(0);
        let n = current.standard_name.iter().position(|&c| c == 0).unwrap_or(32);
        if !key.is_empty() && key.eq_ignore_ascii_case(&String::from_utf16_lossy(&current.standard_name[..n])) {
            return Ok(if disabled { current } else { local_zone(year) });
        }
    }
    named
}

// Both dynamic zone entry points return a Win32 status directly. Stage the
// results locally to avoid publishing a partial entry or a single year.
pub unsafe extern "win64" fn GetDynamicTimeZoneInformationEffectiveYears(
    zone: *const u8,
    first: *mut u32,
    last: *mut u32,
) -> u32 {
    if first.is_null() || last.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let key = match zone_key(zone) {
        Ok(key) => key,
        Err(status) => return status,
    };
    let Ok((start, end)) = zones::effective_years(&key) else {
        // Wine returns FILE_NOT_FOUND for absent or non-DWORD entries.
        return err::ERROR_FILE_NOT_FOUND;
    };
    first.write_unaligned(start);
    last.write_unaligned(end);
    err::ERROR_SUCCESS
}

// Available via kernelbase.dll and advapi32.dll, not a kernel32 export.
pub(crate) unsafe extern "win64" fn enum_dynamic_time_zone_information(
    index: u32,
    out: *mut u8,
) -> u32 {
    if out.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let (info, name) = match zones::enumerate(index) {
        Ok(entry) => entry,
        Err(status) => return status,
    };
    out.cast::<ZoneInfo>().write_unaligned(info);
    out.add(172).cast::<[u16; 128]>().write_unaligned(name);
    // DynamicDaylightTimeDisabled (BOOLEAN) and three bytes of padding.
    out.add(428).cast::<u32>().write_unaligned(0);
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn GetTimeZoneInformationForYear(
    year: u16,
    zone: *const u8,
    out: *mut u8,
) -> BOOL {
    if out.is_null() {
        return invalid_time_parameter();
    }
    match zone_for_year(zone, year) {
        Ok(info) => {
            if let Err(e) = super::guest::write(out, &info.to_bytes()) {
                crate::teb::set_last_error(e);
                return FALSE;
            }
            TRUE
        }
        Err(e) => {
            crate::teb::set_last_error(e);
            FALSE
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreciseSleepMode {
    /// Follow `winmm::timeBeginPeriod` (engage `mach_wait_until` when period `<= 15 ms` is active).
    Auto,
    /// Always use `mach_wait_until` for short sleeps (`1..=15 ms`).
    ForceOn,
    /// Never use `mach_wait_until` (explicit `PORT_PRECISE_SLEEP=0` / `AW2_PRECISE_SLEEP=0`).
    ForceOff,
}

fn precise_sleep_mode() -> PreciseSleepMode {
    static MODE: OnceLock<PreciseSleepMode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let val = std::env::var("PORT_PRECISE_SLEEP")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| {
                std::env::var("AW2_PRECISE_SLEEP")
                    .ok()
                    .filter(|v| !v.trim().is_empty())
            });
        match val.as_deref().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("0" | "false" | "no" | "off") => PreciseSleepMode::ForceOff,
            Some(_) => PreciseSleepMode::ForceOn,
            None => PreciseSleepMode::Auto,
        }
    })
}

pub(crate) fn should_use_precise_sleep(ms: u32) -> bool {
    if ms == 0 || ms > 15 {
        return false;
    }
    match precise_sleep_mode() {
        PreciseSleepMode::ForceOn => true,
        PreciseSleepMode::ForceOff => false,
        PreciseSleepMode::Auto => crate::misc::winmm::high_res_timer_active(),
    }
}

fn mach_sleep_ns(ns: u64) {
    unsafe extern "C" {
        fn mach_wait_until(deadline: u64) -> i32;
    }
    let (n, d) = timebase();
    if n == 0 {
        std::thread::sleep(std::time::Duration::from_nanos(ns));
        return;
    }
    let now = unsafe { mach_absolute_time() };
    let ticks = (ns as u128 * d as u128 / n as u128) as u64;
    let deadline = now.saturating_add(ticks);
    loop {
        let kr = unsafe { mach_wait_until(deadline) };
        if kr == 0 || crate::thread::is_current_terminate_requested() {
            break;
        }
        if unsafe { mach_absolute_time() } >= deadline {
            break;
        }
    }
}

pub unsafe extern "win64" fn Sleep(ms: u32) {
    sleep_ms(ms);
}

pub fn sleep_ms(ms: u32) {
    crate::thread::sched::flush_pending_qos();
    if ms == 0 {
        std::thread::yield_now();
    } else if ms == INFINITE {
        let _scope = crate::hitch::Scope::enter(crate::hitch::ActKind::Sleep, u64::MAX);
        if crate::wait_trace::enabled() {
            crate::wait_trace::begin_active_wait(
                crate::wait_trace::WaitObjKind::Sleep,
                u64::MAX,
                0,
                0,
                crate::hitch::now_ns(),
            );
        }
        loop {
            std::thread::park();
        }
    } else {
        let _scope = crate::hitch::Scope::enter(crate::hitch::ActKind::Sleep, ms as u64);
        let tracing = crate::wait_trace::enabled();
        let t0 = if tracing {
            let t = crate::hitch::now_ns();
            crate::wait_trace::begin_active_wait(
                crate::wait_trace::WaitObjKind::Sleep,
                ms as u64,
                0,
                crate::wait_trace::WAIT_FLAG_HAD_TIMEOUT,
                t,
            );
            t
        } else {
            0
        };
        if should_use_precise_sleep(ms) {
            mach_sleep_ns(ms as u64 * 1_000_000);
        } else {
            std::thread::sleep(std::time::Duration::from_millis(ms as u64));
        }
        if tracing {
            crate::wait_trace::record_wait_end(
                crate::wait_trace::WaitObjKind::Sleep,
                ms as u64,
                0,
                t0,
                crate::hitch::now_ns(),
                crate::wait_trace::WaitOutcome::TimedOut,
                crate::wait_trace::WAIT_FLAG_HAD_TIMEOUT,
                crate::wait_trace::WakeInfo::empty(),
            );
        }
    }
    crate::thread::sched::flush_pending_qos();
}

pub unsafe extern "win64" fn SleepEx(ms: u32, alertable: BOOL) -> u32 {
    crate::thread::sched::flush_pending_qos();
    if alertable != 0 {
        let woke_apc = crate::handles::alertable_sleep(ms);
        crate::thread::sched::flush_pending_qos();
        if woke_apc {
            return WAIT_IO_COMPLETION;
        }
        return 0;
    }
    sleep_ms(ms);
    0
}

#[inline(never)]
pub unsafe extern "win64" fn SwitchToThread() -> BOOL {
    crate::thread::sched::flush_pending_qos();
    libc::sched_yield();
    TRUE
}

static PROCESS_START: OnceLock<u64> = OnceLock::new();

pub fn process_start_filetime() -> u64 {
    *PROCESS_START.get_or_init(now_filetime)
}

enum AccountingTarget {
    Process(HANDLE),
    Thread(HANDLE),
}

impl AccountingTarget {
    // Both NT queries return KERNEL_USER_TIMES in 100 ns units. ThreadTimes
    // keeps the original creation time and final CPU sample after thread exit.
    unsafe fn times(self) -> Option<[u64; 4]> {
        let mut times = [0u64; 4];
        let buffer = times.as_mut_ptr().cast();
        let size = std::mem::size_of_val(&times) as u32;
        let status = match self {
            Self::Process(h) => crate::ntdll::NtQueryInformationProcess(h, 4, buffer, size, std::ptr::null_mut()),
            Self::Thread(h) => crate::ntdll::NtQueryInformationThread(h, 1, buffer, size, std::ptr::null_mut()),
        };
        if status < 0 {
            crate::teb::set_last_error(crate::ntdll::RtlNtStatusToDosError(status));
            return None;
        }
        Some(times)
    }

    unsafe fn write_file_times(self, outputs: [*mut FILETIME; 4]) -> BOOL {
        let Some(times) = self.times() else { return FALSE };
        for (dst, time) in outputs.into_iter().zip(times) {
            if !dst.is_null() {
                dst.write_unaligned(FILETIME::from_u64(time));
            }
        }
        TRUE
    }

    unsafe fn write_cycles(self, cycles: *mut u64) -> BOOL {
        if cycles.is_null() {
            return invalid_time_parameter();
        }
        let Some([_, _, kernel, user]) = self.times() else { return FALSE };
        // The runtime uses one nanosecond of CPU time per guest cycle.
        cycles.write_unaligned(user.saturating_add(kernel).saturating_mul(100));
        TRUE
    }
}

pub unsafe extern "win64" fn GetProcessTimes(
    process: HANDLE,
    create: *mut FILETIME,
    exit: *mut FILETIME,
    kernel: *mut FILETIME,
    user: *mut FILETIME,
) -> BOOL {
    if create.is_null() || exit.is_null() || kernel.is_null() || user.is_null() {
        return invalid_time_parameter();
    }
    AccountingTarget::Process(process).write_file_times([create, exit, kernel, user])
}

pub unsafe extern "win64" fn GetThreadTimes(
    h: HANDLE,
    create: *mut FILETIME,
    exit: *mut FILETIME,
    kernel: *mut FILETIME,
    user: *mut FILETIME,
) -> BOOL {
    AccountingTarget::Thread(h).write_file_times([create, exit, kernel, user])
}

/// One guest logical processor, in the same 100 ns units as FILETIME.
pub(crate) struct ProcessorTimes {
    pub idle: u64,
    /// Windows counts the idle thread as kernel time.
    pub kernel: u64,
    pub user: u64,
}

/// Shared by GetSystemTimes, SystemProcessorPerformanceInformation and
/// idle-cycle queries. Do not invent data for CPUs beyond the Mach sample.
pub(crate) fn processor_times_100ns() -> Option<Vec<ProcessorTimes>> {
    extern "C" {
        static mach_task_self_: libc::mach_port_t;
        fn mach_host_self() -> libc::mach_port_t;
        fn mach_port_deallocate(task: libc::mach_port_t, name: libc::mach_port_t) -> i32;
    }
    let guest = crate::process::num_cpus() as usize;
    unsafe {
        let hz = libc::sysconf(libc::_SC_CLK_TCK);
        if hz <= 0 {
            return None;
        }
        let mut processors = 0;
        let mut info = std::ptr::null_mut();
        let mut words = 0;
        let host = mach_host_self();
        let status = libc::host_processor_info(
            host, libc::PROCESSOR_CPU_LOAD_INFO, &mut processors, &mut info, &mut words,
        );
        mach_port_deallocate(mach_task_self_, host);
        if status != libc::KERN_SUCCESS || info.is_null() {
            return None;
        }
        // The count and allocation size are in integer_t units. Keep the
        // same guest-to-host indices as SystemProcessorPerformanceInformation.
        let stride = libc::CPU_STATE_MAX as usize;
        let times = (guest <= processors as usize && guest * stride <= words as usize).then(|| {
            let to_time = |ticks: u64| ticks * 10_000_000 / hz as u64;
            (0..guest).map(|index| {
                let base = info.add(index * stride);
                let ticks = |state: usize| u64::from(base.add(state).read() as u32);
                let idle = ticks(libc::CPU_STATE_IDLE as usize);
                let system = ticks(libc::CPU_STATE_SYSTEM as usize);
                let user = ticks(libc::CPU_STATE_USER as usize) + ticks(libc::CPU_STATE_NICE as usize);
                ProcessorTimes {
                    idle: to_time(idle),
                    kernel: to_time(idle + system),
                    user: to_time(user),
                }
            }).collect()
        });
        let bytes = words as usize * std::mem::size_of::<libc::integer_t>();
        libc::vm_deallocate(mach_task_self_, info as usize, bytes);
        times
    }
}

/// Use nanosecond units to match QueryThreadCycleTime and QueryProcessCycleTime.
pub(crate) fn idle_processor_cycles() -> Option<Vec<u64>> {
    let sample = processor_times_100ns()?;
    Some(sample.into_iter().map(|processor| processor.idle * 100).collect())
}

pub unsafe extern "win64" fn QueryIdleProcessorCycleTime(size: *mut u32, cycles: *mut u64) -> BOOL {
    QueryIdleProcessorCycleTimeEx(0, size, cycles)
}

pub unsafe extern "win64" fn QueryIdleProcessorCycleTimeEx(
    group: u16,
    size: *mut u32,
    cycles: *mut u64,
) -> BOOL {
    if group != 0 || size.is_null() {
        return invalid_time_parameter();
    }
    let needed = crate::process::num_cpus() * std::mem::size_of::<u64>() as u32;
    let capacity = size.read_unaligned();
    if capacity == 0 {
        size.write_unaligned(needed);
        return TRUE;
    }
    // Wine 12.0-rc2 dlls/kernel32/tests/time.c: with a nonzero size and
    // null output, Windows leaves both the size and LastError untouched.
    if cycles.is_null() {
        return TRUE;
    }
    if capacity < needed {
        size.write_unaligned(needed);
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    let Some(sample) = idle_processor_cycles() else {
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    };
    for (index, value) in sample.into_iter().enumerate() {
        cycles.add(index).write_unaligned(value);
    }
    size.write_unaligned(needed);
    TRUE
}

pub unsafe extern "win64" fn QueryThreadCycleTime(h: HANDLE, cycles: *mut u64) -> BOOL {
    AccountingTarget::Thread(h).write_cycles(cycles)
}

pub unsafe extern "win64" fn QueryProcessCycleTime(h: HANDLE, cycles: *mut u64) -> BOOL {
    AccountingTarget::Process(h).write_cycles(cycles)
}

pub unsafe extern "win64" fn GetTimeFormatA(
    locale: u32,
    flags: u32,
    time: *const SYSTEMTIME,
    format: LPCSTR,
    time_str: LPSTR,
    cch_time: i32,
) -> i32 {
    super::string::time_format_ansi(locale, flags, time, format, time_str, cch_time)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi_time_formats_the_caller_picture_and_counts_the_terminator() {
        unsafe {
            let mut raw = [0u8; 17];
            let time = raw.as_mut_ptr().add(1).cast::<SYSTEMTIME>();
            time.write_unaligned(SYSTEMTIME {
                wHour: 21, wMinute: 5, wSecond: 7, ..SYSTEMTIME::default()
            });
            let format = b"HH.mm.ss\0".as_ptr();
            let mut bytes = [0xabu8; 10];
            let out = bytes.as_mut_ptr();
            assert_eq!(GetTimeFormatA(0x409, 0, time, format, std::ptr::null_mut(), 0), 9);
            assert_eq!(GetTimeFormatA(0x409, 0, time, format, out, 8), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(bytes[8], 0xab);
            assert_eq!(GetTimeFormatA(0x409, 0, time, format, out, 9), 9);
            assert_eq!(&bytes, b"21.05.07\0\xab");
            assert_eq!(GetTimeFormatA(0x409, 0, time, format, std::ptr::null_mut(), 1), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn process_times_require_a_process_and_four_outputs() {
        unsafe {
            let mut raw = [0xabu8; 34];
            let create = raw.as_mut_ptr().add(1).cast::<FILETIME>();
            let (exit, kernel, user) = (create.add(1), create.add(2), create.add(3));
            let process = crate::handles::CURRENT_PROCESS;
            assert_eq!(GetProcessTimes(crate::handles::CURRENT_THREAD, create, exit, kernel, user), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(GetProcessTimes(process, create, exit, kernel, std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(raw, [0xab; 34]);
            assert_eq!(GetProcessTimes(process, create, exit, kernel, user), TRUE);
            assert_eq!(create.read_unaligned().to_u64(), process_start_filetime());
            assert_eq!(exit.read_unaligned().to_u64(), 0);
            assert_ne!(kernel.read_unaligned().to_u64(), 0xabab_abab_abab_abab);
            assert_ne!(user.read_unaligned().to_u64(), 0xabab_abab_abab_abab);
            assert_eq!((raw[0], raw[33]), (0xab, 0xab));
        }
    }

    #[test]
    fn clock_adjustment_uses_base_tick_and_validates_all_outputs_first() {
        unsafe {
            let mut raw = [0xabu8; 18];
            let adjust = raw.as_mut_ptr().add(1).cast::<u32>();
            let increment = raw.as_mut_ptr().add(7).cast::<u32>();
            let disabled = raw.as_mut_ptr().add(13).cast::<BOOL>();
            assert_eq!(GetSystemTimeAdjustment(adjust, increment, std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(raw, [0xab; 18]);
            crate::teb::set_last_error(0x1234);
            assert_eq!(GetSystemTimeAdjustment(adjust, increment, disabled), TRUE);
            assert_eq!(crate::teb::last_error(), 0x1234);
            assert_eq!(adjust.read_unaligned(), 156_250);
            assert_eq!(increment.read_unaligned(), adjust.read_unaligned());
            assert_eq!(disabled.read_unaligned(), TRUE);
            assert_eq!((raw[0], raw[5], raw[11], raw[17]), (0xab, 0xab, 0xab, 0xab));
        }
    }

    #[test]
    fn idle_cycles_obey_group_size_and_unaligned_buffers() {
        unsafe {
            let cpu_count = crate::process::num_cpus() as usize;
            let needed = (cpu_count * 8) as u32;
            let mut raw = [0xcdu8; 64 * 8 + 8];
            let size = raw.as_mut_ptr().add(1).cast::<u32>();
            let cycles = raw.as_mut_ptr().add(7).cast::<u64>();
            size.write_unaligned(0);
            crate::teb::set_last_error(0x1234);
            assert_eq!(QueryIdleProcessorCycleTime(size, std::ptr::null_mut()), TRUE);
            assert_eq!(size.read_unaligned(), needed);
            size.write_unaligned(4);
            assert_eq!(QueryIdleProcessorCycleTimeEx(0, size, std::ptr::null_mut()), TRUE);
            assert_eq!(size.read_unaligned(), 4);
            assert_eq!(crate::teb::last_error(), 0x1234);
            assert_eq!(QueryIdleProcessorCycleTimeEx(1, size, cycles), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(size.read_unaligned(), 4);
            assert_eq!(QueryIdleProcessorCycleTime(size, cycles), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(size.read_unaligned(), needed);
            assert!(raw[5..].iter().all(|&v| v == 0xcd));
            size.write_unaligned(64 * 8);
            if cpu_count <= crate::process::cpu_topology().host_logical as usize {
                assert_eq!(QueryIdleProcessorCycleTimeEx(0, size, cycles), TRUE);
                assert_eq!(size.read_unaligned(), needed);
                for i in 0..cpu_count {
                    assert_ne!(cycles.add(i).read_unaligned(), 0xcdcd_cdcd_cdcd_cdcd);
                }
            } else {
                assert_eq!(QueryIdleProcessorCycleTimeEx(0, size, cycles), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            }
            assert_eq!((raw[0], raw[5], raw[6], raw[7 + needed as usize]), (0xcd, 0xcd, 0xcd, 0xcd));
            assert_eq!(QueryProcessCycleTime(crate::handles::CURRENT_PROCESS, cycles), TRUE);
            let total = cycles.read_unaligned();
            assert_eq!(QueryProcessCycleTime(crate::handles::CURRENT_THREAD, cycles), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(cycles.read_unaligned(), total);
        }
    }

    #[test]
    fn clock_change_checks_calendar_and_current_bias_before_privilege() {
        let valid = SYSTEMTIME {
            wYear: 2000, wMonth: 2, wDay: 29, wDayOfWeek: u16::MAX,
            wHour: 23, wMinute: 59, wSecond: 59, wMilliseconds: 999,
        };
        let absolute = systemtime_to_filetime(&valid).unwrap() as i64;
        for offset in [-18_000, 0, 19_800] {
            assert_eq!(requested_utc_ticks(&valid, offset), Some(absolute - offset * 10_000_000));
        }
        let epoch = SYSTEMTIME { wYear: 1601, wMonth: 1, wDay: 1, ..SYSTEMTIME::default() };
        assert_eq!(requested_utc_ticks(&epoch, 0), Some(0));
        assert_eq!(requested_utc_ticks(&epoch, 3600), None);
        let last = SYSTEMTIME { wYear: 30_827, wMonth: 12, wDay: 31, ..valid };
        assert!(requested_utc_ticks(&last, 0).is_some());
        for bad in [
            SYSTEMTIME { wYear: 1600, ..epoch },
            SYSTEMTIME { wYear: 30_828, ..epoch },
            SYSTEMTIME { wYear: 1900, ..valid },
            SYSTEMTIME { wMonth: 0, ..valid },
            SYSTEMTIME { wMonth: 13, ..valid },
            SYSTEMTIME { wDay: 0, ..valid },
            SYSTEMTIME { wDay: 30, ..valid },
            SYSTEMTIME { wHour: 24, ..valid },
            SYSTEMTIME { wMinute: 60, ..valid },
            SYSTEMTIME { wSecond: 60, ..valid },
            SYSTEMTIME { wMilliseconds: 1000, ..valid },
        ] {
            assert_eq!(
                clock_change_error(&bad, 0, || panic!("invalid date reached token lookup")),
                err::ERROR_INVALID_PARAMETER,
                "{bad:?}",
            );
        }
        assert_eq!(clock_change_error(&valid, 0, || false), err::ERROR_PRIVILEGE_NOT_HELD);
        assert_eq!(clock_change_error(&valid, 0, || true), err::ERROR_NOT_SUPPORTED);
    }

    #[test]
    fn setters_stage_unaligned_fields_and_deny_the_unprivileged_guest() {
        unsafe {
            assert!(!crate::advapi32::has_systemtime_privilege());
            for (set, get) in [
                (SetLocalTime as unsafe extern "win64" fn(*const SYSTEMTIME) -> BOOL,
                    GetLocalTime as unsafe extern "win64" fn(*mut SYSTEMTIME)),
                (SetSystemTime, GetSystemTime),
            ] {
                assert_eq!(set(std::ptr::null()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(set(usize::MAX as *const SYSTEMTIME), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
                let mut raw = [0xabu8; 18];
                let st = raw.as_mut_ptr().add(1).cast::<SYSTEMTIME>();
                let leap = SYSTEMTIME {
                    wYear: 2024, wMonth: 2, wDay: 29, wDayOfWeek: u16::MAX,
                    wHour: 16, wMinute: 39, wSecond: 27, wMilliseconds: 543,
                };
                st.write_unaligned(SYSTEMTIME { wYear: 2023, ..leap });
                assert_eq!(set(st), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                st.write_unaligned(leap);
                let original = raw;
                assert_eq!(set(st), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_PRIVILEGE_NOT_HELD);
                assert_eq!(raw, original);
                // A request close to the running clock is still a privileged operation.
                get(st);
                assert_eq!(set(st), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_PRIVILEGE_NOT_HELD);
                assert_eq!((raw[0], raw[17]), (0xab, 0xab));
            }
        }
    }

    #[test]
    fn clock_and_zone_exports_resolve_to_the_right_entry_points() {
        let idle: unsafe extern "win64" fn(*mut u32, *mut u64) -> BOOL = QueryIdleProcessorCycleTime;
        let idle_ex: unsafe extern "win64" fn(u16, *mut u32, *mut u64) -> BOOL = QueryIdleProcessorCycleTimeEx;
        let adjust: unsafe extern "win64" fn(*mut u32, *mut u32, *mut BOOL) -> BOOL = GetSystemTimeAdjustment;
        let set_local: unsafe extern "win64" fn(*const SYSTEMTIME) -> BOOL = SetLocalTime;
        let set_system: unsafe extern "win64" fn(*const SYSTEMTIME) -> BOOL = SetSystemTime;
        let years: unsafe extern "win64" fn(*const u8, *mut u32, *mut u32) -> u32 =
            GetDynamicTimeZoneInformationEffectiveYears;
        let enumerate: unsafe extern "win64" fn(u32, *mut u8) -> u32 =
            crate::misc::kernelbase::EnumDynamicTimeZoneInformation;
        for (module, name, address) in [
            ("kernel32.dll", "QueryIdleProcessorCycleTime", idle as *const ()),
            ("kernel32.dll", "QueryIdleProcessorCycleTimeEx", idle_ex as *const ()),
            ("kernel32.dll", "GetSystemTimeAdjustment", adjust as *const ()),
            ("kernel32.dll", "SetLocalTime", set_local as *const ()),
            ("kernel32.dll", "SetSystemTime", set_system as *const ()),
            ("kernel32.dll", "GetDynamicTimeZoneInformationEffectiveYears", years as *const ()),
            ("kernelbase.dll", "QueryIdleProcessorCycleTime", idle as *const ()),
            ("kernelbase.dll", "QueryIdleProcessorCycleTimeEx", idle_ex as *const ()),
            ("kernelbase.dll", "GetSystemTimeAdjustment", adjust as *const ()),
            ("kernelbase.dll", "SetLocalTime", set_local as *const ()),
            ("kernelbase.dll", "SetSystemTime", set_system as *const ()),
            ("kernelbase.dll", "GetDynamicTimeZoneInformationEffectiveYears", years as *const ()),
            ("advapi32.dll", "GetDynamicTimeZoneInformationEffectiveYears", years as *const ()),
            ("advapi32.dll", "EnumDynamicTimeZoneInformation", enumerate as *const ()),
            ("kernelbase.dll", "EnumDynamicTimeZoneInformation", enumerate as *const ()),
        ] {
            assert_eq!(crate::lookup(module, name), Some(address), "{module}!{name}");
        }
    }

    #[test]
    fn dos_leap_day_roundtrip_and_invalid_fields_are_atomic() {
        unsafe {
            let mut raw = [0x8bu8; 10];
            let ft = raw.as_mut_ptr().add(1).cast::<FILETIME>();
            let time = (23 << 11) | (59 << 5) | 29;
            assert_eq!(DosDateTimeToFileTime(0x5d, time, ft), TRUE); // 1980-02-29
            let original = ft.read_unaligned().to_u64();
            let (mut date, mut packed) = (0, 0);
            assert_eq!(FileTimeToDosDateTime(ft, &mut date, &mut packed), TRUE);
            assert_eq!((date, packed), (0x5d, time));
            crate::teb::set_last_error(0x1234);
            for (bad_date, bad_time) in [(0x25d, time), (0, 0), (0x5d, 30), (0x5d, 24 << 11)] {
                assert_eq!(DosDateTimeToFileTime(bad_date, bad_time, ft), FALSE);
                assert_eq!(ft.read_unaligned().to_u64(), original);
                assert_eq!(crate::teb::last_error(), 0x1234);
            }
            assert_eq!((raw[0], raw[9]), (0x8b, 0x8b));
            assert!(systemtime_to_filetime(&SYSTEMTIME { wYear: 65535, wMonth: 1, wDay: 1, ..Default::default() }).is_none());
        }
    }

    #[test]
    fn explicit_dst_rules_and_in_place_time_conversion() {
        unsafe {
            let mut zone = ZoneInfo {
                bias: 480,
                daylight_date: SYSTEMTIME { wMonth: 3, wDay: 2, wHour: 2, ..Default::default() },
                standard_date: SYSTEMTIME { wMonth: 11, wDay: 1, wHour: 2, ..Default::default() },
                daylight_bias: -60,
                ..Default::default()
            };
            let mut zone_bytes = [0u8; 174];
            let z = zone_bytes.as_mut_ptr().add(1);
            z.cast::<ZoneInfo>().write_unaligned(zone);
            let mut input = [0xcdu8; 18];
            let p = input.as_mut_ptr().add(1).cast::<SYSTEMTIME>();
            for (month, day, hour, expected) in [(3, 10, 9, 1), (3, 10, 10, 3), (7, 5, 17, 10), (11, 3, 9, 1)] {
                let utc = SYSTEMTIME { wYear: 2024, wMonth: month, wDay: day, wHour: hour, wMinute: 30, ..Default::default() };
                p.write_unaligned(utc);
                assert_eq!(SystemTimeToTzSpecificLocalTime(z, p, p), TRUE);
                assert_eq!(p.read_unaligned().wHour, expected);
                if month != 11 { // At the fall transition 01:30 occurs twice.
                    assert_eq!(TzSpecificLocalTimeToSystemTime(z, p, p), TRUE);
                    assert_eq!(systemtime_to_filetime(&p.read_unaligned()), systemtime_to_filetime(&utc));
                }
            }
            assert_eq!((input[0], input[17]), (0xcd, 0xcd));
            zone.standard_date.wMonth = 0;
            z.cast::<ZoneInfo>().write_unaligned(zone);
            let original = p.read_unaligned();
            assert_eq!(SystemTimeToTzSpecificLocalTime(z, p, p), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(systemtime_to_filetime(&p.read_unaligned()), systemtime_to_filetime(&original));
        }
    }

    #[test]
    fn zone_registry_seed_has_unique_names_and_complete_rules() {
        let mut keys = std::collections::BTreeSet::new();
        let mut rules = 0;
        let mut zones = 0;
        let mut ranges = 0;
        for_each_zone_value(|key, name, kind, bytes| {
            assert!(keys.insert((key.to_ascii_lowercase(), name.to_ascii_lowercase())));
            match kind {
                1 => assert!(bytes.len() % 2 == 0 && bytes.ends_with(&[0, 0])),
                3 => {
                    assert_eq!(bytes.len(), 44);
                    rules += 1;
                    zones += usize::from(name == "TZI");
                }
                4 => {
                    assert_eq!(bytes.len(), 4);
                    ranges += usize::from(name == "FirstEntry");
                }
                _ => panic!("unexpected time zone value type {kind}"),
            }
        });
        assert_eq!((zones, ranges, rules, keys.len()), (142, 95, 1649, 2691));
    }

    #[test]
    fn local_zone_for_the_current_year_has_the_same_names_and_dates_as_the_live_zone() {
        unsafe {
            let mut live = [0u8; 172];
            let mut annual = [0xabu8; 172];
            let year = local_year(now_unix());
            assert_ne!(GetTimeZoneInformation(live.as_mut_ptr()), TIME_ZONE_ID_INVALID);
            assert_eq!(GetTimeZoneInformationForYear(year, std::ptr::null(), annual.as_mut_ptr()), TRUE);
            assert_eq!(annual, live);
        }
    }

    #[test]
    fn dynamic_zone_enumeration_and_effective_years_are_atomic() {
        unsafe {
            let mut dynamic = [0xadu8; 434];
            let zone = dynamic.as_mut_ptr().add(1);
            let mut years = [0x55u8; 12];
            let first = years.as_mut_ptr().add(1).cast::<u32>();
            let last = years.as_mut_ptr().add(7).cast::<u32>();
            assert_eq!(enum_dynamic_time_zone_information(0, std::ptr::null_mut()), err::ERROR_INVALID_PARAMETER);
            assert_eq!(enum_dynamic_time_zone_information(u32::MAX, zone), err::ERROR_NO_MORE_ITEMS);
            assert_eq!(dynamic, [0xad; 434]);
            // Unterminated TimeZoneKeyName, and null output.
            assert_eq!(GetDynamicTimeZoneInformationEffectiveYears(zone, first, last), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetDynamicTimeZoneInformationEffectiveYears(zone, first, std::ptr::null_mut()), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetDynamicTimeZoneInformationEffectiveYears(std::ptr::null(), first, last), err::ERROR_INVALID_PARAMETER);
            let key = zone.add(172).cast::<u16>();
            for invalid in [0xd800, b'/' as u16, b'\\' as u16] {
                key.write_unaligned(invalid);
                key.add(1).write_unaligned(0);
                assert_eq!(GetDynamicTimeZoneInformationEffectiveYears(zone, first, last), err::ERROR_INVALID_PARAMETER);
            }
            assert_eq!(years, [0x55; 12]);

            let mut found = false;
            for index in 0..256 {
                let status = enum_dynamic_time_zone_information(index, zone);
                if status == err::ERROR_NO_MORE_ITEMS { break; }
                assert_eq!(status, err::ERROR_SUCCESS);
                if zone_key(zone).unwrap() == "Pacific Standard Time" {
                    found = true;
                    break;
                }
            }
            assert!(found);
            assert_eq!((dynamic[0], dynamic[433]), (0xad, 0xad));
            assert_eq!(zone.add(428).read(), 0);
            let (bias, standard, _, _, daylight, _, _) = read_tzi_fields(zone);
            assert_eq!((bias, standard.as_str(), daylight.as_str()), (480, "Pacific Standard Time", "Pacific Daylight Time"));
            crate::teb::set_last_error(0x1234);
            assert_eq!(GetDynamicTimeZoneInformationEffectiveYears(zone, first, last), err::ERROR_SUCCESS);
            assert_eq!((first.read_unaligned(), last.read_unaligned()), (2000, 2007));
            assert_eq!((years[0], years[5], years[6], years[11]), (0x55, 0x55, 0x55, 0x55));
            let saved = years;
            for key in ["UTC", "Unknown Time Zone"] {
                let name = crate::strings::to_wide_z(key);
                std::ptr::copy_nonoverlapping(name.as_ptr().cast::<u8>(), zone.add(172), name.len() * 2);
                assert_eq!(GetDynamicTimeZoneInformationEffectiveYears(zone, first, last), err::ERROR_FILE_NOT_FOUND);
                assert_eq!(years, saved);
            }
            assert_eq!(crate::teb::last_error(), 0x1234);
        }
    }

    #[test]
    fn windows_names_require_a_matching_registry_key_bias_and_transition_dates() {
        let key = "Pacific Standard Time";
        let named = zones::for_year(key, 2024, false).unwrap();
        let mut host = ZoneInfo {
            standard_name: [0; 32],
            daylight_name: [0; 32],
            ..named
        };
        let mapped = host.with_windows_names(key, 2024).unwrap();
        assert_eq!(mapped.standard_name, named.standard_name);
        assert_eq!(mapped.daylight_name, named.daylight_name);
        assert!(host.with_windows_names("Missing zone", 2024).is_none());
        assert!(host.with_windows_names(key, 2006).is_none());
        host.bias += 1;
        assert!(host.with_windows_names(key, 2024).is_none());
        host.bias = named.bias;
        host.daylight_date.wHour += 1;
        assert!(host.with_windows_names(key, 2024).is_none());
    }

    #[test]
    fn named_time_zone_years_clamp_to_the_registry_range_and_use_the_selected_rule() {
        unsafe {
            let mut dynamic = [0u8; 434];
            let zone = dynamic.as_mut_ptr().add(1);
            let mut info = [0xa5u8; 174];
            let out = info.as_mut_ptr().add(1);
            let set_name = |name| {
                let key = crate::strings::to_wide_z(name);
                std::ptr::copy_nonoverlapping(key.as_ptr().cast::<u8>(), zone.add(172), key.len() * 2);
            };
            set_name("PACIFIC STANDARD TIME");
            for (year, standard_month, daylight_month, local_hour) in [
                (1999, 10, 4, 4), (2006, 10, 4, 4), (2007, 11, 3, 5), (2024, 11, 3, 5),
            ] {
                assert_eq!(GetTimeZoneInformationForYear(year, zone, out), TRUE);
                let tzi = out.cast::<ZoneInfo>().read_unaligned();
                assert_eq!((tzi.standard_date.wMonth, tzi.daylight_date.wMonth), (standard_month, daylight_month));
                let mut date = SYSTEMTIME { wYear: year, wMonth: 3, wDay: 24, wHour: 12, ..Default::default() };
                let ptr = &mut date as *mut SYSTEMTIME;
                assert_eq!(SystemTimeToTzSpecificLocalTimeEx(zone, ptr, ptr), TRUE);
                assert_eq!(date.wHour, local_hour);
                assert_eq!(TzSpecificLocalTimeToSystemTimeEx(zone, ptr, ptr), TRUE);
                assert_eq!(date.wHour, 12);
            }
            zone.add(428).write(1);
            assert_eq!(GetTimeZoneInformationForYear(2006, zone, out), TRUE);
            assert_eq!(out.cast::<ZoneInfo>().read_unaligned().daylight_date.wMonth, 3);

            // Wine dlls/kernel32/tests/time.c covers this year-specific gap in DST.
            zone.add(428).write(0);
            set_name("Easter Island Standard Time");
            for (year, bias, standard_month, daylight_month) in [
                (2014, 360, 4, 9), (2015, 300, 0, 0), (2016, 360, 5, 8),
            ] {
                assert_eq!(GetTimeZoneInformationForYear(year, zone, out), TRUE);
                let tzi = out.cast::<ZoneInfo>().read_unaligned();
                assert_eq!((tzi.bias, tzi.standard_date.wMonth, tzi.daylight_date.wMonth), (bias, standard_month, daylight_month));
            }
            assert_eq!((info[0], info[173]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn dynamic_time_zone_uses_host_rules_and_rejects_unknown_keys() {
        unsafe {
            let mut dynamic = [0u8; 434];
            let z = dynamic.as_mut_ptr().add(1);
            assert_ne!(GetDynamicTimeZoneInformation(z), TIME_ZONE_ID_INVALID);
            let mut info = [0xadu8; 174];
            let out = info.as_mut_ptr().add(1);
            assert_eq!(GetTimeZoneInformationForYear(2024, z, out), TRUE);
            assert_eq!((info[0], info[173]), (0xad, 0xad));
            let mut utc = SYSTEMTIME { wYear: 2024, wMonth: 6, wDay: 15, wHour: 12, ..Default::default() };
            let original = systemtime_to_filetime(&utc);
            let p = &mut utc as *mut SYSTEMTIME;
            assert_eq!(SystemTimeToTzSpecificLocalTimeEx(z, p, p), TRUE);
            assert_eq!(TzSpecificLocalTimeToSystemTimeEx(z, p, p), TRUE);
            assert_eq!(systemtime_to_filetime(&utc), original);
            let key = crate::strings::to_wide_z("Nonexistent test zone");
            std::ptr::copy_nonoverlapping(key.as_ptr().cast::<u8>(), z.add(172), key.len() * 2);
            let saved = info;
            assert_eq!(GetTimeZoneInformationForYear(2024, z, out), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(info, saved);
        }
    }

    #[test]
    fn precise_clocks_and_multimedia_aliases_handle_short_unaligned_results() {
        unsafe {
            let mut bytes = [0x6eu8; 14];
            let out = bytes.as_mut_ptr().add(1);
            QueryInterruptTime(out.cast());
            let before = out.cast::<u64>().read_unaligned();
            QueryInterruptTimePrecise(out.cast());
            assert!(out.cast::<u64>().read_unaligned() >= before);
            assert_eq!(QueryUnbiasedInterruptTime(std::ptr::null_mut()), FALSE);
            QueryUnbiasedInterruptTimePrecise(out.cast());
            let unbiased = out.cast::<u64>().read_unaligned();
            QueryUnbiasedInterruptTimePrecise(out.cast());
            assert!(out.cast::<u64>().read_unaligned() >= unbiased);
            let saved = bytes;
            assert_eq!(timeGetSystemTime(out, 11), 0);
            assert_eq!(bytes, saved);
            assert_eq!(timeGetSystemTime(out, 12), 0);
            assert_eq!(out.cast::<u32>().read_unaligned(), 1);
            assert_eq!(&bytes[9..], &[0x6e; 5]);
            assert_eq!(timeBeginPeriod(0), 97);
            assert_eq!(timeBeginPeriod(2), 0);
            assert_eq!(crate::misc::winmm::timeEndPeriod(2), 0);
        }
    }

    #[test]
    fn civil_roundtrip() {
        let st = SYSTEMTIME { wYear: 2024, wMonth: 2, wDayOfWeek: 0, wDay: 29, wHour: 13, wMinute: 14, wSecond: 15, wMilliseconds: 16 };
        let ft = systemtime_to_filetime(&st).unwrap();
        let back = filetime_to_systemtime(ft);
        assert_eq!((back.wYear, back.wMonth, back.wDay, back.wHour, back.wMinute, back.wSecond, back.wMilliseconds), (2024, 2, 29, 13, 14, 15, 16));
        assert_eq!(back.wDayOfWeek, 4); // Thursday
        assert_eq!(filetime_to_systemtime(EPOCH_DIFF_100NS).wYear, 1970);
    }

    #[test]
    fn precise_sleep_default_off_and_mach_sleep_deadline() {
        if std::env::var_os("PORT_PRECISE_SLEEP").is_none()
            && std::env::var_os("AW2_PRECISE_SLEEP").is_none()
        {
            assert!(!should_use_precise_sleep(1));
        }
        let t0 = std::time::Instant::now();
        mach_sleep_ns(1_000_000);
        assert!(t0.elapsed() >= std::time::Duration::from_micros(900));
    }

    unsafe fn read_tzi_fields(p: *const u8) -> (i32, String, SYSTEMTIME, i32, String, SYSTEMTIME, i32) {
        let bias = std::ptr::read_unaligned(p as *const i32);
        let read_w32 = |off: usize| -> String {
            let mut units = Vec::new();
            for i in 0..32 {
                let c = std::ptr::read_unaligned(p.add(off + i * 2) as *const u16);
                if c == 0 {
                    break;
                }
                units.push(c);
            }
            String::from_utf16_lossy(&units)
        };
        let std_name = read_w32(4);
        let std_date = std::ptr::read_unaligned(p.add(68) as *const SYSTEMTIME);
        let std_bias = std::ptr::read_unaligned(p.add(84) as *const i32);
        let dst_name = read_w32(88);
        let dst_date = std::ptr::read_unaligned(p.add(152) as *const SYSTEMTIME);
        let dst_bias = std::ptr::read_unaligned(p.add(168) as *const i32);
        (bias, std_name, std_date, std_bias, dst_name, dst_date, dst_bias)
    }

    fn st_tuple(st: SYSTEMTIME) -> (u16, u16, u16, u16, u16, u16, u16, u16) {
        (st.wYear, st.wMonth, st.wDayOfWeek, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds)
    }

    extern "C" {
        fn tzset();
    }

    struct TzGuard(Option<std::ffi::OsString>);
    impl TzGuard {
        fn set(tz: &str) -> Self {
            let prev = std::env::var_os("TZ");
            std::env::set_var("TZ", tz);
            unsafe { tzset() };
            Self(prev)
        }
    }
    impl Drop for TzGuard {
        fn drop(&mut self) {
            match &self.0 {
                Some(v) => std::env::set_var("TZ", v),
                None => std::env::remove_var("TZ"),
            }
            unsafe { tzset() };
        }
    }

    #[test]
    fn timezone_information_and_dynamic_tzi_match_host_and_dst_rules() {
        unsafe {
            // Unaligned buffer (+1 byte offset) exercising both exported Win32 APIs on host TZ.
            let mut raw = [0xAAu8; 433];
            let p = raw.as_mut_ptr().add(1);
            let id = GetTimeZoneInformation(p);
            assert!(id <= TIME_ZONE_ID_DAYLIGHT, "unexpected TZ id {id}");
            let (bias, std_name, std_date, std_bias, dst_name, dst_date, dst_bias) = read_tzi_fields(p);
            assert!(!std_name.is_empty());
            assert!(!dst_name.is_empty());
            assert_eq!(std_bias, 0);
            assert!((-840..=720).contains(&bias), "bias out of range: {bias}");
            if id == TIME_ZONE_ID_UNKNOWN {
                assert_eq!(st_tuple(std_date), (0, 0, 0, 0, 0, 0, 0, 0));
                assert_eq!(st_tuple(dst_date), (0, 0, 0, 0, 0, 0, 0, 0));
                assert_eq!(dst_bias, 0);
            } else {
                assert_eq!(std_date.wYear, 0);
                assert!((1..=12).contains(&std_date.wMonth));
                assert!(std_date.wDayOfWeek <= 6);
                assert!((1..=5).contains(&std_date.wDay));
                assert!(std_date.wHour <= 23 && std_date.wMinute <= 59);
                assert_eq!(dst_date.wYear, 0);
                assert!((1..=12).contains(&dst_date.wMonth));
                assert!(dst_date.wDayOfWeek <= 6);
                assert!((1..=5).contains(&dst_date.wDay));
                assert!(dst_date.wHour <= 23 && dst_date.wMinute <= 59);
                assert_ne!(dst_bias, 0);
            }

            let dyn_id = GetDynamicTimeZoneInformation(p);
            assert_eq!(dyn_id, id);
            // TimeZoneKeyName at offset 172 should match StandardName.
            let mut key_units = Vec::new();
            for i in 0..32 {
                let c = std::ptr::read_unaligned(p.add(172 + i * 2) as *const u16);
                if c == 0 {
                    break;
                }
                key_units.push(c);
            }
            assert_eq!(String::from_utf16_lossy(&key_units), std_name);
            assert_eq!(*p.add(428), 0); // DynamicDaylightTimeDisabled == FALSE

            // Null pointer check.
            assert_eq!(GetTimeZoneInformation(std::ptr::null_mut()), TIME_ZONE_ID_INVALID);
            assert_eq!(GetDynamicTimeZoneInformation(std::ptr::null_mut()), TIME_ZONE_ID_INVALID);

            // Deterministic timezone probes across Northern, Southern, European, and non-DST zones.
            let jan_2026 = days_from_civil(2026, 1, 15) * 86_400 + 12 * 3600;
            let jul_2026 = days_from_civil(2026, 7, 15) * 86_400 + 12 * 3600;
            let mut buf = [0u8; 172];

            {
                let _g = TzGuard::set("America/New_York");
                assert_eq!(fill_tzi_at(buf.as_mut_ptr(), jan_2026), TIME_ZONE_ID_STANDARD);
                let (bias, sn, sd, sb, dn, dd, db) = read_tzi_fields(buf.as_ptr());
                assert_eq!((bias, sb, db), (300, 0, -60));
                assert_eq!((sn.as_str(), dn.as_str()), ("EST", "EDT"));
                // 2nd Sunday of March at 02:00 -> DST; 1st Sunday of November at 02:00 -> Standard.
                assert_eq!(st_tuple(dd), (0, 3, 0, 2, 2, 0, 0, 0));
                assert_eq!(st_tuple(sd), (0, 11, 0, 1, 2, 0, 0, 0));

                assert_eq!(fill_tzi_at(buf.as_mut_ptr(), jul_2026), TIME_ZONE_ID_DAYLIGHT);
            }

            {
                let _g = TzGuard::set("Europe/Berlin");
                assert_eq!(fill_tzi_at(buf.as_mut_ptr(), jan_2026), TIME_ZONE_ID_STANDARD);
                let (bias, sn, sd, sb, dn, dd, db) = read_tzi_fields(buf.as_ptr());
                assert_eq!((bias, sb, db), (-60, 0, -60));
                assert_eq!((sn.as_str(), dn.as_str()), ("CET", "CEST"));
                // Last Sunday of March at 02:00 -> DST; last Sunday of October at 03:00 -> Standard.
                assert_eq!(st_tuple(dd), (0, 3, 0, 5, 2, 0, 0, 0));
                assert_eq!(st_tuple(sd), (0, 10, 0, 5, 3, 0, 0, 0));

                assert_eq!(fill_tzi_at(buf.as_mut_ptr(), jul_2026), TIME_ZONE_ID_DAYLIGHT);
            }

            {
                let _g = TzGuard::set("Australia/Sydney");
                // Southern hemisphere: January is DST, July is Standard.
                assert_eq!(fill_tzi_at(buf.as_mut_ptr(), jan_2026), TIME_ZONE_ID_DAYLIGHT);
                let (bias, sn, sd, sb, dn, dd, db) = read_tzi_fields(buf.as_ptr());
                assert_eq!((bias, sb, db), (-600, 0, -60));
                assert_eq!((sn.as_str(), dn.as_str()), ("AEST", "AEDT"));
                // 1st Sunday of April at 03:00 -> Standard; 1st Sunday of October at 02:00 -> DST.
                assert_eq!(st_tuple(sd), (0, 4, 0, 1, 3, 0, 0, 0));
                assert_eq!(st_tuple(dd), (0, 10, 0, 1, 2, 0, 0, 0));

                assert_eq!(fill_tzi_at(buf.as_mut_ptr(), jul_2026), TIME_ZONE_ID_STANDARD);
            }

            {
                let _g = TzGuard::set("UTC");
                assert_eq!(fill_tzi_at(buf.as_mut_ptr(), jan_2026), TIME_ZONE_ID_UNKNOWN);
                let (bias, sn, sd, sb, dn, dd, db) = read_tzi_fields(buf.as_ptr());
                assert_eq!((bias, sb, db), (0, 0, 0));
                assert_eq!((sn.as_str(), dn.as_str()), ("UTC", "UTC"));
                assert_eq!(st_tuple(sd), (0, 0, 0, 0, 0, 0, 0, 0));
                assert_eq!(st_tuple(dd), (0, 0, 0, 0, 0, 0, 0, 0));
            }

            {
                let _g = TzGuard::set("Asia/Tokyo");
                assert_eq!(fill_tzi_at(buf.as_mut_ptr(), jul_2026), TIME_ZONE_ID_UNKNOWN);
                let (bias, sn, sd, sb, dn, dd, db) = read_tzi_fields(buf.as_ptr());
                assert_eq!((bias, sb, db), (-540, 0, 0));
                assert_eq!((sn.as_str(), dn.as_str()), ("JST", "JST"));
                assert_eq!(st_tuple(sd), (0, 0, 0, 0, 0, 0, 0, 0));
                assert_eq!(st_tuple(dd), (0, 0, 0, 0, 0, 0, 0, 0));
            }
        }
    }

    #[test]
    fn thread_times_use_the_threads_own_creation_timestamp_and_allow_optional_outputs() {
        unsafe {
            let thread = crate::handles::CURRENT_THREAD;
            let obj = crate::thread::ensure_current_thread_object();
            let mut bytes = [0xceu8; 10];
            let created = bytes.as_mut_ptr().add(1).cast::<FILETIME>();
            let null = std::ptr::null_mut();
            assert_eq!(GetThreadTimes(thread, created, null, null, null), TRUE);
            assert_eq!(created.read_unaligned().to_u64(), obj.creation_time.load(Ordering::Relaxed));
            assert_eq!((bytes[0], bytes[9]), (0xce, 0xce));
            assert_eq!(QueryThreadCycleTime(thread, std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(QueryThreadCycleTime(thread, created.cast()), TRUE);
            assert_eq!((bytes[0], bytes[9]), (0xce, 0xce));
        }
    }

    #[test]
    fn thread_times_and_cycle_time_work_for_self_and_other_thread() {
        unsafe {
            let mut c = FILETIME::default();
            let mut e = FILETIME::default();
            let mut k = FILETIME::default();
            let mut u = FILETIME::default();
            assert_eq!(GetThreadTimes(crate::handles::CURRENT_THREAD, &mut c, &mut e, &mut k, &mut u), TRUE);
            let mut cyc = 0u64;
            assert_eq!(QueryThreadCycleTime(crate::handles::CURRENT_THREAD, &mut cyc), TRUE);

            // Invalid handle fails cleanly with ERROR_INVALID_HANDLE.
            assert_eq!(GetThreadTimes(0xDEAD_BEEF as HANDLE, &mut c, &mut e, &mut k, &mut u), FALSE);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_INVALID_HANDLE);
            assert_eq!(QueryThreadCycleTime(0xDEAD_BEEF as HANDLE, &mut cyc), FALSE);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn filetime_to_dos_datetime_valid_rounding_and_bounds() {
        unsafe {
            // 2024-02-29 13:14:16 -> exact 2-second boundary
            let st_even = SYSTEMTIME { wYear: 2024, wMonth: 2, wDayOfWeek: 0, wDay: 29, wHour: 13, wMinute: 14, wSecond: 16, wMilliseconds: 0 };
            let ft_even = FILETIME::from_u64(systemtime_to_filetime(&st_even).unwrap());
            let mut raw = [0u8; 8];
            let dp = raw.as_mut_ptr().add(1) as *mut u16;
            let tp = raw.as_mut_ptr().add(3) as *mut u16;
            assert_eq!(FileTimeToDosDateTime(&ft_even, dp, tp), TRUE);
            let d = dp.read_unaligned();
            let t = tp.read_unaligned();
            assert_eq!(d, ((2024 - 1980) << 9) | (2 << 5) | 29);
            assert_eq!(t, (13 << 11) | (14 << 5) | 8);

            // Odd second rounds up to next 2-second interval (13:14:15 -> 13:14:16).
            let st_odd = SYSTEMTIME { wSecond: 15, ..st_even };
            let ft_odd = FILETIME::from_u64(systemtime_to_filetime(&st_odd).unwrap());
            let mut d2 = 0u16;
            let mut t2 = 0u16;
            assert_eq!(FileTimeToDosDateTime(&ft_odd, &mut d2, &mut t2), TRUE);
            assert_eq!((d2, t2), (d, t));

            // Pre-1980 date fails with ERROR_INVALID_PARAMETER.
            let ft_1970 = FILETIME::from_u64(EPOCH_DIFF_100NS);
            assert_eq!(FileTimeToDosDateTime(&ft_1970, &mut d2, &mut t2), FALSE);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_INVALID_PARAMETER);

            // Null pointers fail with ERROR_INVALID_PARAMETER.
            assert_eq!(FileTimeToDosDateTime(std::ptr::null(), &mut d2, &mut t2), FALSE);
            assert_eq!(crate::teb::last_error(), crate::types::err::ERROR_INVALID_PARAMETER);
        }
    }
}
