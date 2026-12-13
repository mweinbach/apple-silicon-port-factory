//! PDH real-time sources and read-only text logs. Log handles own snapshots,
//! while each query keeps a separate cursor independent of handle lifetime.
//! Adapted from Wine 12.0-rc2 dlls/pdh/pdh_main.c, include/pdh.h and pdhmsg.h,
//! Copyright 2007 Andrey Turkin and Hans Leidekker. LGPL-2.1-or-later.
//! See Microsoft PdhBindInputDataSource, PdhOpenQueryH and PdhCollectQueryDataEx.

use super::*;
use crate::handles::{self, Event};
use crate::kernel32::memory;
use std::sync::{Arc, Condvar};
use std::time::Duration;

pub(super) const FILE_NOT_FOUND: i32 = 0xc000_0bd1u32 as i32;
const BAD_HEADER: i32 = 0xc000_0bd0u32 as i32;
const UNKNOWN_FORMAT: i32 = 0xc000_0bd6u32 as i32;
const INVALID_SOURCE: i32 = 0xc000_0bddu32 as i32;
const OPEN_FAILED: i32 = 0xc000_0bcau32 as i32;
const NO_MORE_DATA: i32 = 0xc000_0bccu32 as i32;
const ACCESS_DENIED: i32 = 0xc000_0bdbu32 as i32;
const BAD_DATA: i32 = 0xc000_0bc6u32 as i32;
const MAX_TEXT: usize = 16 * 1024 * 1024;

pub(super) fn out(p: usize, size: usize) -> bool {
    p != 0 && memory::inaccessible(p, size, true).is_none()
}

fn bytes(name: *const u8, wide: bool) -> Result<Vec<u8>, i32> {
    if name.is_null() {
        return Err(PDH_INVALID_ARGUMENT);
    }
    if wide {
        memory::read_terminated_bytes::<2>(name as usize, 32768)
    } else {
        memory::read_terminated_bytes::<1>(name as usize, 32768)
    }
    .map_err(|_| PDH_INVALID_ARGUMENT)
}

