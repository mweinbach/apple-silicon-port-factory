//! PDH query ownership, counter samples and result formats.
//! Adapted from Wine 12.0-rc2 dlls/pdh/pdh_main.c and
//! include/{pdh.h,pdhmsg.h,winperf.h}. Copyright 2007 Andrey Turkin and
//! Hans Leidekker. LGPL-2.1-or-later. Raw CPU values come from the real
//! tick snapshots already collected by this runtime.

use super::paths::{copy_units, Path, Unit};
use super::*;
use crate::kernel32::time::QPC_FREQUENCY;

const PDH_INVALID_DATA: i32 = 0xc000_0bc6u32 as i32;
const PDH_CALC_NEGATIVE_DENOMINATOR: i32 = 0x8000_07d6u32 as i32;
const PDH_CALC_NEGATIVE_TIMEBASE: i32 = 0x8000_07d7u32 as i32;
const PDH_CALC_NEGATIVE_VALUE: i32 = 0x8000_07d8u32 as i32;

impl CounterKind {
    pub(super) fn perf_type(self) -> u32 {
        match self {
            Self::ProcessorTotalPct(_) => 0x2151_0500, // PERF_100NSEC_TIMER_INV
            Self::SystemUptimeSec => 0x3024_0500,      // PERF_ELAPSED_TIME
            Self::MemoryAvailMBytes | Self::MemoryAvailKBytes => 0x0001_0000, // PERF_COUNTER_RAWCOUNT
            kind if kind.is_percentage() => 0x2051_0500,                      // PERF_100NSEC_TIMER
            _ => 0x0001_0100, // PERF_COUNTER_LARGE_RAWCOUNT
        }
    }

    fn time_base(self) -> i64 {
        if self == Self::SystemUptimeSec {
            1000
        } else {
            QPC_FREQUENCY
        }
    }

