//! PDH real-time sources and read-only text logs. Log handles own snapshots,
//! while each query keeps a separate cursor independent of handle lifetime.
//! Adapted from Wine 12.0-rc2 dlls/pdh/pdh_main.c, include/pdh.h and pdhmsg.h,
//! Copyright 2007 Andrey Turkin and Hans Leidekker. LGPL-2.1-or-later.
//! See Microsoft PdhBindInputDataSource, PdhOpenQueryH and PdhCollectQueryDataEx.

use super::*;
use crate::handles::{self, Event};
use crate::kernel32::memory;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Condvar};
use std::time::Duration;

pub(super) const FILE_NOT_FOUND: i32 = 0xc000_0bd1u32 as i32;
pub(super) const FILE_ALREADY_EXISTS: i32 = 0xc000_0bd2u32 as i32;
const BAD_HEADER: i32 = 0xc000_0bd0u32 as i32;
const UNKNOWN_FORMAT: i32 = 0xc000_0bd6u32 as i32;
pub(super) const INVALID_SOURCE: i32 = 0xc000_0bddu32 as i32;
const CREATE_FAILED: i32 = 0xc000_0bc9u32 as i32;
const OPEN_FAILED: i32 = 0xc000_0bcau32 as i32;
const NO_MORE_DATA: i32 = 0xc000_0bccu32 as i32;
const ENTRY_NOT_IN_LOG_FILE: i32 = 0xc000_0bcdu32 as i32;
pub(super) const ACCESS_DENIED: i32 = 0xc000_0bdbu32 as i32;
pub(super) const LOG_FILE_TOO_SMALL: i32 = 0xc000_0bdcu32 as i32;
pub(super) const UNMATCHED_APPEND_COUNTER: i32 = 0xc000_0bfcu32 as i32;
pub(super) const BAD_DATA: i32 = 0xc000_0bc6u32 as i32;
const MAX_TEXT: usize = 16 * 1024 * 1024;

const PDH_LOG_READ_ACCESS: u32 = 0x0001_0000;
const PDH_LOG_WRITE_ACCESS: u32 = 0x0002_0000;
const PDH_LOG_UPDATE_ACCESS: u32 = 0x0004_0000;
const PDH_LOG_ACCESS_MASK: u32 = 0x000F_0000;
const PDH_LOG_CREATE_NEW: u32 = 0x0000_0001;
const PDH_LOG_CREATE_ALWAYS: u32 = 0x0000_0002;
const PDH_LOG_OPEN_ALWAYS: u32 = 0x0000_0003;
const PDH_LOG_OPEN_EXISTING: u32 = 0x0000_0004;
const PDH_LOG_CREATE_MASK: u32 = 0x0000_000F;
const PDH_LOG_OPT_USER_STRING: u32 = 0x0100_0000;
const PDH_LOG_OPT_CIRCULAR: u32 = 0x0200_0000;
const PDH_LOG_OPT_MAX_IS_BYTES: u32 = 0x0400_0000;
const PDH_LOG_OPT_APPEND: u32 = 0x0800_0000;
const PDH_LOG_OPT_MASK: u32 = 0x0F00_0000;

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

pub(super) struct Row {
    stamp: u64,
    values: Vec<Option<f64>>,
    raw_line: String,
}
impl Row {
    pub(super) fn new(stamp: u64, values: Vec<Option<f64>>, raw_line: String) -> Self {
        Self {
            stamp,
            values,
            raw_line,
        }
    }
}
pub(super) struct Log {
    size: u64,
    kind: u32,
    has_user_string: bool,
    names: Vec<String>,
    rows: Vec<Row>,
    sql_meta: Option<sql::SqlLogMeta>,
}
pub(super) struct WriteLog {
    file: std::fs::File,
    kind: u32,
    user_string_enabled: bool,
    query: usize,
    size: u64,
    max_bytes: u64,
    header_written: bool,
    columns: Vec<String>,
}
#[derive(Clone)]
pub(super) enum Source {
    Live,
    Text(Arc<Log>),
    Write(Arc<Mutex<WriteLog>>),
    SqlWrite(Arc<Mutex<sql::SqlWriteLog>>),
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
    pub(super) fn read(name: &str) -> Result<Self, i32> {
        if name.is_empty() {
            return Err(PDH_INVALID_ARGUMENT);
        }
        if sql::is_sql_spec(name) {
            return sql::read_sql_log(name);
        }
        let data = crate::advapi32::guest_log_input(name, MAX_TEXT).map_err(|code| match code {
            2 | 3 => FILE_NOT_FOUND,
            5 => ACCESS_DENIED,
            _ => OPEN_FAILED,
        })?;
        Self::parse(&data)
    }

    pub(super) fn from_sql(
        size: u64,
        names: Vec<String>,
        rows: Vec<Row>,
        meta: sql::SqlLogMeta,
    ) -> Self {
        Self {
            size,
            kind: sql::PDH_LOG_TYPE_SQL,
            has_user_string: false,
            names,
            rows,
            sql_meta: Some(meta),
        }
    }