fn decode(data: &[u8], wide: bool) -> Result<String, i32> {
    if wide && data.len() % 2 != 0 {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let units = if wide {
        data.chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect()
    } else {
        unsafe { crate::kernel32::string::mb_to_wide(0, 8, data) }
            .map_err(|_| PDH_INVALID_ARGUMENT)?
    };
    String::from_utf16(&units).map_err(|_| PDH_INVALID_ARGUMENT)
}
pub(super) fn text(name: *const u8, wide: bool) -> Result<String, i32> {
    decode(&bytes(name, wide)?, wide)
}
fn status(result: Result<(), i32>) -> i32 {
    result.err().unwrap_or(ERROR_SUCCESS)
}

fn connect(name: *const u8, wide: bool) -> i32 {
    if name.is_null() {
        return ERROR_SUCCESS;
    }
    match text(name, wide) {
        Ok(name) => {
            let machine = name.strip_prefix(r"\\").unwrap_or(&name);
            if machine.is_empty() {
                PDH_INVALID_ARGUMENT
            } else if is_local_machine(machine) {
                ERROR_SUCCESS
            } else {
                PDH_CSTATUS_NO_MACHINE
            }
        }
        Err(e) => e,
    }
}
pub unsafe extern "win64" fn PdhConnectMachineA(name: LPCSTR) -> i32 {
    connect(name, false)
}
pub unsafe extern "win64" fn PdhConnectMachineW(name: LPCWSTR) -> i32 {
    connect(name.cast(), true)
}

pub unsafe extern "win64" fn PdhSetDefaultRealTimeDataSource(source: u32) -> i32 {
    // The registry-style local counters are always selected. WBEM requires
    // an independent performance provider. Do not report a successful switch.
    match source {
        1 => ERROR_SUCCESS,
        4 => 0x8000_07dcu32 as i32,
        _ => PDH_INVALID_ARGUMENT,
    }
}
pub unsafe extern "win64" fn PdhVbGetDoubleCounterValue(counter: usize, result: *mut i32) -> f64 {
    if !result.is_null() && !out(result as usize, 4) {
        return 0.0;
    }
    let mut data = [0u8; 16];
    let code = PdhGetFormattedCounterValue(
        counter,
        PDH_FMT_DOUBLE,
        std::ptr::null_mut(),
        data.as_mut_ptr(),
    );
    if !result.is_null() {
        result.write_unaligned(code);
    }
    f64::from_le_bytes(data[8..16].try_into().unwrap())
}

pub(super) struct Timer {
    stop: Arc<(Mutex<bool>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Drop for Timer {
    fn drop(&mut self) {
        *self.stop.0.lock().unwrap() = true;
        self.stop.1.notify_all();
        // Query lock must be released before waiting for its collector.
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
    }
}

pub unsafe extern "win64" fn PdhCollectQueryDataEx(
    query: usize,
    seconds: u32,
    event: HANDLE,
) -> i32 {
    let mut store = state().lock().unwrap();
    let Some(item) = store.queries.get_mut(&query) else {
        return PDH_INVALID_HANDLE;
    };
    if item.counters.is_empty() {
        return PDH_NO_DATA;
    }
    if seconds == 0 || seconds > u32::MAX / 1000 {
        return PDH_INVALID_ARGUMENT;
    }
    let Some(target) = handles::get_as::<Event>(event) else {
        return PDH_INVALID_HANDLE;
    };
    let event = event as usize;
    let stop = Arc::new((Mutex::new(false), Condvar::new()));
    let halted = Arc::clone(&stop);
    let started = std::thread::Builder::new()
        .name("PDH sample".into())
        .spawn(move || loop {
            let (lock, wake) = &*halted;
            let (guard, _) = wake
                .wait_timeout_while(
                    lock.lock().unwrap(),
                    Duration::from_secs(seconds as u64),
                    |stopped| !*stopped,
                )
                .unwrap();
            if *guard {
                break;
            }
            drop(guard);
            if !handles::get_as::<Event>(event as HANDLE).is_some_and(|e| Arc::ptr_eq(&target, &e))
            {
                break;
            }
            let mut st = state().lock().unwrap();
            if !st
                .queries
                .get(&query)
                .and_then(|q| q.timer.as_ref())
                .is_some_and(|t| Arc::ptr_eq(&t.stop, &halted))
            {
                break;
            }
            let sampled = collect_locked(&mut st, query);
            drop(st);
            if sampled.is_err() {
                break;
            }
            target.set();
        });
    let Ok(thread) = started else {
        return 0xc000_0bbbu32 as i32;
    };
    let previous = item.timer.replace(Timer {
        stop,
        thread: Some(thread),
    });
    drop(store);
    drop(previous);
    ERROR_SUCCESS
}

struct Row {
    stamp: u64,
    values: Vec<Option<f64>>,
}
pub(super) struct Log {
    size: u64,
    kind: u32,
    names: Vec<String>,
    rows: Vec<Row>,
}
#[derive(Clone)]
pub(super) enum Source {
    Live,
    Text(Arc<Log>),
}

fn fields(line: &str, separator: char) -> Result<Vec<String>, i32> {
    let mut next = line.chars().peekable();
    let mut result = Vec::new();
    loop {
        if result.len() > 4096 {
            return Err(BAD_HEADER);
        }
        let mut value = String::new();
        if next.peek() == Some(&'"') {
            next.next();
            loop {
                match next.next() {
                    Some('"') if next.peek() == Some(&'"') => {
                        next.next();
                        value.push('"');
                    }
                    Some('"') => break,
                    Some(c) => value.push(c),
                    None => return Err(BAD_HEADER),
                }
            }
        } else {
            while next.peek().is_some_and(|c| *c != separator) {
                let c = next.next().unwrap();
                if c == '"' {
                    return Err(BAD_HEADER);
                }
                value.push(c);
            }
        }
        result.push(value);
        match next.next() {
            Some(c) if c == separator => (),
            None => return Ok(result),
            _ => return Err(BAD_HEADER),
        }
    }
}

fn timestamp(text: &str, minutes: i32) -> Option<u64> {
    let numbers = text
        .trim()
        .split(['/', ':', ' ', '.'])
        .map(|s| s.parse::<u16>().ok())
        .collect::<Option<Vec<_>>>()?;
    if !matches!(numbers.len(), 6 | 7) {
        return None;
    }
    let stamp = crate::kernel32::time::systemtime_to_filetime(&SYSTEMTIME {
        wYear: numbers[2],
        wMonth: numbers[0],
        wDay: numbers[1],
        wDayOfWeek: 0,
        wHour: numbers[3],
        wMinute: numbers[4],
        wSecond: numbers[5],
        wMilliseconds: numbers.get(6).copied().unwrap_or(0),
    })?;
    stamp.checked_add_signed(minutes as i64 * 600_000_000)
}

impl Log {
    fn read(name: &str) -> Result<Self, i32> {
        if name.is_empty() {
            return Err(PDH_INVALID_ARGUMENT);
        }
        let data = crate::advapi32::guest_log_input(name, MAX_TEXT).map_err(|code| match code {
            2 | 3 => FILE_NOT_FOUND,
            5 => ACCESS_DENIED,
            _ => OPEN_FAILED,
        })?;
        Self::parse(&data)
    }

    fn parse(data: &[u8]) -> Result<Self, i32> {
        let text = if let Some(body) = data.strip_prefix(&[0xff, 0xfe]) {
            decode(body, true).map_err(|_| UNKNOWN_FORMAT)?
        } else if let Some(body) = data.strip_prefix(&[0xef, 0xbb, 0xbf]) {
            String::from_utf8(body.to_vec()).map_err(|_| UNKNOWN_FORMAT)?
        } else {
            decode(data, false).map_err(|_| UNKNOWN_FORMAT)?
        };
        if text.contains('\0') {
            return Err(UNKNOWN_FORMAT);
        }
        let mut lines = text.lines();
        let header = lines.next().ok_or(BAD_HEADER)?;
        let first = header.trim_start_matches('"');
        let (kind, delimiter) = if first.starts_with("(PDH-CSV 4.0)") {
            (1, ',')
        } else if first.starts_with("(PDH-TSV 4.0)") {
            (2, '\t')
        } else {
            return Err(UNKNOWN_FORMAT);
        };
        let mut names = fields(header, delimiter)?;
        if names.len() < 2 {
            return Err(BAD_HEADER);
        }
        let time = names.remove(0);
        let bias = if time.len() == 13 {
            0
        } else {
            time.strip_suffix(')')
                .and_then(|s| s.rsplit_once('('))
                .and_then(|(_, n)| n.parse::<i32>().ok())
                .filter(|n| (-1440..=1440).contains(n))
                .ok_or(BAD_HEADER)?
        };
        if !names.iter().all(|s| paths::Path::parse(s).is_some()) {
            return Err(BAD_HEADER);
        }
        let mut rows: Vec<Row> = Vec::new();
        for line in lines.filter(|s| !s.is_empty()) {
            if rows.len() >= 250_000 || rows.len().saturating_mul(names.len()) >= 2_000_000 {
                return Err(BAD_DATA);
            }
            let row = fields(line, delimiter)?;
            if row.len() != names.len() + 1 {
                return Err(BAD_DATA);
            }
            let stamp = timestamp(&row[0], bias).ok_or(BAD_DATA)?;
            if rows.last().is_some_and(|r| r.stamp > stamp) {
                return Err(BAD_DATA);
            }
            let mut values = Vec::with_capacity(names.len());
            for value in &row[1..] {
                let text = value.trim();
                let sample = if text.is_empty() {
                    None
                } else {
                    Some(
                        text.parse::<f64>()
                            .ok()
                            .filter(|n| n.is_finite())
                            .ok_or(BAD_DATA)?,
                    )
                };
                values.push(sample);
            }
            rows.push(Row { stamp, values });
        }
        Ok(Self {
            size: data.len() as u64,
            kind,
            names,
            rows,
        })
    }

    fn column(&self, path: &str) -> Option<usize> {
        let mut matches = self.names.iter().enumerate().filter_map(|(i, name)| {
            let without_host = |s: &str| {
                s.strip_prefix(r"\\")
                    .and_then(|s| s.split_once('\\'))
                    .map(|(_, path)| path.to_owned())
            };
            let exact = name.eq_ignore_ascii_case(path);
            let relative = path.strip_prefix('\\').is_some_and(|tail| {
                without_host(name).is_some_and(|p| p.eq_ignore_ascii_case(tail))
            });
            (exact || relative).then_some(i)
        });
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }
}

impl Source {
    pub(super) fn live(&self) -> bool {
        matches!(self, Self::Live)
    }
    pub(super) fn column(&self, path: &str) -> Result<Option<usize>, i32> {
        match self {
            Self::Live => Ok(None),
            Self::Text(log) => log.column(path).map(Some).ok_or(PDH_CSTATUS_NO_COUNTER),
        }
    }
    pub(super) fn named(name: *const u8, wide: bool) -> Result<Self, i32> {
        if name.is_null() {
            return Ok(Self::Live);
        }
        Ok(Self::Text(Arc::new(Log::read(&text(name, wide)?)?)))
    }
    pub(super) fn lookup(handle: usize) -> Result<Self, i32> {
        if handle == 0 {
            return Ok(Self::Live);
        }
        state()
            .lock()
            .unwrap()
            .sources
            .get(&handle)
            .cloned()
            .ok_or(PDH_INVALID_HANDLE)
    }
    unsafe fn publish(self, handle: *mut usize) -> Result<(), i32> {
        if !out(handle as usize, 8) {
            return Err(PDH_INVALID_ARGUMENT);
        }
        let id = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
        state().lock().unwrap().sources.insert(id, self);
        handle.write_unaligned(id);
        Ok(())
    }
    pub(super) unsafe fn open(self, user_data: usize, query: *mut usize) -> i32 {
        if !out(query as usize, 8) {
            return PDH_INVALID_ARGUMENT;
        }
        let q = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
        let until = match &self {
            Self::Live => 0,
            Self::Text(log) => log.rows.len(),
        };
        state().lock().unwrap().queries.insert(
            q,
            QueryState {
                user_data,
                counters: Vec::new(),
                source: self,
                timer: None,
                cursor: 0,
                until,
            },
        );
        query.write_unaligned(q);
        ERROR_SUCCESS
    }
}

unsafe fn bind(output: *mut usize, list: *const u8, wide: bool) -> Result<(), i32> {
    if !out(output as usize, 8) {
        return Err(PDH_INVALID_ARGUMENT);
    }
    if list.is_null() {
        return Source::Live.publish(output);
    }
    let raw = bytes(list, wide)?;
    if raw.is_empty() {
        return Err(PDH_INVALID_ARGUMENT);
    }
    // A text data source can contain only one file. Require the final
    // terminator of the file name list before opening any file.
    let width = if wide { 2 } else { 1 };
    let second = list.wrapping_add(raw.len() + width);
    if memory::inaccessible(second as usize, width, false).is_some() {
        return Err(PDH_INVALID_ARGUMENT);
    }
    if second.read() != 0 || (wide && second.add(1).read() != 0) {
        return Err(INVALID_SOURCE);
    }
    let name = decode(&raw, wide)?;
    Source::Text(Arc::new(Log::read(&name)?)).publish(output)
}
pub unsafe extern "win64" fn PdhBindInputDataSourceA(output: *mut usize, list: LPCSTR) -> i32 {
    status(bind(output, list, false))
}
pub unsafe extern "win64" fn PdhBindInputDataSourceW(output: *mut usize, list: LPCWSTR) -> i32 {
    status(bind(output, list.cast(), true))
}
pub unsafe extern "win64" fn PdhCloseLog(handle: usize, flags: u32) -> i32 {
    if flags & !1 != 0 {
        return PDH_INVALID_ARGUMENT;
    }
    if state().lock().unwrap().sources.remove(&handle).is_none() {
        PDH_INVALID_HANDLE
    } else {
        ERROR_SUCCESS
    }
}
pub unsafe extern "win64" fn PdhGetLogFileSize(handle: usize, size: *mut i64) -> i32 {
    if !out(size as usize, 8) {
        return PDH_INVALID_ARGUMENT;
    }
    match Source::lookup(handle) {
        Ok(Source::Text(log)) => {
            size.write_unaligned(log.size as i64);
            ERROR_SUCCESS
        }
        Ok(Source::Live) => INVALID_SOURCE,
        Err(e) => e,
    }
}
unsafe fn file_type(name: *const u8, wide: bool, kind: *mut u32) -> i32 {
    if !out(kind as usize, 4) || name.is_null() {
        return PDH_INVALID_ARGUMENT;
    }
    match Source::named(name, wide) {
        Ok(Source::Text(log)) => {
            kind.write_unaligned(log.kind);
            ERROR_SUCCESS
        }
        Ok(Source::Live) => INVALID_SOURCE,
        Err(e) => e,
    }
}
pub unsafe extern "win64" fn PdhGetLogFileTypeA(name: LPCSTR, kind: *mut u32) -> i32 {
    file_type(name, false, kind)
}
pub unsafe extern "win64" fn PdhGetLogFileTypeW(name: LPCWSTR, kind: *mut u32) -> i32 {
    file_type(name.cast(), true, kind)
}
pub unsafe extern "win64" fn PdhOpenQueryH(source: usize, user: usize, query: *mut usize) -> i32 {
    match Source::lookup(source) {
        Ok(s) => s.open(user, query),
        Err(e) => e,
    }
}
pub unsafe extern "win64" fn PdhIsRealTimeQuery(query: usize) -> BOOL {
    state()
        .lock()
        .unwrap()
        .queries
        .get(&query)
        .is_some_and(|q| q.source.live()) as BOOL
}

unsafe fn open_log(
    name: *const u8,
    wide: bool,
    flags: u32,
    kind: *mut u32,
    output: *mut usize,
) -> Result<(), i32> {
    if !out(output as usize, 8) || !out(kind as usize, 4) {
        return Err(PDH_INVALID_ARGUMENT);
    }
    if flags & 0xf0000 != 0x10000 {
        return Err(ACCESS_DENIED);
    }
    if !matches!(flags, 0x10000 | 0x10004) {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let declared = kind.read_unaligned();
    let log = Log::read(&text(name, wide)?)?;
    if declared != 0 && log.kind != declared {
        return Err(UNKNOWN_FORMAT);
    }
    let ty = log.kind;
    Source::Text(Arc::new(log)).publish(output)?;
    kind.write_unaligned(ty);
    Ok(())
}
pub unsafe extern "win64" fn PdhOpenLogA(
    name: LPCSTR,
    flags: u32,
    kind: *mut u32,
    _query: usize,
    _max: u32,
    _caption: LPCSTR,
    handle: *mut usize,
) -> i32 {
    status(open_log(name, false, flags, kind, handle))
}
pub unsafe extern "win64" fn PdhOpenLogW(
    name: LPCWSTR,
    flags: u32,
    kind: *mut u32,
    _query: usize,
    _max: u32,
    _caption: LPCWSTR,
    handle: *mut usize,
) -> i32 {
    status(open_log(name.cast(), true, flags, kind, handle))
}

const LIVE: i32 = 0xc000_0bcfu32 as i32;
unsafe fn range(
    source: Result<Source, i32>,
    count: *mut u32,
    info: *mut u8,
    size: *mut u32,
) -> Result<(), i32> {
    let Source::Text(log) = source? else {
        return Err(LIVE);
    };
    if !out(count as usize, 4) || !out(size as usize, 4) {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let first = log.rows.first().ok_or(PDH_NO_DATA)?.stamp;
    let last = log.rows.last().unwrap().stamp;
    let cap = size.read_unaligned();
    count.write_unaligned(1);
    size.write_unaligned(24);
    if cap < 24 || info.is_null() {
        return Err(PDH_MORE_DATA);
    }
    if !out(info as usize, 24) {
        return Err(PDH_INVALID_ARGUMENT);
    }
    info.cast::<u64>().write_unaligned(first);
    info.add(8).cast::<u64>().write_unaligned(last);
    info.add(16)
        .cast::<u32>()
        .write_unaligned(log.rows.len() as u32);
    Ok(())
}

pub unsafe extern "win64" fn PdhGetDataSourceTimeRangeH(
    source: usize,
    count: *mut u32,
    info: *mut u8,
    size: *mut u32,
) -> i32 {
    status(range(Source::lookup(source), count, info, size))
}
pub unsafe extern "win64" fn PdhGetDataSourceTimeRangeA(
    source: LPCSTR,
    count: *mut u32,
    info: *mut u8,
    size: *mut u32,
) -> i32 {
    status(range(Source::named(source, false), count, info, size))
}
pub unsafe extern "win64" fn PdhGetDataSourceTimeRangeW(
    source: LPCWSTR,
    count: *mut u32,
    info: *mut u8,
    size: *mut u32,
) -> i32 {
    status(range(Source::named(source.cast(), true), count, info, size))
}
pub unsafe extern "win64" fn PdhSetQueryTimeRange(query: usize, info: *const u8) -> i32 {
    let mut st = state().lock().unwrap();
    let Some(q) = st.queries.get_mut(&query) else {
        return PDH_INVALID_HANDLE;
    };
    let Source::Text(log) = &q.source else {
        return LIVE;
    };
    if info.is_null() || memory::inaccessible(info as usize, 24, false).is_some() {
        return PDH_INVALID_ARGUMENT;
    }
    let start = info.cast::<u64>().read_unaligned();
    let end = info.add(8).cast::<u64>().read_unaligned();
    if start >= end {
        return PDH_INVALID_ARGUMENT;
    }
    q.cursor = log.rows.partition_point(|r| r.stamp < start);
    q.until = log.rows.partition_point(|r| r.stamp <= end);
    ERROR_SUCCESS
}

pub(super) fn collect(st: &mut PdhState, id: usize) -> Result<u64, i32> {
    let q = st.queries.get_mut(&id).ok_or(PDH_INVALID_HANDLE)?;
    let Source::Text(log) = &q.source else {
        return Err(INVALID_SOURCE);
    };
    if q.cursor >= q.until {
        return Err(NO_MORE_DATA);
    }
    let row = &log.rows[q.cursor];
    q.cursor += 1;
    for handle in &q.counters {
        if let Some(counter) = st.counters.get_mut(handle) {
            // Text files contain formatted samples. A raw numerator pair
            // cannot be recovered for percentages or elapsed-time values.
            let value = counter
                .column
                .and_then(|i| row.values.get(i))
                .copied()
                .flatten();
            counter.last_value = value;
            counter.raw = value
                .filter(|v| {
                    !counter.kind.is_percentage()
                        && counter.kind != CounterKind::SystemUptimeSec
                        && v.fract() == 0.0
                        && *v >= i64::MIN as f64
                        && *v < i64::MAX as f64
                })
                .map(|v| RawSample {
                    stamp: row.stamp,
                    first: v as i64,
                    second: 0,
                });
        }
    }
    Ok(row.stamp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn live_sources_are_local_and_collection_stops_on_close() {
        unsafe {
            assert_eq!(PdhSetDefaultRealTimeDataSource(1), 0);
            assert_ne!(PdhSetDefaultRealTimeDataSource(4), 0);
            assert_eq!(PdhSetDefaultRealTimeDataSource(2), PDH_INVALID_ARGUMENT);
            assert_eq!(PdhConnectMachineA(null()), 0);
            assert_eq!(PdhConnectMachineA(c"\\\\localhost".as_ptr().cast()), 0);
            assert_eq!(
                PdhConnectMachineW(crate::strings::to_wide_z(r"\\remote.invalid").as_ptr()),
                PDH_CSTATUS_NO_MACHINE
            );
            let mut source = 0;
            let mut query = 0;
            let mut counter = 0;
            let mut code = 123;
            assert_eq!(PdhBindInputDataSourceA(&mut source, null()), 0);
            assert_eq!(PdhOpenQueryH(source, 42, &mut query), 0);
            assert_eq!(PdhIsRealTimeQuery(query), TRUE);
            assert_eq!(PdhCloseLog(source, 0), 0);
            assert_eq!(PdhCloseLog(source, 0), PDH_INVALID_HANDLE);
            let event = handles::insert(Arc::new(Event::new(false, false, None)));
            assert_eq!(PdhCollectQueryDataEx(query, 1, event), PDH_NO_DATA);
            assert_eq!(
                PdhAddCounterA(
                    query,
                    c"\\System\\System Up Time".as_ptr().cast(),
                    0,
                    &mut counter
                ),
                0
            );
            assert_eq!(PdhVbGetDoubleCounterValue(counter, &mut code), 0.0);
            assert_eq!(code, PDH_NO_DATA);
            assert_eq!(
                PdhCollectQueryDataEx(query, 1, null_mut()),
                PDH_INVALID_HANDLE
            );
            assert_eq!(PdhCollectQueryDataEx(query, 5, event), 0);
            assert_eq!(PdhCollectQueryDataEx(query, 1, event), 0);
            assert_eq!(
                crate::kernel32::threads::WaitForSingleObject(event, 5000),
                WAIT_OBJECT_0
            );
            assert!(PdhVbGetDoubleCounterValue(counter, &mut code) > 0.0);
            assert_eq!(code, 0);
            assert_eq!(PdhCloseQuery(query), 0);
            assert_eq!(PdhVbGetDoubleCounterValue(counter, &mut code), 0.0);
            assert_eq!(code, PDH_INVALID_HANDLE);
            assert!(handles::close(event));
        }
    }

    #[test]
    fn bound_text_log_is_an_immutable_snapshot_and_respects_time_ranges() {
        unsafe {
            let csv = concat!(
                "\"(PDH-CSV 4.0) (UTC)(0)\",\"\\\\RECORDED\\Memory\\Available MBytes\"\r\n",
                "\"03/15/2026 10:05:00.000\",\"100\"\r\n",
                "\"03/15/2026 10:05:01.000\",\"250\"\r\n"
            );
            let root = std::env::temp_dir().join(format!(
                "pdh-text-{}-{}",
                std::process::id(),
                now_filetime()
            ));
            std::fs::create_dir(&root).unwrap();
            let file = root.join("input.csv");
            std::fs::write(&file, csv).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\", &root);
            let mut source = 0;
            let mut query = 0;
            let mut counter = 0;
            let mut kind = 0;
            let input = b"Q:\\input.csv\0\0";
            assert_eq!(PdhGetLogFileTypeA(input.as_ptr(), &mut kind), 0);
            assert_eq!(kind, 1);
            assert_eq!(PdhBindInputDataSourceA(&mut source, input.as_ptr()), 0);
            std::fs::remove_file(&file).unwrap();
            std::fs::remove_dir(&root).unwrap();
            assert_eq!(PdhOpenQueryH(source, 0, &mut query), 0);
            assert_eq!(PdhIsRealTimeQuery(query), FALSE);
            let mut info = [0xabu8; 26];
            let mut bytes = 24;
            let mut count = 0;
            let range = info.as_mut_ptr().add(1);
            assert_eq!(
                PdhGetDataSourceTimeRangeH(source, &mut count, range, &mut bytes),
                0
            );
            assert_eq!((count, bytes, info[0], info[25]), (1, 24, 0xab, 0xab));
            assert_eq!(range.add(16).cast::<u32>().read_unaligned(), 2);
            let t = range.cast::<u64>().read_unaligned();
            assert_eq!(range.add(8).cast::<u64>().read_unaligned(), t + 10_000_000);
            assert_eq!(PdhCloseLog(source, 0), 0);
            let name = c"\\Memory\\Available MBytes".as_ptr().cast();
            assert_eq!(PdhAddCounterA(query, name, 0, &mut counter), 0);
            assert_eq!(PdhCollectQueryData(query), 0);
            assert_eq!(PdhVbGetDoubleCounterValue(counter, null_mut()), 100.0);
            range.cast::<u64>().write_unaligned(t + 1);
            assert_eq!(PdhSetQueryTimeRange(query, range), 0);
            assert_eq!(PdhCollectQueryData(query), 0);
            assert_eq!(PdhVbGetDoubleCounterValue(counter, null_mut()), 250.0);
            assert_eq!(PdhCollectQueryData(query), NO_MORE_DATA);
            assert_eq!(PdhCloseQuery(query), 0);
            let tsv = csv.replace("CSV", "TSV").replace(',', "\t");
            assert_eq!(Log::parse(tsv.as_bytes()).unwrap().kind, 2);
            assert!(Log::parse(b"(PDH-CSV 4.0),\"missing quote").is_err());
        }
    }
}
