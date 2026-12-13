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
    match raw_value(counter.kind, current, prior) {
        Ok(value) => write_formatted(counter, value, format, output),
        Err(code) => code,
    }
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
}