    pub(super) fn explanation(self) -> &'static str {
        match self {
            Self::ProcessorTotalPct(_) => {
                "Percentage of processor time spent outside the idle state."
            }
            Self::ProcessorUserPct(_) => "Percentage of processor time spent in user mode.",
            Self::ProcessorKernelPct(_) => "Percentage of processor time spent in kernel mode.",
            Self::ProcessorIdlePct(_) => "Percentage of processor time spent in the idle state.",
            Self::ProcessProcessorPct => {
                "Percentage of elapsed time used by this process across processors."
            }
            Self::ProcessWorkingSet => "Resident memory in bytes for this process.",
            Self::ProcessWorkingSetPrivate => "Internal resident memory in bytes for this process.",
            Self::ProcessPrivateBytes => "Physical footprint in bytes for this process.",
            Self::ProcessVirtualBytes => "Virtual address space in bytes for this process.",
            Self::MemoryAvailBytes => "Available physical memory in bytes.",
            Self::MemoryAvailKBytes => "Available physical memory in kilobytes.",
            Self::MemoryAvailMBytes => "Available physical memory in megabytes.",
            Self::SystemUptimeSec => "Seconds elapsed since system startup.",
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct RawSample {
    pub stamp: u64,
    pub first: i64,
    pub second: i64,
}

impl RawSample {
    // PDH_RAW_COUNTER on Win64 has the FILETIME at byte 4, four bytes
    // of padding after it and the aligned LONGLONG fields at 16 and 24.
    unsafe fn write(self, output: *mut u8) {
        std::ptr::write_bytes(output, 0, 40);
        output.add(4).cast::<u64>().write_unaligned(self.stamp);
        output.add(16).cast::<i64>().write_unaligned(self.first);
        output.add(24).cast::<i64>().write_unaligned(self.second);
        output.add(32).cast::<u32>().write_unaligned(1);
    }

    unsafe fn read(input: *const u8) -> Result<Self, i32> {
        if input.is_null() {
            return Err(PDH_INVALID_ARGUMENT);
        }
        if !matches!(input.cast::<u32>().read_unaligned(), 0 | 1) {
            return Err(PDH_INVALID_DATA);
        }
        Ok(Self {
            stamp: input.add(4).cast::<u64>().read_unaligned(),
            first: input.add(16).cast::<i64>().read_unaligned(),
            second: input.add(24).cast::<i64>().read_unaligned(),
        })
    }

    // Cumulative idle over cumulative ticks is the inverse timer input.
    // Use deltas after the first sample so Darwin's u32 per-core counters
    // can wrap without moving either Win64 raw value backwards.
    pub(super) fn processor(
        kind: CounterKind,
        stamp: u64,
        ticks: [u64; 4],
        previous: Option<Self>,
    ) -> Option<Self> {
        let [user, system, idle, nice] = ticks;
        let numerator = match kind {
            CounterKind::ProcessorTotalPct(_) | CounterKind::ProcessorIdlePct(_) => idle,
            CounterKind::ProcessorUserPct(_) => user.checked_add(nice)?,
            CounterKind::ProcessorKernelPct(_) => system,
            _ => return None,
        };
        let denominator = ticks.into_iter().try_fold(0u64, u64::checked_add)?;
        static FREQUENCY: OnceLock<i64> = OnceLock::new();
        let hz = *FREQUENCY.get_or_init(|| unsafe { libc::sysconf(libc::_SC_CLK_TCK) as i64 });
        if hz <= 0 {
            return None;
        }
        let convert = |count: u64| {
            i64::try_from(i128::from(count) * i128::from(QPC_FREQUENCY) / i128::from(hz)).ok()
        };
        Some(Self {
            stamp,
            first: previous
                .map_or(0, |p| p.first)
                .checked_add(convert(numerator)?)?,
            second: previous
                .map_or(0, |p| p.second)
                .checked_add(convert(denominator)?)?,
        })
    }
}

pub unsafe extern "win64" fn PdhGetDllVersion(output: *mut u32) -> i32 {
    if output.is_null() {
        return PDH_INVALID_ARGUMENT;
    }
    output.write_unaligned(0x0503);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhOpenQueryA(source: LPCSTR, user: usize, query: *mut usize) -> i32 {
    let source = crate::strings::from_ansi_opt(source).map(|s| crate::strings::to_wide_z(&s));
    PdhOpenQueryW(
        source.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        user,
        query,
    )
}

pub unsafe extern "win64" fn PdhAddCounterA(
    query: usize,
    path: LPCSTR,
    user: usize,
    counter: *mut usize,
) -> i32 {
    if path.is_null() || counter.is_null() {
        return PDH_INVALID_ARGUMENT;
    }
    let wide = crate::strings::to_wide_z(&crate::strings::from_ansi(path));
    PdhAddCounterW(query, wide.as_ptr(), user, counter)
}

pub unsafe extern "win64" fn PdhVbAddCounter(
    query: usize,
    path: LPCSTR,
    counter: *mut usize,
) -> i32 {
    PdhAddCounterA(query, path, 0, counter)
}

pub unsafe extern "win64" fn PdhVbOpenQuery(query: *mut usize) -> i32 {
    PdhOpenQueryW(std::ptr::null(), 0, query)
}

pub unsafe extern "win64" fn PdhVbIsGoodStatus(status_value: i32) -> u32 {
    (((status_value as u32) & 0xC000_0000) == 0) as u32
}

pub unsafe extern "win64" fn PdhRemoveCounter(id: usize) -> i32 {
    let mut guard = state().lock().unwrap();
    let Some(counter) = guard.counters.remove(&id) else {
        return PDH_INVALID_HANDLE;
    };
    if let Some(query) = guard.queries.get_mut(&counter.query) {
        query.counters.retain(|&entry| entry != id);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhSetCounterScaleFactor(id: usize, scale: i32) -> i32 {
    let mut guard = state().lock().unwrap();
    let Some(counter) = guard.counters.get_mut(&id) else {
        return PDH_INVALID_HANDLE;
    };
    if !(-7..=7).contains(&scale) {
        return PDH_INVALID_ARGUMENT;
    }
    counter.scale = scale;
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhGetCounterTimeBase(id: usize, value: *mut i64) -> i32 {
    if value.is_null() {
        return PDH_INVALID_ARGUMENT;
    }
    let guard = state().lock().unwrap();
    let Some(counter) = guard.counters.get(&id) else {
        return PDH_INVALID_HANDLE;
    };
    value.write_unaligned(counter.kind.time_base());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhCollectQueryDataWithTime(id: usize, stamp: *mut i64) -> i32 {
    if stamp.is_null() {
        return PDH_INVALID_ARGUMENT;
    }
    match collect_query(id) {
        Ok(timestamp) => {
            stamp.write_unaligned(timestamp as i64);
            ERROR_SUCCESS
        }
        Err(status) => status,
    }
}

pub unsafe extern "win64" fn PdhGetRawCounterValue(
    id: usize,
    typ: *mut u32,
    output: *mut u8,
) -> i32 {
    if output.is_null() {
        return PDH_INVALID_ARGUMENT;
    }
    let guard = state().lock().unwrap();
    let Some(counter) = guard.counters.get(&id) else {
        return PDH_INVALID_HANDLE;
    };
    let Some(raw) = counter.raw else {
        output.cast::<i32>().write_unaligned(PDH_NO_DATA);
        return PDH_NO_DATA;
    };
    raw.write(output);
    if !typ.is_null() {
        typ.write_unaligned(counter.kind.perf_type());
    }
    ERROR_SUCCESS
}

fn raw_value(kind: CounterKind, current: RawSample, prior: Option<RawSample>) -> Result<f64, i32> {
    if kind == CounterKind::SystemUptimeSec {
        let elapsed = current
            .second
            .checked_sub(current.first)
            .filter(|&n| n >= 0)
            .ok_or(PDH_CALC_NEGATIVE_VALUE)?;
        return Ok(elapsed as f64 / kind.time_base() as f64);
    }
    if !kind.is_percentage() {
        return Ok(current.first as f64);
    }
    let prior = prior.ok_or(PDH_INVALID_ARGUMENT)?;
    let first = current
        .first
        .checked_sub(prior.first)
        .filter(|&n| n >= 0)
        .ok_or(PDH_CALC_NEGATIVE_VALUE)?;
    let second = current
        .second
        .checked_sub(prior.second)
        .filter(|&n| n >= 0)
        .ok_or(PDH_CALC_NEGATIVE_DENOMINATOR)?;
    if second == 0 {
        return Err(PDH_INVALID_DATA);
    }
    let ratio = first as f64 / second as f64;
    if matches!(kind, CounterKind::ProcessorTotalPct(_)) {
        if ratio > 1.0 {
            return Err(PDH_CALC_NEGATIVE_VALUE);
        }
        Ok(100.0 * (1.0 - ratio))
    } else {
        Ok(100.0 * ratio)
    }
}

pub(super) unsafe fn write_formatted(
    counter: &CounterState,
    value: f64,
    format: u32,
    output: *mut u8,
) -> i32 {
    let (format_type, mut scaled) = match apply_pdh_format(counter.kind, value, format) {
        Ok(result) => result,
        Err(status) => return status,
    };
    if format & PDH_FMT_NOSCALE == 0 && counter.scale != 0 {
        scaled *= 10f64.powi(counter.scale);
    }
    std::ptr::write_bytes(output, 0, 16);
    let data = output.add(8);
    match format_type {
        PDH_FMT_LONG => data.cast::<i32>().write_unaligned(scaled as i32),
        PDH_FMT_DOUBLE => data.cast::<f64>().write_unaligned(scaled),
        PDH_FMT_LARGE => data.cast::<i64>().write_unaligned(scaled as i64),
        _ => return PDH_INVALID_ARGUMENT,
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhCalculateCounterFromRawValue(
    id: usize,
    format: u32,
    recent: *const u8,
    older: *const u8,
    output: *mut u8,
) -> i32 {
    if recent.is_null() || output.is_null() {
        return PDH_INVALID_ARGUMENT;
    }
    let guard = state().lock().unwrap();
    let Some(counter) = guard.counters.get(&id) else {
        return PDH_INVALID_HANDLE;
    };
    let current = match RawSample::read(recent) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let prior = if counter.kind.is_percentage() {
        match RawSample::read(older) {
            Ok(v) => Some(v),
            Err(code) => return code,
        }
    } else {
        None
    };
    if !counter.kind.is_percentage() && counter.kind != CounterKind::SystemUptimeSec {
        let fmt_type = format & PDH_FMT_TYPE_MASK;
        let mods = format & !PDH_FMT_TYPE_MASK;
        if fmt_type == PDH_FMT_LARGE
            && (mods & !PDH_FMT_SUPPORTED_MODS) == 0
            && (mods & PDH_FMT_1000) == 0
            && ((mods & PDH_FMT_NOSCALE) != 0 || counter.scale == 0)
        {
            std::ptr::write_bytes(output, 0, 16);
            output.add(8).cast::<i64>().write_unaligned(current.first);
            return ERROR_SUCCESS;
        }
    }
    match raw_value(counter.kind, current, prior) {
        Ok(value) => write_formatted(counter, value, format, output),
        Err(code) => code,
    }
}

struct RawCounterInput {
    stamp: u64,
    first: i64,
    second: i64,
    multi_count: u32,
}

impl RawCounterInput {
    unsafe fn read(input: *const u8) -> Result<Self, i32> {
        if input.is_null()
            || crate::kernel32::memory::inaccessible(input as usize, 40, false).is_some()
        {
            return Err(PDH_INVALID_ARGUMENT);
        }
        if !matches!(input.cast::<u32>().read_unaligned(), 0 | 1) {
            return Err(PDH_INVALID_DATA);
        }
        Ok(Self {
            stamp: input.add(4).cast::<u64>().read_unaligned(),
            first: input.add(16).cast::<i64>().read_unaligned(),
            second: input.add(24).cast::<i64>().read_unaligned(),
            multi_count: input.add(32).cast::<u32>().read_unaligned(),
        })
    }
}

fn checked_delta_i64(newer: i64, older: i64, neg_err: i32) -> Result<i64, i32> {
    newer.checked_sub(older).filter(|&d| d >= 0).ok_or(neg_err)
}

fn delta_time_and_base(
    cur: &RawCounterInput,
    prev: &RawCounterInput,
    tb_opt: Option<f64>,
) -> Result<(f64, f64), i32> {
    if cur.second != 0 || prev.second != 0 {
        let dt = checked_delta_i64(cur.second, prev.second, PDH_CALC_NEGATIVE_DENOMINATOR)?;
        if dt == 0 {
            return Err(PDH_INVALID_DATA);
        }
        Ok((dt as f64, tb_opt.unwrap_or(10_000_000.0)))
    } else {
        let dt = cur
            .stamp
            .checked_sub(prev.stamp)
            .ok_or(PDH_CALC_NEGATIVE_DENOMINATOR)?;
        if dt == 0 {
            return Err(PDH_INVALID_DATA);
        }
        Ok((dt as f64, 10_000_000.0))
    }
}

unsafe fn write_fmt_value(format_type: u32, value: f64, output: *mut u8) -> i32 {
    std::ptr::write_bytes(output, 0, 16);
    let data = output.add(8);
    match format_type {
        PDH_FMT_LONG => data.cast::<i32>().write_unaligned(value as i32),
        PDH_FMT_DOUBLE => data.cast::<f64>().write_unaligned(value),
        PDH_FMT_LARGE => data.cast::<i64>().write_unaligned(value as i64),
        _ => return PDH_INVALID_ARGUMENT,
    }
    ERROR_SUCCESS
}

enum ComputedValue {
    ExactInt(i64),
    Float(f64),
}

unsafe fn write_fmt_i64(format_type: u32, value: i64, output: *mut u8) -> i32 {
    std::ptr::write_bytes(output, 0, 16);
    let data = output.add(8);
    match format_type {
        PDH_FMT_LONG => data.cast::<i32>().write_unaligned(value as i32),
        PDH_FMT_DOUBLE => data.cast::<f64>().write_unaligned(value as f64),
        PDH_FMT_LARGE => data.cast::<i64>().write_unaligned(value),
        _ => return PDH_INVALID_ARGUMENT,
    }
    ERROR_SUCCESS
}

/// Computes a formatted `PDH_FMT_COUNTERVALUE` directly from a `winperf.h` counter
/// type and one or two `PDH_RAW_COUNTER` samples (Microsoft Learn `PdhFormatFromRawValue`).
pub unsafe extern "win64" fn PdhFormatFromRawValue(
    counter_type: u32,
    format: u32,
    time_base: *const i64,
    raw1: *const u8,
    raw2: *const u8,
    output: *mut u8,
) -> i32 {
    if !sources::out(output as usize, 16) {
        return PDH_INVALID_ARGUMENT;
    }
    let fmt_type = format & PDH_FMT_TYPE_MASK;
    let mods = format & !PDH_FMT_TYPE_MASK;
    if !matches!(fmt_type, PDH_FMT_LONG | PDH_FMT_DOUBLE | PDH_FMT_LARGE)
        || (mods & !PDH_FMT_SUPPORTED_MODS) != 0
    {
        return PDH_INVALID_ARGUMENT;
    }
    let current = match RawCounterInput::read(raw1) {
        Ok(v) => v,
        Err(code) => {
            if code == PDH_INVALID_DATA {
                output.cast::<u32>().write_unaligned(code as u32);
            }
            return code;
        }
    };
    let need_prev = || RawCounterInput::read(raw2);
    let need_time_base = || -> Result<f64, i32> {
        if time_base.is_null()
            || crate::kernel32::memory::inaccessible(time_base as usize, 8, false).is_some()
        {
            return Err(PDH_INVALID_ARGUMENT);
        }
        let tb = time_base.read_unaligned();
        if tb <= 0 {
            return Err(PDH_CALC_NEGATIVE_TIMEBASE);
        }
        Ok(tb as f64)
    };
    let computed: Result<ComputedValue, i32> = match counter_type {
        // Base types and variable-length text counters cannot be formatted as numeric values.
        0x4003_0401 | 0x4003_0402 | 0x4003_0403 | 0x4003_0500 | 0x4203_0500 | 0x0000_0B00 => {
            Err(PDH_INVALID_ARGUMENT)
        }
        // PERF_COUNTER_RAWCOUNT[_HEX] / PERF_COUNTER_LARGE_RAWCOUNT[_HEX]
        0x0000_0000 | 0x0000_0100 | 0x0001_0000 | 0x0001_0100 => {
            Ok(ComputedValue::ExactInt(current.first))
        }
        // PERF_COUNTER_NODATA
        0x4000_0200 => Ok(ComputedValue::ExactInt(0)),
        // PERF_RAW_FRACTION / PERF_LARGE_RAW_FRACTION
        0x2002_0400 | 0x2002_0500 => {
            if current.first < 0 {
                Err(PDH_CALC_NEGATIVE_VALUE)
            } else if current.second < 0 {
                Err(PDH_CALC_NEGATIVE_DENOMINATOR)
            } else if current.second == 0 {
                Ok(ComputedValue::Float(0.0))
            } else {
                Ok(ComputedValue::Float(
                    100.0 * (current.first as f64) / (current.second as f64),
                ))
            }
        }
        // PERF_ELAPSED_TIME
        0x3024_0500 => (|| {
            let tb = need_time_base()?;
            let elapsed =
                checked_delta_i64(current.second, current.first, PDH_CALC_NEGATIVE_VALUE)?;
            Ok(ComputedValue::Float(elapsed as f64 / tb))
        })(),
        // PERF_COUNTER_DELTA / PERF_COUNTER_LARGE_DELTA
        0x0040_0400 | 0x0040_0500 => (|| {
            let prev = need_prev()?;
            let delta = checked_delta_i64(current.first, prev.first, PDH_CALC_NEGATIVE_VALUE)?;
            Ok(ComputedValue::ExactInt(delta))
        })(),
        // PERF_COUNTER_COUNTER / PERF_COUNTER_BULK_COUNT: (N1 - N0) * F / (D1 - D0)
        0x1041_0400 | 0x1041_0500 => (|| {
            let prev = need_prev()?;
            let tb = if current.second != 0 || prev.second != 0 {
                Some(need_time_base()?)
            } else {
                None
            };
            let dn = checked_delta_i64(current.first, prev.first, PDH_CALC_NEGATIVE_VALUE)?;
            let (dt, freq) = delta_time_and_base(&current, &prev, tb)?;
            Ok(ComputedValue::Float((dn as f64) * freq / dt))
        })(),
        // PERF_SAMPLE_COUNTER: (N1 - N0) / (D1 - D0), not scaled by frequency.
        0x0041_0400 => (|| {
            let prev = need_prev()?;
            let dn = checked_delta_i64(current.first, prev.first, PDH_CALC_NEGATIVE_VALUE)?;
            let (dt, _) = delta_time_and_base(&current, &prev, None)?;
            Ok(ComputedValue::Float((dn as f64) / dt))
        })(),
        // PERF_COUNTER_*QUEUELEN_TYPE
        0x0045_0400 | 0x0045_0500 | 0x0055_0500 | 0x0065_0500 => (|| {
            let prev = need_prev()?;
            let dn = checked_delta_i64(current.first, prev.first, PDH_CALC_NEGATIVE_VALUE)?;
            let (dt, _) = delta_time_and_base(&current, &prev, None)?;
            Ok(ComputedValue::Float((dn as f64) / dt))
        })(),
        // PERF_*_TIMER / PERF_PRECISION_*_TIMER
        0x2041_0500
        | 0x2051_0500
        | 0x2061_0500
        | 0x2047_0500
        | 0x2057_0500
        | 0x2067_0500 => (|| {
            let prev = need_prev()?;
            let dn = checked_delta_i64(current.first, prev.first, PDH_CALC_NEGATIVE_VALUE)?;
            let (dt, _) = delta_time_and_base(&current, &prev, None)?;
            Ok(ComputedValue::Float(100.0 * (dn as f64) / dt))
        })(),
        // PERF_*_TIMER_INV
        0x2141_0500 | 0x2151_0500 => (|| {
            let prev = need_prev()?;
            let dn = checked_delta_i64(current.first, prev.first, PDH_CALC_NEGATIVE_VALUE)?;
            let (dt, _) = delta_time_and_base(&current, &prev, None)?;
            let ratio = (dn as f64) / dt;
            if ratio > 1.0 {
                Err(PDH_CALC_NEGATIVE_VALUE)
            } else {
                Ok(ComputedValue::Float(100.0 * (1.0 - ratio)))
            }
        })(),
        // PERF_*_MULTI_TIMER
        0x2241_0500 | 0x2251_0500 => (|| {
            let prev = need_prev()?;
            if current.multi_count == 0 {
                return Err(PDH_CALC_NEGATIVE_DENOMINATOR);
            }
            let dn = checked_delta_i64(current.first, prev.first, PDH_CALC_NEGATIVE_VALUE)?;
            let (dt, _) = delta_time_and_base(&current, &prev, None)?;
            Ok(ComputedValue::Float(
                100.0 * (dn as f64) / dt / (current.multi_count as f64),
            ))
        })(),
        // PERF_*_MULTI_TIMER_INV: 100 * (MultiCount - dN/dT), valid up to 100 * MultiCount.
        0x2341_0500 | 0x2351_0500 => (|| {
            let prev = need_prev()?;
            if current.multi_count == 0 {
                return Err(PDH_CALC_NEGATIVE_DENOMINATOR);
            }
            let dn = checked_delta_i64(current.first, prev.first, PDH_CALC_NEGATIVE_VALUE)?;
            let (dt, _) = delta_time_and_base(&current, &prev, None)?;
            let value = 100.0 * ((current.multi_count as f64) - (dn as f64) / dt);
            if value < 0.0 {
                Err(PDH_CALC_NEGATIVE_VALUE)
            } else {
                Ok(ComputedValue::Float(value))
            }
        })(),
        // PERF_SAMPLE_FRACTION
        0x20C2_0400 => (|| {
            let prev = need_prev()?;
            let dn = checked_delta_i64(current.first, prev.first, PDH_CALC_NEGATIVE_VALUE)?;
            let db = checked_delta_i64(current.second, prev.second, PDH_CALC_NEGATIVE_DENOMINATOR)?;
            if db == 0 {
                Err(PDH_INVALID_DATA)
            } else {
                Ok(ComputedValue::Float(100.0 * (dn as f64) / (db as f64)))
            }
        })(),
        // PERF_AVERAGE_TIMER
        0x3002_0400 => (|| {
            let prev = need_prev()?;
            let tb = need_time_base()?;
            let dn = checked_delta_i64(current.first, prev.first, PDH_CALC_NEGATIVE_VALUE)?;
            let db = checked_delta_i64(current.second, prev.second, PDH_CALC_NEGATIVE_DENOMINATOR)?;
            if db == 0 {
                Ok(ComputedValue::Float(0.0))
            } else {
                Ok(ComputedValue::Float(((dn as f64) / tb) / (db as f64)))
            }
        })(),
        // PERF_AVERAGE_BULK
        0x4002_0500 => (|| {
            let prev = need_prev()?;
            let dn = checked_delta_i64(current.first, prev.first, PDH_CALC_NEGATIVE_VALUE)?;
            let db = checked_delta_i64(current.second, prev.second, PDH_CALC_NEGATIVE_DENOMINATOR)?;
            if db == 0 {
                Ok(ComputedValue::Float(0.0))
            } else {
                Ok(ComputedValue::Float((dn as f64) / (db as f64)))
            }
        })(),
        _ => Err(PDH_NOT_IMPLEMENTED),
    };
    let computed = match computed {
        Ok(v) => v,
        Err(code) => {
            if matches!(
                code,
                PDH_INVALID_DATA
                    | PDH_CALC_NEGATIVE_VALUE
                    | PDH_CALC_NEGATIVE_DENOMINATOR
                    | PDH_CALC_NEGATIVE_TIMEBASE
            ) {
                output.cast::<u32>().write_unaligned(code as u32);
            }
            return code;
        }
    };
    match computed {
        ComputedValue::ExactInt(n) => {
            if (mods & PDH_FMT_1000) != 0 {
                if let Some(scaled) = n.checked_mul(1000) {
                    write_fmt_i64(fmt_type, scaled, output)
                } else {
                    write_fmt_value(fmt_type, (n as f64) * 1000.0, output)
                }
            } else {
                write_fmt_i64(fmt_type, n, output)
            }
        }
        ComputedValue::Float(mut value) => {
            let is_pct = (counter_type & 0xF000_0000) == 0x2000_0000;
            let is_multi = (counter_type & 0x0200_0000) != 0;
            if is_pct && !is_multi && (mods & PDH_FMT_NOCAP100) == 0 {
                value = value.clamp(0.0, 100.0);
            }
            if (mods & PDH_FMT_1000) != 0 {
                value *= 1000.0;
            }
            write_fmt_value(fmt_type, value, output)
        }
    }
}

/// Computes min, max, and mean over a circular array of `PDH_RAW_COUNTER` samples
/// into a Win64 `PDH_STATISTICS` (56 bytes: `dwFormat` @ 0, `count` @ 4,
/// `min` @ 8, `max` @ 24, `mean` @ 40).
pub unsafe extern "win64" fn PdhComputeCounterStatistics(
    id: usize,
    format: u32,
    first_entry: u32,
    num_entries: u32,
    raw_array: *const u8,
    output: *mut u8,
) -> i32 {
    if raw_array.is_null()
        || !sources::out(output as usize, 56)
        || num_entries == 0
        || first_entry >= num_entries
    {
        return PDH_INVALID_ARGUMENT;
    }
    let Some(array_bytes) = (num_entries as usize).checked_mul(40) else {
        return PDH_INVALID_ARGUMENT;
    };
    if crate::kernel32::memory::inaccessible(raw_array as usize, array_bytes, false).is_some() {
        return PDH_INVALID_ARGUMENT;
    }
    let fmt_type = format & PDH_FMT_TYPE_MASK;
    let mods = format & !PDH_FMT_TYPE_MASK;
    if !matches!(fmt_type, PDH_FMT_LONG | PDH_FMT_DOUBLE | PDH_FMT_LARGE)
        || (mods & !PDH_FMT_SUPPORTED_MODS) != 0
    {
        return PDH_INVALID_ARGUMENT;
    }
    let guard = state().lock().unwrap();
    let Some(counter) = guard.counters.get(&id) else {
        return PDH_INVALID_HANDLE;
    };
    let n = num_entries as usize;
    let start = first_entry as usize;
    let mut values: Vec<f64> = Vec::new();
    let mut saw_invalid = false;
    let scale_sample = |raw_val: f64| -> Option<f64> {
        let (_, mut scaled) = apply_pdh_format(counter.kind, raw_val, format).ok()?;
        if format & PDH_FMT_NOSCALE == 0 && counter.scale != 0 {
            scaled *= 10f64.powi(counter.scale);
        }
        scaled.is_finite().then_some(scaled)
    };
    if counter.kind.is_percentage() {
        for k in 0..n.saturating_sub(1) {
            let older_ptr = raw_array.add(((start + k) % n) * 40);
            let newer_ptr = raw_array.add(((start + k + 1) % n) * 40);
            match (RawSample::read(older_ptr), RawSample::read(newer_ptr)) {
                (Ok(older), Ok(newer)) => {
                    if let Ok(v) = raw_value(counter.kind, newer, Some(older)) {
                        if let Some(s) = scale_sample(v) {
                            values.push(s);
                        }
                    } else {
                        saw_invalid = true;
                    }
                }
                _ => saw_invalid = true,
            }
        }
    } else {
        for k in 0..n {
            let cur_ptr = raw_array.add(((start + k) % n) * 40);
            match RawSample::read(cur_ptr) {
                Ok(cur) => {
                    if let Ok(v) = raw_value(counter.kind, cur, None) {
                        if let Some(s) = scale_sample(v) {
                            values.push(s);
                        }
                    } else {
                        saw_invalid = true;
                    }
                }
                Err(_) => saw_invalid = true,
            }
        }
    }
    std::ptr::write_bytes(output, 0, 56);
    output.cast::<u32>().write_unaligned(format);
    if values.is_empty() {
        let code = if saw_invalid {
            PDH_INVALID_DATA
        } else {
            PDH_NO_DATA
        };
        output.add(8).cast::<u32>().write_unaligned(code as u32);
        output.add(24).cast::<u32>().write_unaligned(code as u32);
        output.add(40).cast::<u32>().write_unaligned(code as u32);
        return code;
    }
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    let mut sum = 0.0f64;
    for &v in &values {
        if v < min_v {
            min_v = v;
        }
        if v > max_v {
            max_v = v;
        }
        sum += v;
    }
    let mean_v = sum / (values.len() as f64);
    output.add(4).cast::<u32>().write_unaligned(values.len() as u32);
    let _ = write_fmt_value(fmt_type, min_v, output.add(8));
    let _ = write_fmt_value(fmt_type, max_v, output.add(24));
    let _ = write_fmt_value(fmt_type, mean_v, output.add(40));
    ERROR_SUCCESS
}

// Supported provider paths each select one concrete instance. Wildcards are
// rejected at add time, so neither array API invents a list of instances.
unsafe fn counter_array<T: Unit>(
    id: usize,
    format: Option<u32>,
    bytes: *mut u32,
    count: *mut u32,
    buffer: *mut u8,
) -> i32 {
    if id == 0 || bytes.is_null() || count.is_null() {
        return PDH_INVALID_ARGUMENT;
    }
    let guard = state().lock().unwrap();
    let Some(counter) = guard.counters.get(&id) else {
        return PDH_INVALID_HANDLE;
    };
    let Some(path) = Path::parse(&counter.path) else {
        return PDH_INVALID_ARGUMENT;
    };
    let name = T::terminated(path.instance());
    let prefix = if format.is_some() { 24 } else { 48 };
    let needed = prefix + std::mem::size_of_val(name.as_slice());
    let capacity = bytes.read_unaligned() as usize;
    bytes.write_unaligned(needed as u32);
    count.write_unaligned(1);
    if buffer.is_null() || capacity < needed {
        return PDH_MORE_DATA;
    }
    if let Some(format) = format {
        let Some(value) = counter.last_value else {
            return PDH_NO_DATA;
        };
        let status = write_formatted(counter, value, format, buffer.add(8));
        if status != ERROR_SUCCESS {
            return status;
        }
    } else {
        let Some(sample) = counter.raw else {
            return PDH_NO_DATA;
        };
        sample.write(buffer.add(8));
    }
    let ptr = buffer.add(prefix);
    buffer.cast::<*mut u8>().write_unaligned(ptr);
    copy_units(&name, ptr);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhGetFormattedCounterArrayA(
    id: usize,
    format: u32,
    bytes: *mut u32,
    count: *mut u32,
    buffer: *mut u8,
) -> i32 {
    counter_array::<u8>(id, Some(format), bytes, count, buffer)
}

pub unsafe extern "win64" fn PdhGetFormattedCounterArrayW(
    id: usize,
    format: u32,
    bytes: *mut u32,
    count: *mut u32,
    buffer: *mut u8,
) -> i32 {
    counter_array::<u16>(id, Some(format), bytes, count, buffer)
}

pub unsafe extern "win64" fn PdhGetRawCounterArrayA(
    id: usize,
    bytes: *mut u32,
    count: *mut u32,
    buffer: *mut u8,
) -> i32 {
    counter_array::<u8>(id, None, bytes, count, buffer)
}

pub unsafe extern "win64" fn PdhGetRawCounterArrayW(
    id: usize,
    bytes: *mut u32,
    count: *mut u32,
    buffer: *mut u8,
) -> i32 {
    counter_array::<u16>(id, None, bytes, count, buffer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn user_data_scale_timestamp_and_counter_removal_are_shared_across_encodings() {
        unsafe {
            let mut query = 0;
            let mut counter = 0;
            let mut stamp = [0xccu8; 10];
            let when = stamp.as_mut_ptr().add(1).cast::<i64>();
            assert_eq!(
                PdhOpenQueryA(null(), 0x1_0000_4321, &mut query),
                ERROR_SUCCESS
            );
            assert_eq!(PdhCollectQueryData(query), PDH_NO_DATA);
            assert_eq!(PdhCollectQueryDataWithTime(query, when), PDH_NO_DATA);
            assert_eq!(stamp, [0xcc; 10]);
            let name = c"\\System\\System Up Time";
            assert_eq!(
                PdhAddEnglishCounterA(query, name.as_ptr().cast(), 0x2_0000_5678, &mut counter),
                ERROR_SUCCESS
            );
            assert_eq!(PdhSetCounterScaleFactor(counter, 8), PDH_INVALID_ARGUMENT);
            assert_eq!(PdhSetCounterScaleFactor(counter, -8), PDH_INVALID_ARGUMENT);
            assert_eq!(PdhSetCounterScaleFactor(counter, 2), ERROR_SUCCESS);
            assert_eq!(PdhCollectQueryDataWithTime(query, when), ERROR_SUCCESS);
            assert_eq!((stamp[0], stamp[9]), (0xcc, 0xcc));
            let mut raw = [0xccu8; 42];
            let snapshot = raw.as_mut_ptr().add(1);
            let mut typ = 0;
            assert_eq!(
                PdhGetRawCounterValue(counter, &mut typ, snapshot),
                ERROR_SUCCESS
            );
            assert_eq!(typ, 0x3024_0500);
            assert_eq!(
                snapshot.add(4).cast::<i64>().read_unaligned(),
                when.read_unaligned()
            );
            assert_eq!((raw[0], raw[41]), (0xcc, 0xcc));
            let mut base = 0;
            assert_eq!(PdhGetCounterTimeBase(counter, &mut base), ERROR_SUCCESS);
            assert_eq!(base, 1000);
            let mut formatted = [0xccu8; 18];
            let result = formatted.as_mut_ptr().add(1);
            assert_eq!(
                PdhCalculateCounterFromRawValue(
                    counter,
                    PDH_FMT_DOUBLE | PDH_FMT_NOSCALE,
                    snapshot,
                    null(),
                    result
                ),
                ERROR_SUCCESS
            );
            let seconds = result.add(8).cast::<f64>().read_unaligned();
            assert_eq!(
                seconds,
                snapshot.add(24).cast::<i64>().read_unaligned() as f64 / 1000.0
            );
            assert_eq!(
                PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, &mut typ, result),
                ERROR_SUCCESS
            );
            assert_eq!(
                result.add(8).cast::<f64>().read_unaligned(),
                seconds * 100.0
            );
            assert_eq!((formatted[0], formatted[17]), (0xcc, 0xcc));

            let mut size = 0;
            assert_eq!(
                PdhGetCounterInfoW(counter, 1, &mut size, null_mut()),
                PDH_MORE_DATA
            );
            let mut info = vec![0xccu8; size as usize + 2];
            let ptr = info.as_mut_ptr().add(1);
            assert_eq!(
                PdhGetCounterInfoW(counter, 1, &mut size, ptr),
                ERROR_SUCCESS
            );
            assert_eq!(ptr.cast::<u32>().read_unaligned(), size);
            assert_eq!(ptr.add(16).cast::<i32>().read_unaligned(), 2);
            assert_eq!(ptr.add(24).cast::<usize>().read_unaligned(), 0x2_0000_5678);
            assert_eq!(ptr.add(32).cast::<usize>().read_unaligned(), 0x1_0000_4321);
            assert_eq!(
                crate::strings::from_wide(ptr.add(40).cast::<LPCWSTR>().read_unaligned()),
                r"\System\System Up Time"
            );
            assert_eq!(
                crate::strings::from_wide(ptr.add(88).cast::<LPCWSTR>().read_unaligned()),
                "System Up Time"
            );
            assert!(!ptr.add(96).cast::<LPCWSTR>().read_unaligned().is_null());
            assert_eq!((info[0], *info.last().unwrap()), (0xcc, 0xcc));

            let mut items = 0;
            size = 0;
            assert_eq!(
                PdhGetFormattedCounterArrayW(
                    counter,
                    PDH_FMT_DOUBLE,
                    &mut size,
                    &mut items,
                    null_mut()
                ),
                PDH_MORE_DATA
            );
            assert_eq!((size, items), (26, 1));
            let mut item = [0xccu8; 28];
            let item_ptr = item.as_mut_ptr().add(1);
            assert_eq!(
                PdhGetFormattedCounterArrayW(
                    counter,
                    PDH_FMT_DOUBLE,
                    &mut size,
                    &mut items,
                    item_ptr
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                item_ptr.cast::<*mut u8>().read_unaligned(),
                item_ptr.add(24)
            );
            assert_eq!(
                item_ptr.add(16).cast::<f64>().read_unaligned(),
                seconds * 100.0
            );
            assert_eq!((item[0], item[27]), (0xcc, 0xcc));
            assert_eq!(PdhRemoveCounter(counter), ERROR_SUCCESS);
            assert_eq!(PdhRemoveCounter(counter), PDH_INVALID_HANDLE);
            assert_eq!(PdhCollectQueryDataWithTime(query, when), PDH_NO_DATA);
            assert_eq!(PdhCloseQuery(query), ERROR_SUCCESS);
            assert_eq!(
                PdhGetRawCounterValue(counter, null_mut(), snapshot),
                PDH_INVALID_HANDLE
            );
        }
    }

    #[test]
    fn inverse_timer_uses_the_older_second_argument_and_rejects_invalid_intervals() {
        unsafe {
            let mut query = 0;
            let mut counter = 0;
            assert_eq!(PdhOpenQueryA(null(), 0, &mut query), ERROR_SUCCESS);
            assert_eq!(
                PdhAddCounterA(
                    query,
                    c"\\Processor(_Total)\\% Processor Time".as_ptr().cast(),
                    0,
                    &mut counter
                ),
                ERROR_SUCCESS
            );
            let mut old = [0u8; 40];
            let mut new = [0u8; 40];
            RawSample {
                stamp: 1,
                first: 10,
                second: 30,
            }
            .write(old.as_mut_ptr());
            RawSample {
                stamp: 2,
                first: 20,
                second: 70,
            }
            .write(new.as_mut_ptr());
            let mut result = [0u8; 16];
            let output = result.as_mut_ptr();
            let compute = |new, old| {
                PdhCalculateCounterFromRawValue(counter, PDH_FMT_DOUBLE, new, old, output)
            };
            assert_eq!(compute(new.as_ptr(), old.as_ptr()), ERROR_SUCCESS);
            assert_eq!(output.add(8).cast::<f64>().read_unaligned(), 75.0);
            assert_eq!(compute(new.as_ptr(), null()), PDH_INVALID_ARGUMENT);
            assert_eq!(compute(new.as_ptr(), new.as_ptr()), PDH_INVALID_DATA);
            assert_eq!(compute(old.as_ptr(), new.as_ptr()), PDH_CALC_NEGATIVE_VALUE);
            old[0] = 2;
            assert_eq!(compute(new.as_ptr(), old.as_ptr()), PDH_INVALID_DATA);
            assert_eq!(PdhCloseQuery(query), ERROR_SUCCESS);
        }
    }

    #[test]
    fn format_from_raw_value_and_statistics_handle_circular_buffers_and_vb_helpers() {
        unsafe {
            assert_eq!(PdhVbIsGoodStatus(ERROR_SUCCESS), 1);
            assert_eq!(PdhVbIsGoodStatus(1), 1);
            assert_eq!(PdhVbIsGoodStatus(PDH_NO_DATA), 0);
            assert_eq!(PdhVbIsGoodStatus(PDH_INVALID_HANDLE), 0);

            let mut raw0 = [0u8; 40];
            let mut raw1 = [0u8; 40];
            RawSample { stamp: 100, first: 100, second: 1000 }.write(raw0.as_mut_ptr());
            RawSample { stamp: 200, first: 250, second: 3000 }.write(raw1.as_mut_ptr());
            let mut out = [0xccu8; 18];
            let ptr = out.as_mut_ptr().add(1);
            let tb: i64 = 1000;
            // PERF_COUNTER_COUNTER: (250 - 100) * 1000 / (3000 - 1000) = 75.0 / sec
            assert_eq!(
                PdhFormatFromRawValue(0x1041_0400, PDH_FMT_DOUBLE, &tb, raw1.as_ptr(), raw0.as_ptr(), ptr),
                ERROR_SUCCESS
            );
            assert!((ptr.add(8).cast::<f64>().read_unaligned() - 75.0).abs() < 1e-6);
            assert_eq!((out[0], out[17]), (0xcc, 0xcc));
            // PERF_COUNTER_RAWCOUNT: single sample ignores raw2
            assert_eq!(
                PdhFormatFromRawValue(0x0001_0000, PDH_FMT_LARGE, null(), raw1.as_ptr(), null(), ptr),
                ERROR_SUCCESS
            );
            assert_eq!(ptr.add(8).cast::<i64>().read_unaligned(), 250);
            // PERF_SAMPLE_COUNTER: (N1 - N0) / (D1 - D0), NOT multiplied by time_base.
            let mut sc0 = [0u8; 40];
            let mut sc1 = [0u8; 40];
            RawSample { stamp: 100, first: 100, second: 1000 }.write(sc0.as_mut_ptr());
            RawSample { stamp: 200, first: 250, second: 1050 }.write(sc1.as_mut_ptr());
            assert_eq!(
                PdhFormatFromRawValue(0x0041_0400, PDH_FMT_DOUBLE, &tb, sc1.as_ptr(), sc0.as_ptr(), ptr),
                ERROR_SUCCESS
            );
            assert!((ptr.add(8).cast::<f64>().read_unaligned() - 3.0).abs() < 1e-6);
            assert_eq!(
                PdhFormatFromRawValue(0x0041_0400, PDH_FMT_DOUBLE, null(), sc1.as_ptr(), sc0.as_ptr(), ptr),
                ERROR_SUCCESS
            );
            assert!((ptr.add(8).cast::<f64>().read_unaligned() - 3.0).abs() < 1e-6);

            // 64-bit exact precision beyond 2^53 for LARGE_RAWCOUNT and LARGE_DELTA under PDH_FMT_LARGE.
            let big0: i64 = (1i64 << 53) + 123;
            let big1: i64 = (1i64 << 54) + 987_654_321_017;
            let mut b0 = [0u8; 40];
            let mut b1 = [0u8; 40];
            RawSample { stamp: 10, first: big0, second: 0 }.write(b0.as_mut_ptr());
            RawSample { stamp: 20, first: big1, second: 0 }.write(b1.as_mut_ptr());
            assert_eq!(
                PdhFormatFromRawValue(0x0001_0100, PDH_FMT_LARGE, null(), b1.as_ptr(), null(), ptr),
                ERROR_SUCCESS
            );
            assert_eq!(ptr.add(8).cast::<i64>().read_unaligned(), big1);
            assert_eq!(
                PdhFormatFromRawValue(0x0000_0100, PDH_FMT_LARGE, null(), b1.as_ptr(), null(), ptr),
                ERROR_SUCCESS
            );
            assert_eq!(ptr.add(8).cast::<i64>().read_unaligned(), big1);
            assert_eq!(
                PdhFormatFromRawValue(0x0040_0500, PDH_FMT_LARGE, null(), b1.as_ptr(), b0.as_ptr(), ptr),
                ERROR_SUCCESS
            );
            assert_eq!(ptr.add(8).cast::<i64>().read_unaligned(), big1 - big0);

            // PERF_100NSEC_MULTI_TIMER_INV: 100 * (multi_count - dn/dt) must NOT be clamped to 100.0.
            let mut mt0 = [0u8; 40];
            let mut mt1 = [0u8; 40];
            RawSample { stamp: 1000, first: 0, second: 1000 }.write(mt0.as_mut_ptr());
            RawSample { stamp: 1100, first: 150, second: 1100 }.write(mt1.as_mut_ptr());
            mt0.as_mut_ptr().add(32).cast::<u32>().write_unaligned(4);
            mt1.as_mut_ptr().add(32).cast::<u32>().write_unaligned(4);
            assert_eq!(
                PdhFormatFromRawValue(0x2351_0500, PDH_FMT_DOUBLE, null(), mt1.as_ptr(), mt0.as_ptr(), ptr),
                ERROR_SUCCESS
            );
            assert!((ptr.add(8).cast::<f64>().read_unaligned() - 250.0).abs() < 1e-6);

            // Base counter type is rejected honestly.
            assert_eq!(
                PdhFormatFromRawValue(0x4003_0500, PDH_FMT_DOUBLE, null(), raw1.as_ptr(), null(), ptr),
                PDH_INVALID_ARGUMENT
            );

            // PdhVbOpenQuery + circular PdhComputeCounterStatistics (unaligned output).
            let mut query = 0usize;
            let mut counter = 0usize;
            assert_eq!(PdhVbOpenQuery(&mut query), ERROR_SUCCESS);
            assert_eq!(
                PdhAddCounterA(
                    query,
                    c"\\Processor(_Total)\\% Processor Time".as_ptr().cast(),
                    0,
                    &mut counter
                ),
                ERROR_SUCCESS
            );
            // Circular buffer of 3 samples starting at index 2:
            // chronological order: [2] -> [0] -> [1]
            // Interval 1 ([2]->[0]): idle delta 25 / total delta 100 => 75% busy
            // Interval 2 ([0]->[1]): idle delta 75 / total delta 100 => 25% busy
            let mut ring = [0u8; 40 * 3];
            RawSample { stamp: 2, first: 25, second: 100 }.write(ring.as_mut_ptr());
            RawSample { stamp: 3, first: 100, second: 200 }.write(ring.as_mut_ptr().add(40));
            RawSample { stamp: 1, first: 0, second: 0 }.write(ring.as_mut_ptr().add(80));
            let mut stats = [0xccu8; 58];
            let sptr = stats.as_mut_ptr().add(1);
            assert_eq!(
                PdhComputeCounterStatistics(counter, PDH_FMT_DOUBLE, 2, 3, ring.as_ptr(), sptr),
                ERROR_SUCCESS
            );
            assert_eq!(sptr.cast::<u32>().read_unaligned(), PDH_FMT_DOUBLE);
            assert_eq!(sptr.add(4).cast::<u32>().read_unaligned(), 2);
            assert!((sptr.add(16).cast::<f64>().read_unaligned() - 25.0).abs() < 1e-6);
            assert!((sptr.add(32).cast::<f64>().read_unaligned() - 75.0).abs() < 1e-6);
            assert!((sptr.add(48).cast::<f64>().read_unaligned() - 50.0).abs() < 1e-6);
            assert_eq!((stats[0], stats[57]), (0xcc, 0xcc));
            // Single entry on a 2-sample rate counter has no intervals -> PDH_NO_DATA.
            assert_eq!(
                PdhComputeCounterStatistics(counter, PDH_FMT_DOUBLE, 0, 1, ring.as_ptr(), sptr),
                PDH_NO_DATA
            );
            assert_eq!(
                PdhComputeCounterStatistics(counter, PDH_FMT_DOUBLE, 3, 3, ring.as_ptr(), sptr),
                PDH_INVALID_ARGUMENT
            );
            assert_eq!(PdhCloseQuery(query), ERROR_SUCCESS);
        }
    }
}