    pub(super) fn sql_meta(&self) -> Option<&sql::SqlLogMeta> {
        self.sql_meta.as_ref()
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
        let has_user_string = kind == 2
            && names.len() >= 2
            && names
                .last()
                .is_some_and(|s| s.eq_ignore_ascii_case("User String"));
        if has_user_string {
            names.pop();
        }
        if !names.iter().all(|s| paths::Path::parse(s).is_some()) {
            return Err(BAD_HEADER);
        }
        let expected_fields = names.len() + 1 + usize::from(has_user_string);
        let mut rows: Vec<Row> = Vec::new();
        for line in lines.filter(|s| !s.is_empty()) {
            if rows.len() >= 250_000 || rows.len().saturating_mul(names.len()) >= 2_000_000 {
                return Err(BAD_DATA);
            }
            let row = fields(line, delimiter)?;
            if row.len() != expected_fields {
                return Err(BAD_DATA);
            }
            let stamp = timestamp(&row[0], bias).ok_or(BAD_DATA)?;
            if rows.last().is_some_and(|r| r.stamp > stamp) {
                return Err(BAD_DATA);
            }
            let mut values = Vec::with_capacity(names.len());
            for value in &row[1..1 + names.len()] {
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
            rows.push(Row {
                stamp,
                values,
                raw_line: line.to_owned(),
            });
        }
        Ok(Self {
            size: data.len() as u64,
            kind,
            has_user_string,
            names,
            rows,
            sql_meta: None,
        })
    }

    pub(super) fn names(&self) -> &[String] {
        &self.names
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
            Self::Write(_) | Self::SqlWrite(_) => Err(INVALID_SOURCE),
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
        let until = match &self {
            Self::Live => 0,
            Self::Text(log) => log.rows.len(),
            Self::Write(_) | Self::SqlWrite(_) => {
                query.write_unaligned(0);
                return INVALID_SOURCE;
            }
        };
        let q = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
        state().lock().unwrap().queries.insert(
            q,
            QueryState {
                user_data,
                relogging: false,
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
    let removed = state().lock().unwrap().sources.remove(&handle);
    let Some(source) = removed else {
        return PDH_INVALID_HANDLE;
    };
    let close_query = match source {
        Source::Write(writer) => {
            let mut guard = writer.lock().unwrap();
            let _ = guard.file.flush();
            if flags & 1 != 0 {
                Some(guard.query)
            } else {
                None
            }
        }
        Source::SqlWrite(writer) => {
            let guard = writer.lock().unwrap();
            if flags & 1 != 0 {
                Some(guard.query_id())
            } else {
                None
            }
        }
        _ => None,
    };
    if let Some(qid) = close_query {
        let _ = PdhCloseQuery(qid);
    }
    ERROR_SUCCESS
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
        Ok(Source::Write(writer)) => {
            size.write_unaligned(writer.lock().unwrap().size as i64);
            ERROR_SUCCESS
        }
        Ok(Source::SqlWrite(writer)) => {
            size.write_unaligned(writer.lock().unwrap().record_count() as i64);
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
        Ok(Source::Live | Source::Write(_) | Source::SqlWrite(_)) => INVALID_SOURCE,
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

fn local_write_path(name: &str) -> Result<PathBuf, i32> {
    use crate::path;
    if name.is_empty() {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let guest = path::absolute(name);
    if !matches!(guest.as_bytes(), [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic())
        || path::is_unc_path(name)
        || path::is_volume_guid_path(name)
        || name.replace('/', "\\").starts_with(r"\\.\")
        || guest[3..].split('\\').any(|s| {
            s.contains([':', '*', '?', '"', '<', '>', '|'])
                || s.chars().any(char::is_control)
                || s.ends_with(['.', ' '])
                || path::device_name(s).is_some()
        })
    {
        return Err(ACCESS_DENIED);
    }
    let (_, mount) = path::list_mounts()
        .into_iter()
        .find(|(prefix, _)| {
            guest
                .get(..prefix.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
                && (guest.len() == prefix.len() || guest.as_bytes()[prefix.len()] == b'\\')
        })
        .ok_or(FILE_NOT_FOUND)?;
    let root = mount.canonicalize().map_err(|_| FILE_NOT_FOUND)?;
    if !mount.is_absolute() || root.parent().is_none() || path::is_host_private_keystore_path(&root)
    {
        return Err(ACCESS_DENIED);
    }
    let host = path::to_host(&guest).ok_or(FILE_NOT_FOUND)?;
    let suffix = host.strip_prefix(&mount).map_err(|_| ACCESS_DENIED)?;
    let mut out = root;
    for part in suffix.components() {
        let std::path::Component::Normal(part) = part else {
            return Err(ACCESS_DENIED);
        };
        out.push(part);
        if out.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
            return Err(ACCESS_DENIED);
        }
    }
    if path::is_host_private_keystore_path(&out) || path::is_protected_host_open_for_write(&out) {
        return Err(ACCESS_DENIED);
    }
    Ok(out)
}

fn quote_text_field(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        if ch == '"' {
            out.push('"');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

fn format_log_timestamp(stamp: u64) -> String {
    let st = crate::kernel32::time::filetime_to_systemtime(stamp);
    format!(
        "{:02}/{:02}/{:04} {:02}:{:02}:{:02}.{:03}",
        st.wMonth, st.wDay, st.wYear, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
    )
}

fn open_write_log(
    name: &str,
    access: u32,
    create: u32,
    opts: u32,
    declared: u32,
    query: usize,
    max_size: u32,
    has_caption: bool,
) -> Result<(WriteLog, u32), i32> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    if query == 0 || !state().lock().unwrap().queries.contains_key(&query) {
        return Err(PDH_INVALID_HANDLE);
    }
    let kind = match declared {
        1 | 2 => declared,
        0 => {
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".csv") {
                1
            } else if lower.ends_with(".tsv") {
                2
            } else {
                return Err(UNKNOWN_FORMAT);
            }
        }
        _ => return Err(UNKNOWN_FORMAT),
    };
    if opts & PDH_LOG_OPT_CIRCULAR != 0 {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let user_string_enabled = (opts & PDH_LOG_OPT_USER_STRING) != 0;
    if user_string_enabled && kind != 2 {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let disposition = match (access, create) {
        (PDH_LOG_WRITE_ACCESS, 0) => PDH_LOG_CREATE_ALWAYS,
        (PDH_LOG_UPDATE_ACCESS, 0) => PDH_LOG_OPEN_ALWAYS,
        (_, PDH_LOG_CREATE_NEW | PDH_LOG_CREATE_ALWAYS | PDH_LOG_OPEN_ALWAYS | PDH_LOG_OPEN_EXISTING) => create,
        _ => return Err(PDH_INVALID_ARGUMENT),
    };
    let host_path = local_write_path(name)?;
    let append_mode = access == PDH_LOG_UPDATE_ACCESS || (opts & PDH_LOG_OPT_APPEND != 0);
    // CSV/TSV text logs have no caption record; reject captions when creating/truncating
    // rather than silently discarding caller metadata. Existing append files ignore
    // szUserCaption per Microsoft Learn PdhOpenLog.
    let existing_nonempty = host_path
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() > 0);
    if has_caption && (!append_mode || !existing_nonempty) {
        return Err(PDH_NOT_IMPLEMENTED);
    }
    if let Ok(meta) = host_path.symlink_metadata() {
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(ACCESS_DENIED);
        }
    }
    let mut open = std::fs::OpenOptions::new();
    open.read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW_ANY);
    match disposition {
        PDH_LOG_CREATE_NEW => {
            open.create_new(true);
        }
        PDH_LOG_CREATE_ALWAYS => {
            open.create(true).truncate(true);
        }
        PDH_LOG_OPEN_ALWAYS => {
            open.create(true);
            if !append_mode {
                open.truncate(true);
            }
        }
        PDH_LOG_OPEN_EXISTING => {
            if !append_mode {
                open.truncate(true);
            }
        }
        _ => return Err(PDH_INVALID_ARGUMENT),
    }
    let mut file = open.open(&host_path).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => FILE_ALREADY_EXISTS,
        std::io::ErrorKind::NotFound => FILE_NOT_FOUND,
        std::io::ErrorKind::PermissionDenied => ACCESS_DENIED,
        _ => CREATE_FAILED,
    })?;
    let meta = file.metadata().map_err(|_| OPEN_FAILED)?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(ACCESS_DENIED);
    }
    let existing_len = meta.len();
    let max_bytes = if max_size == 0 {
        MAX_TEXT as u64
    } else if opts & PDH_LOG_OPT_MAX_IS_BYTES != 0 {
        (max_size as u64).min(MAX_TEXT as u64)
    } else {
        (max_size as u64)
            .saturating_mul(1024 * 1024)
            .min(MAX_TEXT as u64)
    };
    let (header_written, columns) = if existing_len > 0 {
        if existing_len > MAX_TEXT as u64 {
            return Err(LOG_FILE_TOO_SMALL);
        }
        let mut buf = Vec::with_capacity(existing_len as usize);
        file.read_to_end(&mut buf).map_err(|_| OPEN_FAILED)?;
        let parsed = Log::parse(&buf)?;
        if parsed.kind != kind {
            return Err(UNKNOWN_FORMAT);
        }
        if parsed.has_user_string != user_string_enabled {
            return Err(PDH_INVALID_ARGUMENT);
        }
        file.seek(SeekFrom::End(0)).map_err(|_| OPEN_FAILED)?;
        (true, parsed.names)
    } else {
        if has_caption {
            return Err(PDH_NOT_IMPLEMENTED);
        }
        (false, Vec::new())
    };
    Ok((
        WriteLog {
            file,
            kind,
            user_string_enabled,
            query,
            size: existing_len,
            max_bytes,
            header_written,
            columns,
        },
        kind,
    ))
}

unsafe fn open_log(
    name: *const u8,
    wide: bool,
    flags: u32,
    kind: *mut u32,
    query: usize,
    max_size: u32,
    caption: *const u8,
    output: *mut usize,
) -> Result<(), i32> {
    if !out(output as usize, 8) || !out(kind as usize, 4) {
        return Err(PDH_INVALID_ARGUMENT);
    }
    if flags & !(PDH_LOG_ACCESS_MASK | PDH_LOG_CREATE_MASK | PDH_LOG_OPT_MASK) != 0 {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let has_caption = if !caption.is_null() {
        let _ = text(caption, wide)?;
        true
    } else {
        false
    };
    let access = flags & PDH_LOG_ACCESS_MASK;
    let create = flags & PDH_LOG_CREATE_MASK;
    let opts = flags & PDH_LOG_OPT_MASK;
    let declared = kind.read_unaligned();
    let path_str = text(name, wide)?;
    match access {
        PDH_LOG_READ_ACCESS => {
            if opts != 0 || !matches!(create, 0 | PDH_LOG_OPEN_EXISTING) {
                return Err(PDH_INVALID_ARGUMENT);
            }
            let log = Log::read(&path_str)?;
            if declared != 0 && log.kind != declared {
                return Err(UNKNOWN_FORMAT);
            }
            let ty = log.kind;
            Source::Text(Arc::new(log)).publish(output)?;
            kind.write_unaligned(ty);
            Ok(())
        }
        PDH_LOG_WRITE_ACCESS | PDH_LOG_UPDATE_ACCESS => {
            if declared == sql::PDH_LOG_TYPE_SQL
                || (declared == 0 && sql::is_sql_spec(&path_str))
            {
                let writer = sql::SqlWriteLog::open(
                    &path_str, access, create, opts, query, max_size,
                )?;
                Source::SqlWrite(Arc::new(Mutex::new(writer))).publish(output)?;
                kind.write_unaligned(sql::PDH_LOG_TYPE_SQL);
                return Ok(());
            }
            let (writer, ty) = open_write_log(
                &path_str,
                access,
                create,
                opts,
                declared,
                query,
                max_size,
                has_caption,
            )?;
            Source::Write(Arc::new(Mutex::new(writer))).publish(output)?;
            kind.write_unaligned(ty);
            Ok(())
        }
        _ => Err(ACCESS_DENIED),
    }
}
pub unsafe extern "win64" fn PdhOpenLogA(
    name: LPCSTR,
    flags: u32,
    kind: *mut u32,
    query: usize,
    max_size: u32,
    caption: LPCSTR,
    handle: *mut usize,
) -> i32 {
    status(open_log(name, false, flags, kind, query, max_size, caption, handle))
}
pub unsafe extern "win64" fn PdhOpenLogW(
    name: LPCWSTR,
    flags: u32,
    kind: *mut u32,
    query: usize,
    max_size: u32,
    caption: LPCWSTR,
    handle: *mut usize,
) -> i32 {
    status(open_log(
        name.cast(),
        true,
        flags,
        kind,
        query,
        max_size,
        caption.cast(),
        handle,
    ))
}
pub unsafe extern "win64" fn PdhVbOpenLog(
    name: LPCSTR,
    flags: u32,
    kind: *mut u32,
    query: usize,
    max_size: u32,
    caption: LPCSTR,
    handle: *mut usize,
) -> i32 {
    PdhOpenLogA(name, flags, kind, query, max_size, caption, handle)
}

unsafe fn update_log(handle: usize, user_string: *const u8, wide: bool) -> Result<(), i32> {
    if handle == 0 {
        return Err(PDH_INVALID_HANDLE);
    }
    let user_text = if !user_string.is_null() {
        let s = text(user_string, wide)?;
        if s.is_empty() || s.contains(['\r', '\n']) {
            return Err(PDH_INVALID_ARGUMENT);
        }
        Some(s)
    } else {
        None
    };
    let src = Source::lookup(handle)?;
    if let Source::SqlWrite(sql_writer) = src {
        if user_text.is_some() {
            return Err(PDH_INVALID_ARGUMENT);
        }
        let query_id = sql_writer.lock().unwrap().query_id();
        // Collect under `state()` before locking `sql_writer` to keep lock ordering acyclic.
        let (stamp, samples) = {
            let mut st = state().lock().unwrap();
            let stamp = collect_locked(&mut st, query_id)?;
            let computer = crate::config::app_config().computer_name;
            let ids = st
                .queries
                .get(&query_id)
                .ok_or(PDH_INVALID_HANDLE)?
                .counters
                .clone();
            let mut cols = Vec::with_capacity(ids.len());
            for cid in ids {
                if let Some(c) = st.counters.get(&cid) {
                    let full = if c.path.starts_with(r"\\") {
                        c.path.clone()
                    } else {
                        format!(r"\\{computer}{}", c.path)
                    };
                    cols.push((full, c.kind.perf_type(), c.last_value));
                }
            }
            (stamp, cols)
        };
        return sql_writer.lock().unwrap().write_sample(stamp, &samples);
    }
    let writer = match src {
        Source::Write(writer) => writer,
        Source::Live => return Err(LIVE),
        Source::Text(_) => return Err(ACCESS_DENIED),
        Source::SqlWrite(_) => unreachable!(),
    };
    let (query_id, user_string_enabled) = {
        let guard = writer.lock().unwrap();
        (guard.query, guard.user_string_enabled)
    };
    if user_text.is_some() && !user_string_enabled {
        return Err(PDH_INVALID_ARGUMENT);
    }
    // Collect query data and snapshot counter values under `state()` before
    // acquiring `writer` to keep lock ordering strictly acyclic.
    let (stamp, samples) = {
        let mut st = state().lock().unwrap();
        let stamp = collect_locked(&mut st, query_id)?;
        let computer = crate::config::app_config().computer_name;
        let ids = st
            .queries
            .get(&query_id)
            .ok_or(PDH_INVALID_HANDLE)?
            .counters
            .clone();
        let mut cols = Vec::with_capacity(ids.len());
        for cid in ids {
            if let Some(c) = st.counters.get(&cid) {
                let full = if c.path.starts_with(r"\\") {
                    c.path.clone()
                } else {
                    format!(r"\\{computer}{}", c.path)
                };
                cols.push((full, c.last_value));
            }
        }
        (stamp, cols)
    };
    if samples.is_empty() {
        return Err(PDH_NO_DATA);
    }
    let mut guard = writer.lock().unwrap();
    let sep = if guard.kind == 2 { '\t' } else { ',' };
    let mut chunk = String::new();
    if !guard.header_written {
        let tag = if guard.kind == 2 {
            "(PDH-TSV 4.0) (UTC)(0)"
        } else {
            "(PDH-CSV 4.0) (UTC)(0)"
        };
        chunk.push_str(&quote_text_field(tag));
        for (col, _) in &samples {
            chunk.push(sep);
            chunk.push_str(&quote_text_field(col));
        }
        if guard.user_string_enabled {
            chunk.push(sep);
            chunk.push_str(&quote_text_field("User String"));
        }
        chunk.push_str("\r\n");
    } else if guard.columns.len() != samples.len()
        || !guard
            .columns
            .iter()
            .zip(samples.iter())
            .all(|(existing, (incoming, _))| paths::same_counter_path(existing, incoming))
    {
        return Err(UNMATCHED_APPEND_COUNTER);
    }
    chunk.push_str(&quote_text_field(&format_log_timestamp(stamp)));
    for (_, val) in &samples {
        chunk.push(sep);
        match val {
            Some(v) if v.is_finite() => chunk.push_str(&quote_text_field(&v.to_string())),
            _ => chunk.push_str("\" \""),
        }
    }
    if guard.user_string_enabled {
        chunk.push(sep);
        chunk.push_str(&quote_text_field(user_text.as_deref().unwrap_or("")));
    }
    chunk.push_str("\r\n");
    let bytes = chunk.as_bytes();
    if guard.size.saturating_add(bytes.len() as u64) > guard.max_bytes {
        return Err(LOG_FILE_TOO_SMALL);
    }
    guard.file.write_all(bytes).map_err(|_| OPEN_FAILED)?;
    guard.file.flush().map_err(|_| OPEN_FAILED)?;
    guard.size += bytes.len() as u64;
    if !guard.header_written {
        guard.header_written = true;
        guard.columns = samples.into_iter().map(|(c, _)| c).collect();
    }
    Ok(())
}

pub unsafe extern "win64" fn PdhUpdateLogA(handle: usize, user_string: LPCSTR) -> i32 {
    status(update_log(handle, user_string, false))
}
pub unsafe extern "win64" fn PdhUpdateLogW(handle: usize, user_string: LPCWSTR) -> i32 {
    status(update_log(handle, user_string.cast(), true))
}
pub unsafe extern "win64" fn PdhVbUpdateLog(handle: usize, user_string: LPCSTR) -> i32 {
    PdhUpdateLogA(handle, user_string)
}

pub unsafe extern "win64" fn PdhUpdateLogFileCatalog(handle: usize) -> i32 {
    if handle == 0 {
        return PDH_INVALID_HANDLE;
    }
    match Source::lookup(handle) {
        Ok(Source::Write(writer)) => {
            let mut guard = writer.lock().unwrap();
            if guard.file.flush().is_err() || guard.file.sync_data().is_err() {
                OPEN_FAILED
            } else {
                ERROR_SUCCESS
            }
        }
        Ok(Source::SqlWrite(_)) => ERROR_SUCCESS,
        Ok(Source::Text(_)) => ACCESS_DENIED,
        Ok(Source::Live) => LIVE,
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn PdhReadRawLogRecord(
    handle: usize,
    ft_record: u64,
    record: *mut u8,
    buffer_len: *mut u32,
) -> i32 {
    if handle == 0 {
        return PDH_INVALID_HANDLE;
    }
    if !out(buffer_len as usize, 4) {
        return PDH_INVALID_ARGUMENT;
    }
    let log = match Source::lookup(handle) {
        Ok(Source::Text(log)) => log,
        Ok(Source::Live) => return LIVE,
        Ok(Source::Write(_) | Source::SqlWrite(_)) => return ACCESS_DENIED,
        Err(e) => return e,
    };
    let Some(max_stamp) = log.rows.iter().map(|r| r.stamp).max() else {
        return PDH_NO_DATA;
    };
    if ft_record > max_stamp {
        return ENTRY_NOT_IN_LOG_FILE;
    }
    // Select the latest record at or before ft_record without relying on row ordering.
    let Some(row) = log
        .rows
        .iter()
        .filter(|r| r.stamp <= ft_record)
        .max_by_key(|r| r.stamp)
    else {
        return ENTRY_NOT_IN_LOG_FILE;
    };
    let payload = row.raw_line.as_bytes();
    let Some(needed) = 12usize
        .checked_add(payload.len())
        .and_then(|n| n.checked_add(1))
        .and_then(|n| u32::try_from(n).ok())
    else {
        return PDH_INVALID_ARGUMENT;
    };
    let cap = buffer_len.read_unaligned();
    if record.is_null() && cap != 0 {
        return PDH_INVALID_ARGUMENT;
    }
    buffer_len.write_unaligned(needed);
    if record.is_null() || cap < needed {
        return PDH_MORE_DATA;
    }
    if !out(record as usize, needed as usize) {
        return PDH_INVALID_ARGUMENT;
    }
    record.cast::<u32>().write_unaligned(needed);
    record.add(4).cast::<u32>().write_unaligned(log.kind);
    record
        .add(8)
        .cast::<u32>()
        .write_unaligned(log.names.len() as u32);
    std::ptr::copy_nonoverlapping(payload.as_ptr(), record.add(12), payload.len());
    record.add(12 + payload.len()).write(0);
    ERROR_SUCCESS
}

const LIVE: i32 = 0xc000_0bcfu32 as i32;
unsafe fn range(
    source: Result<Source, i32>,
    count: *mut u32,
    info: *mut u8,
    size: *mut u32,
) -> Result<(), i32> {
    let log = match source? {
        Source::Text(log) => log,
        Source::Live => return Err(LIVE),
        Source::Write(_) | Source::SqlWrite(_) => return Err(INVALID_SOURCE),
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
    let log = match &q.source {
        Source::Text(log) => log,
        Source::Live => return LIVE,
        Source::Write(_) | Source::SqlWrite(_) => return INVALID_SOURCE,
    };
    if info.is_null() || memory::inaccessible(info as usize, 24, false).is_some() {
        return PDH_INVALID_ARGUMENT;
    }
    let start = info.cast::<u64>().read_unaligned();
    let end = info.add(8).cast::<u64>().read_unaligned();
    if start >= end {
        return PDH_INVALID_ARGUMENT;
    }
    (q.cursor, q.until) = log.sample_range(start, end);
    ERROR_SUCCESS
}

impl Log {
    pub(super) fn sample_range(&self, start: u64, end: u64) -> (usize, usize) {
        (self.rows.partition_point(|r| r.stamp < start),
         self.rows.partition_point(|r| r.stamp <= end))
    }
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

    #[test]
    fn writable_text_logs_round_trip_with_raw_records_catalog_and_close_query() {
        unsafe {
            let root = std::env::temp_dir().join(format!(
                "pdh-write-{}-{}",
                std::process::id(),
                now_filetime()
            ));
            std::fs::create_dir(&root).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"R:\", &root);

            let mut query = 0usize;
            let mut counter = 0usize;
            assert_eq!(PdhOpenQueryA(null(), 0, &mut query), ERROR_SUCCESS);
            assert_eq!(
                PdhAddCounterA(
                    query,
                    c"\\Memory\\Available MBytes".as_ptr().cast(),
                    0,
                    &mut counter
                ),
                ERROR_SUCCESS
            );

            let log_path = b"R:\\capture.csv\0";
            let mut kind = 0u32;
            let mut hlog = 0usize;
            // Text logs do not support captions; must fail honestly rather than discard.
            assert_eq!(
                PdhOpenLogA(
                    log_path.as_ptr(),
                    PDH_LOG_WRITE_ACCESS | PDH_LOG_CREATE_NEW,
                    &mut kind,
                    query,
                    0,
                    b"cap\0".as_ptr(),
                    &mut hlog
                ),
                PDH_NOT_IMPLEMENTED
            );
            assert!(!root.join("capture.csv").exists());

            assert_eq!(
                PdhOpenLogA(
                    log_path.as_ptr(),
                    PDH_LOG_WRITE_ACCESS | PDH_LOG_CREATE_NEW,
                    &mut kind,
                    query,
                    0,
                    null(),
                    &mut hlog
                ),
                ERROR_SUCCESS
            );
            assert_eq!(kind, 1);
            assert_ne!(hlog, 0);

            // Second CREATE_NEW fails honestly with PDH_FILE_ALREADY_EXISTS.
            let mut dup = 0usize;
            assert_eq!(
                PdhOpenLogA(
                    log_path.as_ptr(),
                    PDH_LOG_WRITE_ACCESS | PDH_LOG_CREATE_NEW,
                    &mut kind,
                    query,
                    0,
                    null(),
                    &mut dup
                ),
                FILE_ALREADY_EXISTS
            );

            // Empty user string and non-null user string without PDH_LOG_OPT_USER_STRING are rejected.
            assert_eq!(PdhUpdateLogA(hlog, b"\0".as_ptr()), PDH_INVALID_ARGUMENT);
            assert_eq!(PdhVbUpdateLog(hlog, b"marker\0".as_ptr()), PDH_INVALID_ARGUMENT);
            assert_eq!(PdhUpdateLogA(hlog, null()), ERROR_SUCCESS);
            let mut sz1 = 0i64;
            assert_eq!(PdhGetLogFileSize(hlog, &mut sz1), ERROR_SUCCESS);
            assert!(sz1 > 0);
            std::thread::sleep(Duration::from_millis(5));
            assert_eq!(PdhVbUpdateLog(hlog, null()), ERROR_SUCCESS);
            let mut sz2 = 0i64;
            assert_eq!(PdhGetLogFileSize(hlog, &mut sz2), ERROR_SUCCESS);
            assert!(sz2 > sz1);
            assert_eq!(PdhUpdateLogFileCatalog(hlog), ERROR_SUCCESS);
            assert_eq!(PdhUpdateLogFileCatalog(0), PDH_INVALID_HANDLE);
            // Closing with PDH_FLAGS_CLOSE_QUERY also closes the bound query.
            assert_eq!(PdhCloseLog(hlog, 1), ERROR_SUCCESS);
            assert_eq!(PdhCloseQuery(query), PDH_INVALID_HANDLE);

            // Append mode must reject a different counter even when column count matches (1 vs 1).
            let mut bad_q = 0usize;
            let mut bad_c = 0usize;
            assert_eq!(PdhOpenQueryA(null(), 0, &mut bad_q), ERROR_SUCCESS);
            assert_eq!(
                PdhAddCounterA(
                    bad_q,
                    c"\\System\\System Up Time".as_ptr().cast(),
                    0,
                    &mut bad_c
                ),
                ERROR_SUCCESS
            );
            let mut bad_log = 0usize;
            let mut akind = 1u32;
            assert_eq!(
                PdhOpenLogA(
                    log_path.as_ptr(),
                    PDH_LOG_UPDATE_ACCESS | PDH_LOG_OPEN_EXISTING,
                    &mut akind,
                    bad_q,
                    0,
                    null(),
                    &mut bad_log
                ),
                ERROR_SUCCESS
            );
            assert_eq!(PdhUpdateLogA(bad_log, null()), UNMATCHED_APPEND_COUNTER);
            let mut sz_after_bad = 0i64;
            assert_eq!(PdhGetLogFileSize(bad_log, &mut sz_after_bad), ERROR_SUCCESS);
            assert_eq!(sz_after_bad, sz2);
            assert_eq!(PdhCloseLog(bad_log, 1), ERROR_SUCCESS);

            // Reopen the written CSV log as read-only and read raw records back.
            let mut rkind = 0u32;
            let mut rlog = 0usize;
            let wpath = crate::strings::to_wide_z(r"R:\capture.csv");
            assert_eq!(
                PdhOpenLogW(
                    wpath.as_ptr(),
                    PDH_LOG_READ_ACCESS | PDH_LOG_OPEN_EXISTING,
                    &mut rkind,
                    0,
                    0,
                    null(),
                    &mut rlog
                ),
                ERROR_SUCCESS
            );
            assert_eq!(rkind, 1);
            assert_eq!(PdhUpdateLogW(rlog, null()), ACCESS_DENIED);
            // Read-only logs must reject catalog update with PDH_ACCESS_DENIED.
            assert_eq!(PdhUpdateLogFileCatalog(rlog), ACCESS_DENIED);
            let mut info = [0u8; 24];
            let mut entries = 0u32;
            let mut info_sz = 24u32;
            assert_eq!(
                PdhGetDataSourceTimeRangeH(rlog, &mut entries, info.as_mut_ptr(), &mut info_sz),
                ERROR_SUCCESS
            );
            let first_ft = info.as_ptr().cast::<u64>().read_unaligned();
            let last_ft = info.as_ptr().add(8).cast::<u64>().read_unaligned();
            assert_eq!(info.as_ptr().add(16).cast::<u32>().read_unaligned(), 2);

            let mut need = 0u32;
            assert_eq!(
                PdhReadRawLogRecord(rlog, first_ft.saturating_sub(1), null_mut(), &mut need),
                ENTRY_NOT_IN_LOG_FILE
            );
            // Timestamp past log end must also return PDH_ENTRY_NOT_IN_LOG_FILE.
            assert_eq!(
                PdhReadRawLogRecord(rlog, last_ft.saturating_add(1), null_mut(), &mut need),
                ENTRY_NOT_IN_LOG_FILE
            );
            assert_eq!(
                PdhReadRawLogRecord(rlog, last_ft, null_mut(), &mut need),
                PDH_MORE_DATA
            );
            assert!(need > 12);
            let mut raw_buf = vec![0xCCu8; need as usize + 2];
            let raw_ptr = raw_buf.as_mut_ptr().add(1);
            assert_eq!(
                PdhReadRawLogRecord(rlog, last_ft, raw_ptr, &mut need),
                ERROR_SUCCESS
            );
            assert_eq!(raw_ptr.cast::<u32>().read_unaligned(), need);
            assert_eq!(raw_ptr.add(4).cast::<u32>().read_unaligned(), 1);
            assert_eq!(raw_ptr.add(8).cast::<u32>().read_unaligned(), 1);
            assert_eq!((raw_buf[0], *raw_buf.last().unwrap()), (0xCC, 0xCC));
            let line = crate::strings::from_ansi(raw_ptr.add(12));
            assert!(line.contains(','));
            assert_eq!(PdhCloseLog(rlog, 0), ERROR_SUCCESS);

            // TSV log with PDH_LOG_OPT_USER_STRING persists user strings and round-trips bytes.
            let mut tq = 0usize;
            let mut tc = 0usize;
            assert_eq!(PdhOpenQueryA(null(), 0, &mut tq), ERROR_SUCCESS);
            assert_eq!(
                PdhAddCounterA(
                    tq,
                    c"\\Memory\\Available MBytes".as_ptr().cast(),
                    0,
                    &mut tc
                ),
                ERROR_SUCCESS
            );
            let tsv_path = b"R:\\notes.tsv\0";
            let mut tkind = 2u32;
            let mut tlog = 0usize;
            assert_eq!(
                PdhOpenLogA(
                    tsv_path.as_ptr(),
                    PDH_LOG_WRITE_ACCESS | PDH_LOG_CREATE_ALWAYS | PDH_LOG_OPT_USER_STRING,
                    &mut tkind,
                    tq,
                    0,
                    null(),
                    &mut tlog
                ),
                ERROR_SUCCESS
            );
            assert_eq!(PdhUpdateLogA(tlog, b"phase-1\0".as_ptr()), ERROR_SUCCESS);
            assert_eq!(PdhUpdateLogA(tlog, b"bad\nline\0".as_ptr()), PDH_INVALID_ARGUMENT);
            std::thread::sleep(Duration::from_millis(5));
            let wnote = crate::strings::to_wide_z("phase \"2\"");
            assert_eq!(PdhUpdateLogW(tlog, wnote.as_ptr()), ERROR_SUCCESS);
            assert_eq!(PdhCloseLog(tlog, 1), ERROR_SUCCESS);

            let disk_tsv = std::fs::read_to_string(root.join("notes.tsv")).unwrap();
            assert!(disk_tsv.contains("\t\"User String\"\r\n"));
            assert!(disk_tsv.contains("\t\"phase-1\"\r\n"));
            assert!(disk_tsv.contains("\t\"phase \"\"2\"\"\"\r\n"));

            let mut rtkind = 0u32;
            let mut rtlog = 0usize;
            assert_eq!(
                PdhOpenLogA(
                    tsv_path.as_ptr(),
                    PDH_LOG_READ_ACCESS | PDH_LOG_OPEN_EXISTING,
                    &mut rtkind,
                    0,
                    0,
                    null(),
                    &mut rtlog
                ),
                ERROR_SUCCESS
            );
            assert_eq!(rtkind, 2);
            let mut tinfo = [0u8; 24];
            let mut tentries = 0u32;
            let mut tinfo_sz = 24u32;
            assert_eq!(
                PdhGetDataSourceTimeRangeH(rtlog, &mut tentries, tinfo.as_mut_ptr(), &mut tinfo_sz),
                ERROR_SUCCESS
            );
            let t_last = tinfo.as_ptr().add(8).cast::<u64>().read_unaligned();
            let mut tneed = 0u32;
            assert_eq!(PdhReadRawLogRecord(rtlog, t_last, null_mut(), &mut tneed), PDH_MORE_DATA);
            let mut tbuf = vec![0u8; tneed as usize];
            assert_eq!(
                PdhReadRawLogRecord(rtlog, t_last, tbuf.as_mut_ptr(), &mut tneed),
                ERROR_SUCCESS
            );
            assert_eq!(tbuf.as_ptr().add(8).cast::<u32>().read_unaligned(), 1);
            let tline = crate::strings::from_ansi(tbuf.as_ptr().add(12));
            assert!(tline.contains("\"phase \"\"2\"\"\""));
            assert_eq!(PdhCloseLog(rtlog, 0), ERROR_SUCCESS);

            let _ = std::fs::remove_dir_all(&root);
        }
    }
}
