//! Process-local classic event logs. No host logging, remote RPC or
//! security audit access. The record store and notifications are native Rust.
//!
//! Win32 contracts adapted from Wine 12.0-rc2, dlls/advapi32/advapi32.spec,
//! dlls/advapi32/eventlog.c, dlls/advapi32/tests/eventlog.c and
//! include/{winbase,winnt,winerror}.h. Copyright 1995 Sven Verdoolaege,
//! 1998 Juergen Schmied, 2003 Mike Hearn, 2009 Paul Vriens and Wine contributors.
//! SPDX-License-Identifier: LGPL-2.1-or-later (see LICENSE-LGPL-2.1).

#[path = "eventlog_backup.rs"]
mod backup;
pub use backup::{BackupEventLogA, BackupEventLogW, OpenBackupEventLogA, OpenBackupEventLogW};

use super::{access, err, policy};
use crate::handles::{self, Event, KObject};
use crate::kernel32::memory::inaccessible;
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_SUCCESS,
};
use crate::types::err::{
    ERROR_ACCESS_DENIED, ERROR_HANDLE_EOF, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_HANDLE,
    ERROR_INVALID_PARAMETER,
};
use crate::types::{BOOL, FALSE, HANDLE, LPCSTR, LPCWSTR, NTSTATUS, TRUE};
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::ptr::{self, null_mut};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const ERROR_CRC: u32 = 23;
const ERROR_INVALID_LEVEL: u32 = 124;
const ERROR_LOG_FILE_FULL: u32 = 1502;
const RPC_S_SERVER_UNAVAILABLE: u32 = 1722;
const RPC_X_NULL_REF_POINTER: u32 = 1780;
const MAX_READ: usize = 0x7ffff;
const MAX_RAW_DATA: u32 = 61_440;
const MAX_INSERT_UNITS: usize = 31_839;

// Keep retained data bounded. This in-memory backend stops accepting writes
// when full until the guest explicitly clears the log.
const LOG_CAPACITY: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy)]
enum Encoding {
    Ansi,
    Wide,
}

impl Encoding {
    // The guest's ANSI code page is UTF-8. Preserve arbitrary UTF-16 code
    // units in W-to-W round trips, including unpaired surrogates.
    unsafe fn read(self, text: *const u8, limit: usize) -> Result<Vec<u16>, u32> {
        if text.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        match self {
            Self::Wide => {
                let mut value = Vec::new();
                for i in 0..=limit {
                    let unit = text.cast::<u16>().add(i).read_unaligned();
                    if unit == 0 {
                        return Ok(value);
                    }
                    value.push(unit);
                }
            }
            Self::Ansi => {
                for i in 0..=limit * 3 {
                    if text.add(i).read_unaligned() == 0 {
                        let bytes = std::slice::from_raw_parts(text, i);
                        let value: Vec<_> = String::from_utf8_lossy(bytes).encode_utf16().collect();
                        if value.len() <= limit {
                            return Ok(value);
                        }
                        break;
                    }
                }
            }
        }
        Err(ERROR_INVALID_PARAMETER)
    }

    fn append(self, output: &mut Vec<u8>, text: &[u16]) {
        match self {
            Self::Wide => output.extend(text.iter().flat_map(|unit| unit.to_le_bytes())),
            Self::Ansi => output.extend_from_slice(String::from_utf16_lossy(text).as_bytes()),
        }
    }
}

#[derive(Default, Clone, Copy)]
#[repr(C)]
struct RecordHeader {
    length: u32,
    reserved: u32,
    number: u32,
    generated: u32,
    written: u32,
    id: u32,
    ty: u16,
    count: u16,
    category: u16,
    flags: u16,
    closing: u32,
    strings_offset: u32,
    sid_len: u32,
    sid_offset: u32,
    data_len: u32,
    data_offset: u32,
}
const HEADER_SIZE: usize = std::mem::size_of::<RecordHeader>();
const _: () = assert!(HEADER_SIZE == 56);

struct Record {
    ansi: Box<[u8]>,
    wide: Box<[u8]>,
}

impl Record {
    fn bytes(&self, encoding: Encoding) -> &[u8] {
        match encoding {
            Encoding::Ansi => &self.ansi,
            Encoding::Wide => &self.wide,
        }
    }

    fn encode(
        mut header: RecordHeader,
        encoding: Encoding,
        names: &[u16],
        sid: &[u8],
        strings: &[u16],
        data: &[u8],
    ) -> Box<[u8]> {
        let mut bytes = vec![0; HEADER_SIZE];
        encoding.append(&mut bytes, names);
        bytes.resize(bytes.len().next_multiple_of(8), 0);
        header.sid_offset = bytes.len() as u32;
        header.sid_len = sid.len() as u32;
        bytes.extend_from_slice(sid);
        header.strings_offset = bytes.len() as u32;
        encoding.append(&mut bytes, strings);
        header.data_offset = bytes.len() as u32;
        header.data_len = data.len() as u32;
        bytes.extend_from_slice(data);
        bytes.resize(bytes.len().next_multiple_of(4), 0);
        header.length = (bytes.len() + 4) as u32;
        bytes.extend_from_slice(&header.length.to_le_bytes());
        // The header has no padding and the guest and host are little endian.
        unsafe {
            bytes
                .as_mut_ptr()
                .cast::<RecordHeader>()
                .write_unaligned(header)
        };
        bytes.into_boxed_slice()
    }
}

// Handle table IDs are monotonic. Resolve them again on each change because
// an unnamed Event can outlive its closed handle in the sync object cache.
#[derive(PartialEq, Eq)]
struct Watch {
    reader: usize,
    target: usize,
}

impl Watch {
    fn resolve(&self) -> Option<Arc<Event>> {
        handles::get_as::<LogHandle>(self.reader as HANDLE)?;
        handles::get_as::<Event>(self.target as HANDLE)
    }
}

#[derive(Default)]
struct Channel {
    immutable: bool,
    first: u64,
    records: Vec<Record>,
    bytes: usize,
    full: bool,
    watchers: Vec<Watch>,
}

impl Channel {
    // EVENTLOGRECORD numbers are nonzero DWORDs. Keep the full sequence in
    // the channel so clearing the log need not recycle record numbers.
    fn number(&self, index: usize) -> u32 {
        ((self.first + index as u64) % u32::MAX as u64) as u32 + 1
    }

    fn seek(&self, number: u32) -> Option<usize> {
        let modulus = u64::from(u32::MAX);
        let index = (u64::from(number) + modulus - u64::from(self.number(0))) % modulus;
        (number != 0 && index < self.records.len() as u64).then_some(index as usize)
    }

    fn changed(&mut self) -> Vec<Arc<Event>> {
        let mut events = Vec::new();
        self.watchers.retain(|watch| {
            if let Some(event) = watch.resolve() {
                events.push(event);
                return true;
            }
            false
        });
        events
    }
}

#[derive(Default)]
struct Cursor {
    first: u64,
    // A boundary between records. Reversing direction repeats the most
    // recently returned record, as in Wine's test_eventlog_start.
    boundary: Option<usize>,
}

struct LogHandle {
    source: Vec<u16>,
    channel: Arc<Mutex<Channel>>,
    cursor: Mutex<Cursor>,
}

impl KObject for LogHandle {
    fn type_name(&self) -> &'static str {
        "EventLog"
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

fn channel_name(source: &[u16]) -> String {
    let name = String::from_utf16_lossy(source).to_ascii_lowercase();
    match name.as_str() {
        "eventlog" | "system" => return "system".into(),
        "security" | "application" => return name,
        _ => {}
    }

    let registry = super::registry().lock().unwrap();
    configured_channel(&registry.keys, &name)
        .unwrap_or("application")
        .to_owned()
}

// The guest registry stores lowercase full paths. A configured log name
// takes precedence over a matching source under another log.
fn configured_channel<'a, V>(keys: &'a BTreeMap<String, V>, name: &str) -> Option<&'a str> {
    const ROOT: &str = "hklm\\system\\currentcontrolset\\services\\eventlog\\";
    if name.contains('\\') {
        return None;
    }
    if let Some((key, _)) = keys.get_key_value(&format!("{ROOT}{name}")) {
        return key.strip_prefix(ROOT);
    }
    keys.range(ROOT.to_owned()..)
        .map_while(|(key, _)| key.strip_prefix(ROOT))
        .find_map(|entry| {
            let (channel, source) = entry.split_once('\\')?;
            (name == source).then_some(channel)
        })
}

fn open_local(server: &[u16], source: Vec<u16>) -> Result<HANDLE, u32> {
    static CHANNELS: OnceLock<Mutex<HashMap<String, Arc<Mutex<Channel>>>>> = OnceLock::new();
    if server.len() > 255 || source.len() > 255 || server.contains(&0) || source.contains(&0) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !server.is_empty() {
        let server = String::from_utf16_lossy(server);
        let host = server.strip_prefix("\\\\").unwrap_or(&server);
        if host != "."
            && !host.eq_ignore_ascii_case("localhost")
            && !host.eq_ignore_ascii_case(&crate::config::app_config().computer_name)
        {
            return Err(RPC_S_SERVER_UNAVAILABLE);
        }
    }
    let name = channel_name(&source);
    if name == "security" {
        return Err(ERROR_ACCESS_DENIED);
    }
    let channel = CHANNELS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .entry(name)
        .or_default()
        .clone();
    Ok(handles::insert(Arc::new(LogHandle {
        channel,
        source,
        cursor: Mutex::default(),
    })))
}

unsafe fn open(server: *const u8, source: *const u8, encoding: Encoding) -> HANDLE {
    let source = match encoding.read(source, 255) {
        Ok(source) => source,
        Err(e) => return err(e, null_mut()),
    };
    let server = if server.is_null() {
        Vec::new()
    } else {
        match encoding.read(server, 255) {
            Ok(server) => server,
            Err(e) => return err(e, null_mut()),
        }
    };
    open_local(&server, source).unwrap_or_else(|e| err(e, null_mut()))
}

pub unsafe extern "win64" fn OpenEventLogA(server: LPCSTR, source: LPCSTR) -> HANDLE {
    open(server, source, Encoding::Ansi)
}

pub unsafe extern "win64" fn OpenEventLogW(server: LPCWSTR, source: LPCWSTR) -> HANDLE {
    open(server.cast(), source.cast(), Encoding::Wide)
}

pub unsafe extern "win64" fn RegisterEventSourceA(server: LPCSTR, source: LPCSTR) -> HANDLE {
    OpenEventLogA(server, source)
}

pub unsafe extern "win64" fn RegisterEventSourceW(server: LPCWSTR, source: LPCWSTR) -> HANDLE {
    OpenEventLogW(server, source)
}

pub unsafe extern "win64" fn CloseEventLog(handle: HANDLE) -> BOOL {
    if handles::get_as::<LogHandle>(handle).is_none() || !handles::close(handle) {
        return err(ERROR_INVALID_HANDLE, FALSE);
    }
    TRUE
}

pub unsafe extern "win64" fn DeregisterEventSource(handle: HANDLE) -> BOOL {
    CloseEventLog(handle)
}

pub unsafe extern "win64" fn NotifyChangeEventLog(handle: HANDLE, event: HANDLE) -> BOOL {
    let Some(reader) = handles::get_as::<LogHandle>(handle) else {
        return err(ERROR_INVALID_HANDLE, FALSE);
    };
    if handles::get_as::<Event>(event).is_none() {
        return err(ERROR_INVALID_HANDLE, FALSE);
    }
    let mut channel = reader.channel.lock().unwrap();
    if channel.immutable {
        return err(ERROR_ACCESS_DENIED, FALSE);
    }
    channel.watchers.retain(|watch| watch.resolve().is_some());
    let watch = Watch {
        reader: handle as usize,
        target: event as usize,
    };
    if !channel.watchers.contains(&watch) {
        channel.watchers.push(watch);
    }
    TRUE
}

unsafe fn clear(handle: HANDLE, name: *const u8, wide: bool) -> BOOL {
    let Some(log) = handles::get_as::<LogHandle>(handle) else {
        return err(ERROR_INVALID_HANDLE, FALSE);
    };
    let events = {
        let mut channel = log.channel.lock().unwrap();
        if channel.immutable {
            return err(ERROR_ACCESS_DENIED, FALSE);
        }
        if !name.is_null() {
            if let Err(code) = backup::save(&channel, name, wide) {
                return err(code, FALSE);
            }
        }
        channel.first += channel.records.len() as u64;
        channel.records.clear();
        channel.full = false;
        channel.bytes = 0;
        channel.changed()
    };
    for event in events {
        event.set();
    }
    TRUE
}

pub unsafe extern "win64" fn ClearEventLogA(handle: HANDLE, backup: LPCSTR) -> BOOL {
    clear(handle, backup, false)
}

pub unsafe extern "win64" fn ClearEventLogW(handle: HANDLE, backup: LPCWSTR) -> BOOL {
    clear(handle, backup.cast(), true)
}

pub unsafe extern "win64" fn GetEventLogInformation(
    handle: HANDLE,
    level: u32,
    buffer: *mut c_void,
    size: u32,
    needed: *mut u32,
) -> BOOL {
    if level != 0 {
        return err(ERROR_INVALID_LEVEL, FALSE);
    }
    let Some(log) = handles::get_as::<LogHandle>(handle) else {
        return err(ERROR_INVALID_HANDLE, FALSE);
    };
    if buffer.is_null() || needed.is_null() {
        return err(RPC_X_NULL_REF_POINTER, FALSE);
    }
    needed.write_unaligned(4);
    if size < 4 {
        return err(ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    let full = log.channel.lock().unwrap().full;
    buffer.cast::<u32>().write_unaligned(u32::from(full));
    TRUE
}

unsafe fn query(handle: HANDLE, out: *mut u32, value: impl FnOnce(&Channel) -> u32) -> BOOL {
    if out.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Some(log) = handles::get_as::<LogHandle>(handle) else {
        return err(ERROR_INVALID_HANDLE, FALSE);
    };
    let answer = value(&log.channel.lock().unwrap());
    out.write_unaligned(answer);
    TRUE
}

pub unsafe extern "win64" fn GetNumberOfEventLogRecords(handle: HANDLE, out: *mut u32) -> BOOL {
    query(handle, out, |log| log.records.len() as u32)
}

pub unsafe extern "win64" fn GetOldestEventLogRecord(handle: HANDLE, out: *mut u32) -> BOOL {
    query(handle, out, |log| {
        if log.records.is_empty() {
            0
        } else {
            log.number(0)
        }
    })
}

impl LogHandle {
    fn append(
        &self,
        mut header: RecordHeader,
        sid: &[u8],
        strings: &[u16],
        data: &[u8],
    ) -> Result<Vec<Arc<Event>>, u32> {
        let mut names = self.source.clone();
        names.push(0);
        names.extend(crate::config::app_config().computer_name.encode_utf16());
        names.push(0);

        let mut channel = self.channel.lock().unwrap();
        if channel.immutable {
            return Err(ERROR_ACCESS_DENIED);
        }
        if channel.full {
            return Err(ERROR_LOG_FILE_FULL);
        }
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as u32;
        header.generated = time;
        header.written = time;
        header.number = channel.number(channel.records.len());
        let record = Record {
            ansi: Record::encode(header, Encoding::Ansi, &names, sid, strings, data),
            wide: Record::encode(header, Encoding::Wide, &names, sid, strings, data),
        };
        // Every accepted record must fit in one ReadEventLog call in either encoding.
        if record.ansi.len().max(record.wide.len()) > MAX_READ {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if record.wide.len() > LOG_CAPACITY - channel.bytes {
            channel.full = true;
            return Err(ERROR_LOG_FILE_FULL);
        }
        channel.bytes += record.wide.len();
        channel.full = channel.bytes == LOG_CAPACITY;
        channel.records.push(record);
        Ok(channel.changed())
    }

    fn read(
        &self,
        encoding: Encoding,
        seek: bool,
        backwards: bool,
        offset: u32,
        capacity: usize,
    ) -> Result<Vec<u8>, ReadError> {
        let channel = self.channel.lock().unwrap();
        let mut cursor = self.cursor.lock().unwrap();
        let initial = if backwards { channel.records.len() } else { 0 };
        let mut boundary = if seek {
            channel.seek(offset).ok_or(ReadError::BadOffset)? + usize::from(backwards)
        } else if cursor.first == channel.first {
            cursor.boundary.unwrap_or(initial)
        } else {
            initial
        };

        let mut output = Vec::new();
        while let Some(index) = boundary.checked_sub(usize::from(backwards)) {
            let Some(record) = channel.records.get(index) else {
                break;
            };
            let bytes = record.bytes(encoding);
            if bytes.len() > capacity - output.len() {
                if output.is_empty() {
                    return Err(ReadError::Insufficient(bytes.len() as u32));
                }
                break;
            }
            output.extend_from_slice(bytes);
            boundary = if backwards { index } else { index + 1 };
        }
        if output.is_empty() {
            return Err(ReadError::End);
        }
        // An unsuccessful size probe or seek must not consume a record.
        cursor.first = channel.first;
        cursor.boundary = Some(boundary);
        Ok(output)
    }
}

// A missing encoding denotes an array of counted UNICODE_STRING pointers
// for the native client. Both clients append through the same checked path.
unsafe fn report(
    handle: HANDLE,
    ty: u16,
    category: u16,
    id: u32,
    sid: *mut c_void,
    count: u16,
    data_len: u32,
    strings: *const *const u8,
    data: *mut c_void,
    encoding: Option<Encoding>,
) -> Result<(), u32> {
    let Some(log) = handles::get_as::<LogHandle>(handle) else {
        return Err(ERROR_INVALID_HANDLE);
    };
    if !matches!(ty, 0 | 1 | 2 | 4 | 8 | 16) {
        // Windows 7 behavior for an invalid type, exercised by test_readwrite.
        return Err(ERROR_CRC);
    }
    if data_len > MAX_RAW_DATA
        || (count != 0
            && (strings.is_null()
                || inaccessible(strings as usize, usize::from(count) * 8, false).is_some()))
        || (data_len != 0
            && (data.is_null() || inaccessible(data as usize, data_len as usize, false).is_some()))
        || (encoding.is_none()
            && ((count == 0 && !strings.is_null()) || (data_len == 0 && !data.is_null())))
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let sid = if sid.is_null() {
        Vec::new()
    } else {
        access::read_sid(sid.cast())?
    };
    let mut inserts = Vec::new();
    for i in 0..usize::from(count) {
        let string = strings.add(i).read_unaligned();
        let value = if let Some(encoding) = encoding {
            encoding.read(string, MAX_INSERT_UNITS)?
        } else {
            let value =
                policy::unicode_units(string as usize).map_err(|_| ERROR_INVALID_PARAMETER)?;
            // The record stores NUL-separated text. Embedded NULs cannot
            // be represented without silently changing the insertion count.
            if value.len() > MAX_INSERT_UNITS || value.contains(&0) {
                return Err(ERROR_INVALID_PARAMETER);
            }
            value
        };
        inserts.extend(value);
        inserts.push(0);
        if inserts.len() > MAX_READ / 2 {
            return Err(ERROR_INVALID_PARAMETER);
        }
    }
    let mut raw = vec![0; data_len as usize];
    if !raw.is_empty() && !crate::crash::safe_read(data as u64, &mut raw) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let header = RecordHeader {
        reserved: 0x654c_664c, // ELF_LOG_SIGNATURE
        ty,
        count,
        category,
        id,
        ..RecordHeader::default()
    };
    for event in log.append(header, &sid, &inserts, &raw)? {
        event.set();
    }
    Ok(())
}

pub unsafe extern "win64" fn ReportEventA(
    handle: HANDLE,
    ty: u16,
    category: u16,
    id: u32,
    sid: *mut c_void,
    count: u16,
    data_len: u32,
    strings: *const LPCSTR,
    data: *mut c_void,
) -> BOOL {
    report(
        handle,
        ty,
        category,
        id,
        sid,
        count,
        data_len,
        strings,
        data,
        Some(Encoding::Ansi),
    )
    .map_or_else(|e| err(e, FALSE), |_| TRUE)
}

pub unsafe extern "win64" fn ReportEventW(
    handle: HANDLE,
    ty: u16,
    category: u16,
    id: u32,
    sid: *mut c_void,
    count: u16,
    data_len: u32,
    strings: *const LPCWSTR,
    data: *mut c_void,
) -> BOOL {
    report(
        handle,
        ty,
        category,
        id,
        sid,
        count,
        data_len,
        strings.cast(),
        data,
        Some(Encoding::Wide),
    )
    .map_or_else(|e| err(e, FALSE), |_| TRUE)
}

// Native event-log client signatures follow undocelfapi.h. The local
// implementation uses the MS-EVEN 3.1.4 register, report and deregister
// contracts without the RPC envelope. Native calls preserve LastError.
const STATUS_CRC_ERROR: NTSTATUS = 0xc000_003fu32 as NTSTATUS;
const STATUS_LOG_FILE_FULL: NTSTATUS = 0xc000_0188u32 as NTSTATUS;
const RPC_NT_SERVER_UNAVAILABLE: NTSTATUS = 0xc002_0017u32 as NTSTATUS;

pub unsafe extern "win64" fn ElfRegisterEventSourceW(
    server: *const u8,
    source: *const u8,
    out: *mut HANDLE,
) -> NTSTATUS {
    if out.is_null() || inaccessible(out as usize, 8, true).is_some() {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(null_mut());
    let Ok(source) = policy::unicode_units(source as usize) else {
        return STATUS_INVALID_PARAMETER;
    };
    let server = if server.is_null() {
        Vec::new()
    } else {
        match policy::unicode_units(server as usize) {
            Ok(server) => server,
            Err(status) => return status,
        }
    };
    match open_local(&server, source) {
        Ok(handle) => {
            out.write_unaligned(handle);
            STATUS_SUCCESS
        }
        Err(ERROR_ACCESS_DENIED) => STATUS_ACCESS_DENIED,
        Err(RPC_S_SERVER_UNAVAILABLE) => RPC_NT_SERVER_UNAVAILABLE,
        Err(_) => STATUS_INVALID_PARAMETER,
    }
}

pub unsafe extern "win64" fn ElfDeregisterEventSource(handle: HANDLE) -> NTSTATUS {
    if handles::get_as::<LogHandle>(handle).is_none() || !handles::close(handle) {
        STATUS_INVALID_HANDLE
    } else {
        STATUS_SUCCESS
    }
}

pub unsafe extern "win64" fn ElfReportEventW(
    handle: HANDLE,
    ty: u16,
    category: u16,
    id: u32,
    sid: *mut c_void,
    count: u16,
    data_len: u32,
    strings: *const *const u8,
    data: *mut c_void,
    _flags: u16,
    _record_number: *mut u32,
    _time_written: *mut u32,
) -> NTSTATUS {
    // MS-EVEN 3.1.4 ElfrReportEventW (opnum 11) requires the server
    // to ignore the final three arguments. The log assigns both fields.
    match report(
        handle, ty, category, id, sid, count, data_len, strings, data, None,
    ) {
        Ok(()) => STATUS_SUCCESS,
        Err(ERROR_INVALID_HANDLE) => STATUS_INVALID_HANDLE,
        Err(ERROR_CRC) => STATUS_CRC_ERROR,
        Err(ERROR_LOG_FILE_FULL) => STATUS_LOG_FILE_FULL,
        Err(_) => STATUS_INVALID_PARAMETER,
    }
}

enum ReadError {
    BadOffset,
    End,
    Insufficient(u32),
}

unsafe fn read(
    handle: HANDLE,
    flags: u32,
    offset: u32,
    buffer: *mut c_void,
    capacity: u32,
    read: *mut u32,
    needed: *mut u32,
    encoding: Encoding,
) -> BOOL {
    // Exactly one of SEQUENTIAL / SEEK and one of FORWARDS / BACKWARDS.
    if !matches!(flags, 5 | 6 | 9 | 10)
        || buffer.is_null()
        || read.is_null()
        || needed.is_null()
        || capacity as usize > MAX_READ
    {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Some(log) = handles::get_as::<LogHandle>(handle) else {
        return err(ERROR_INVALID_HANDLE, FALSE);
    };
    match log.read(
        encoding,
        flags & 2 != 0,
        flags & 8 != 0,
        offset,
        capacity as usize,
    ) {
        Ok(output) => {
            ptr::copy_nonoverlapping(output.as_ptr(), buffer.cast(), output.len());
            read.write_unaligned(output.len() as u32);
            needed.write_unaligned(0);
            TRUE
        }
        Err(ReadError::Insufficient(size)) => {
            read.write_unaligned(0);
            needed.write_unaligned(size);
            err(ERROR_INSUFFICIENT_BUFFER, FALSE)
        }
        Err(ReadError::BadOffset) => err(ERROR_INVALID_PARAMETER, FALSE),
        Err(ReadError::End) => err(ERROR_HANDLE_EOF, FALSE),
    }
}

pub unsafe extern "win64" fn ReadEventLogA(
    handle: HANDLE,
    flags: u32,
    offset: u32,
    buffer: *mut c_void,
    capacity: u32,
    bytes_read: *mut u32,
    needed: *mut u32,
) -> BOOL {
    read(
        handle,
        flags,
        offset,
        buffer,
        capacity,
        bytes_read,
        needed,
        Encoding::Ansi,
    )
}

pub unsafe extern "win64" fn ReadEventLogW(
    handle: HANDLE,
    flags: u32,
    offset: u32,
    buffer: *mut c_void,
    capacity: u32,
    bytes_read: *mut u32,
    needed: *mut u32,
) -> BOOL {
    read(
        handle,
        flags,
        offset,
        buffer,
        capacity,
        bytes_read,
        needed,
        Encoding::Wide,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error;
    use std::ptr::null;

    fn independent_log() -> HANDLE {
        handles::insert(Arc::new(LogHandle {
            source: "Test".encode_utf16().collect(),
            channel: Arc::default(),
            cursor: Mutex::default(),
        }))
    }

    fn odd_wide(text: &str) -> Vec<u8> {
        let mut bytes = vec![0xcd];
        bytes.extend(text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
        bytes
    }

    fn dword(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    unsafe fn simple_report(handle: HANDLE, id: u32) -> BOOL {
        ReportEventA(handle, 4, 0, id, null_mut(), 0, 0, null(), null_mut())
    }

    #[test]
    fn eventlog_exports_match_win64_signatures() {
        macro_rules! check {
            ($signature:ty, $($name:ident),+) => {
                $(
                    let function: $signature = $name;
                    let entry = crate::advapi32::EXPORTS.iter().find(|entry| entry.name == stringify!($name)).unwrap();
                    assert_eq!(entry.ptr.0, function as *const (), "{}", entry.name);
                )+
            };
        }
        check!(
            unsafe extern "win64" fn(*const u8, *const u8, *mut HANDLE) -> NTSTATUS,
            ElfRegisterEventSourceW
        );
        check!(
            unsafe extern "win64" fn(HANDLE) -> NTSTATUS,
            ElfDeregisterEventSource
        );
        check!(
            unsafe extern "win64" fn(
                HANDLE,
                u16,
                u16,
                u32,
                *mut c_void,
                u16,
                u32,
                *const *const u8,
                *mut c_void,
                u16,
                *mut u32,
                *mut u32,
            ) -> NTSTATUS,
            ElfReportEventW
        );
        check!(
            unsafe extern "win64" fn(LPCSTR, LPCSTR) -> HANDLE,
            OpenEventLogA,
            RegisterEventSourceA
        );
        check!(
            unsafe extern "win64" fn(LPCWSTR, LPCWSTR) -> HANDLE,
            OpenEventLogW,
            RegisterEventSourceW
        );
        check!(
            unsafe extern "win64" fn(HANDLE) -> BOOL,
            CloseEventLog,
            DeregisterEventSource
        );
        check!(
            unsafe extern "win64" fn(HANDLE, LPCSTR) -> BOOL,
            ClearEventLogA
        );
        check!(
            unsafe extern "win64" fn(HANDLE, LPCWSTR) -> BOOL,
            ClearEventLogW
        );
        check!(
            unsafe extern "win64" fn(HANDLE, HANDLE) -> BOOL,
            NotifyChangeEventLog
        );
        check!(
            unsafe extern "win64" fn(HANDLE, *mut u32) -> BOOL,
            GetOldestEventLogRecord,
            GetNumberOfEventLogRecords
        );
        check!(
            unsafe extern "win64" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> BOOL,
            GetEventLogInformation
        );
        check!(
            unsafe extern "win64" fn(
                HANDLE,
                u32,
                u32,
                *mut c_void,
                u32,
                *mut u32,
                *mut u32,
            ) -> BOOL,
            ReadEventLogA,
            ReadEventLogW
        );
        check!(
            unsafe extern "win64" fn(
                HANDLE,
                u16,
                u16,
                u32,
                *mut c_void,
                u16,
                u32,
                *const LPCSTR,
                *mut c_void,
            ) -> BOOL,
            ReportEventA
        );
        check!(
            unsafe extern "win64" fn(
                HANDLE,
                u16,
                u16,
                u32,
                *mut c_void,
                u16,
                u32,
                *const LPCWSTR,
                *mut c_void,
            ) -> BOOL,
            ReportEventW
        );
    }

    #[test]
    fn native_event_handles_use_counted_names_and_preserve_last_error() {
        unsafe {
            let mut slots = [0xcdu8; 26];
            let src = slots.as_mut_ptr().add(1);
            let out = src.add(16).cast::<HANDLE>();
            let set = |s: &[u8]| {
                let len = (s.len() - 3) as u16;
                src.cast::<u16>().write_unaligned(len);
                src.add(2).cast::<u16>().write_unaligned(len);
                src.add(8)
                    .cast::<*const u8>()
                    .write_unaligned(s.as_ptr().add(1));
            };
            crate::teb::set_last_error(0xace);
            assert_eq!(
                ElfRegisterEventSourceW(null(), null(), out),
                STATUS_INVALID_PARAMETER
            );
            assert!(out.read_unaligned().is_null());
            let remote = odd_wide("OfflineEventSourceServer");
            set(&remote);
            assert_eq!(
                ElfRegisterEventSourceW(src, src, out),
                RPC_NT_SERVER_UNAVAILABLE
            );
            let denied = odd_wide("Security");
            set(&denied);
            assert_eq!(
                ElfRegisterEventSourceW(null(), src, out),
                STATUS_ACCESS_DENIED
            );
            let mut text = odd_wide("Native source");
            set(&text);
            let last = text.len() - 2;
            text[last] = b'!';
            assert_eq!(ElfRegisterEventSourceW(null(), src, out), STATUS_SUCCESS);
            let handle = out.read_unaligned();
            assert!(!handle.is_null());
            let log = handles::get_as::<LogHandle>(handle).unwrap();
            assert_eq!(String::from_utf16(&log.source).unwrap(), "Native source");
            assert_eq!(ElfDeregisterEventSource(handle), STATUS_SUCCESS);
            assert_eq!(ElfDeregisterEventSource(handle), STATUS_INVALID_HANDLE);
            assert_eq!(last_error(), 0xace);
            assert_eq!((slots[0], slots[25]), (0xcd, 0xcd));
        }
    }

    #[test]
    fn native_report_checks_unicode_lengths_and_keeps_reserved_fields_unchanged() {
        unsafe {
            let log = independent_log();
            let mut raw = [0x67u8; 34];
            let text = raw.as_mut_ptr().add(1);
            let table = text.add(16).cast::<*const u8>();
            let number = text.add(24).cast::<u32>();
            let time = number.add(1);
            let mut bytes = odd_wide("Ω");
            bytes[3] = b'!';
            text.add(2).cast::<u16>().write_unaligned(2);
            text.add(8)
                .cast::<*const u8>()
                .write_unaligned(bytes.as_ptr().add(1));
            table.write_unaligned(text);
            let mut binary = [1u8, 3, 5];
            let data = binary.as_mut_ptr().cast();
            let emit = |h, ty, sid, count, len, strings, data| {
                ElfReportEventW(
                    h, ty, 9, 0x4567, sid, count, len, strings, data, 0, number, time,
                )
            };
            crate::teb::set_last_error(0x76);
            for size in [1, 4] {
                text.cast::<u16>().write_unaligned(size);
                assert_eq!(
                    emit(log, 4, null_mut(), 1, 3, table, data),
                    STATUS_INVALID_PARAMETER
                );
            }
            text.cast::<u16>().write_unaligned(2);
            assert_eq!(
                emit(null_mut(), 4, null_mut(), 1, 3, table, data),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                emit(log, 3, null_mut(), 1, 3, table, data),
                STATUS_CRC_ERROR
            );
            assert_eq!(
                emit(log, 4, null_mut(), 1, 0, table, data),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                emit(log, 4, null_mut(), 0, 3, table, data),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                emit(log, 4, null_mut(), 1, 3, null(), data),
                STATUS_INVALID_PARAMETER
            );
            let mut bad_sid = [1u8, 16, 0, 0, 0, 0, 0, 0];
            assert_eq!(
                emit(log, 4, bad_sid.as_mut_ptr().cast(), 1, 3, table, data),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(emit(log, 4, null_mut(), 1, 3, table, data), STATUS_SUCCESS);
            assert_eq!(last_error(), 0x76);
            bytes.fill(0);
            binary.fill(0);
            assert_eq!(number.read_unaligned(), 0x67676767);
            assert_eq!(time.read_unaligned(), 0x67676767);
            assert_eq!((raw[0], raw[33]), (0x67, 0x67));
            let mut record = [0u8; 256];
            let (mut used, mut need) = (0u32, 0u32);
            assert_eq!(
                ReadEventLogW(
                    log,
                    5,
                    0,
                    record.as_mut_ptr().cast(),
                    256,
                    &mut used,
                    &mut need
                ),
                TRUE
            );
            assert_eq!(used, dword(&record, 0));
            assert_eq!(dword(&record, 20), 0x4567);
            let off = dword(&record, 36) as usize;
            assert_eq!(&record[off..off + 4], &[0xa9, 3, 0, 0]);
            let off = dword(&record, 52) as usize;
            assert_eq!(&record[off..off + 3], &[1, 3, 5]);
            assert_eq!(ElfDeregisterEventSource(log), STATUS_SUCCESS);
        }
    }

    #[test]
    fn eventlog_unaligned_report_is_owned_and_readable_in_both_encodings() {
        unsafe {
            let source = odd_wide("Source Ω");
            let writer = RegisterEventSourceW(null(), source.as_ptr().add(1).cast());
            let reader = OpenEventLogA(c"".as_ptr().cast(), c"application".as_ptr().cast());
            assert!(!writer.is_null() && !reader.is_null() && writer != reader);
            assert_eq!(ClearEventLogW(reader, null()), TRUE);

            let mut string = odd_wide("🚪 入");
            let mut array = [0xcdu8; 18];
            let strings = array.as_mut_ptr().add(1).cast::<LPCWSTR>();
            strings.write_unaligned(string.as_ptr().add(1).cast());
            strings
                .add(1)
                .write_unaligned(string.as_ptr().add(string.len() - 2).cast());
            let mut sid = [0xccu8, 1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
            let mut raw = [0xccu8, 0x41, 0, 0x80, 0xff, 0];
            assert_eq!(
                ReportEventW(
                    writer,
                    2,
                    0xabcd,
                    0x8123_abcd,
                    sid.as_mut_ptr().add(1).cast(),
                    2,
                    5,
                    strings,
                    raw.as_mut_ptr().add(1).cast()
                ),
                TRUE
            );
            assert_eq!(DeregisterEventSource(writer), TRUE);
            assert_eq!(DeregisterEventSource(writer), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            string.fill(0);
            sid.fill(0);
            raw.fill(0);
            let mut numbers = [0xcdu8; 10];
            let read = numbers.as_mut_ptr().add(1).cast::<u32>();
            let needed = numbers.as_mut_ptr().add(5).cast::<u32>();
            assert_eq!(GetNumberOfEventLogRecords(reader, read), TRUE);
            assert_eq!(read.read_unaligned(), 1);
            assert_eq!(GetOldestEventLogRecord(reader, read), TRUE);
            let number = read.read_unaligned();
            assert_ne!(number, 0);

            let mut bytes = [0xcdu8; 1024];
            let out = bytes.as_mut_ptr().add(1).cast();
            assert_eq!(ReadEventLogW(reader, 5, 42, out, 56, read, needed), FALSE);
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert!(bytes.iter().all(|&x| x == 0xcd));
            let length = needed.read_unaligned();
            assert_eq!(read.read_unaligned(), 0);
            assert!((60..1023).contains(&length));
            assert_eq!(
                ReadEventLogW(reader, 5, 77, out, length, read, needed),
                TRUE
            );
            assert_eq!(
                (read.read_unaligned(), needed.read_unaligned()),
                (length, 0)
            );
            assert_eq!(
                (numbers[0], numbers[9], bytes[0], bytes[1 + length as usize]),
                (0xcd, 0xcd, 0xcd, 0xcd)
            );
            let record = &bytes[1..=length as usize];
            assert_eq!(dword(record, 0), length);
            assert_eq!(dword(record, record.len() - 4), length);
            assert_eq!(dword(record, 4), 0x654c664c);
            assert_eq!(dword(record, 8), number);
            assert_ne!(dword(record, 12), 0);
            assert_eq!(dword(record, 12), dword(record, 16));
            assert_eq!(dword(record, 20), 0x8123_abcd);
            assert_eq!(dword(record, 24), 0x0002_0002);
            assert_eq!(dword(record, 28), 0xabcd);
            assert_eq!(dword(record, 32), 0);
            let names = odd_wide(&format!(
                "Source Ω\0{}",
                crate::config::app_config().computer_name
            ));
            assert!(record[56..].starts_with(&names[1..]));
            let sid_at = dword(record, 44) as usize;
            assert_eq!(dword(record, 40), 12);
            assert_eq!(
                &record[sid_at..sid_at + 12],
                &[1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0]
            );
            let strings_at = dword(record, 36) as usize;
            assert_eq!(strings_at, sid_at + 12);
            let data_at = dword(record, 52) as usize;
            assert_eq!(&record[strings_at..data_at], &odd_wide("🚪 入\0")[1..]);
            assert_eq!(dword(record, 48), 5);
            assert_eq!(&record[data_at..data_at + 5], &[0x41, 0, 0x80, 0xff, 0]);

            assert_eq!(
                ReadEventLogA(reader, 6, number, out, 1000, read, needed),
                TRUE
            );
            let ansi = &bytes[1..=read.read_unaligned() as usize];
            assert!(ansi[56..].starts_with("Source Ω\0".as_bytes()));
            assert_eq!(
                &ansi[dword(ansi, 36) as usize..dword(ansi, 52) as usize],
                "🚪 入\0\0".as_bytes()
            );
            assert_eq!(ClearEventLogA(reader, null()), TRUE);
            assert_eq!(GetNumberOfEventLogRecords(reader, read), TRUE);
            assert_eq!(read.read_unaligned(), 0);
            assert_eq!(CloseEventLog(reader), TRUE);
        }
    }

    #[test]
    fn eventlog_seek_direction_retry_and_complete_record_batches() {
        unsafe {
            let log = independent_log();
            let mut bytes = [0xcdu8; 1024];
            let out = bytes.as_mut_ptr().add(1).cast();
            let (mut read, mut needed) = (111, 222);
            assert_eq!(
                ReadEventLogA(log, 5, 0, out, 1000, &mut read, &mut needed),
                FALSE
            );
            assert_eq!(last_error(), ERROR_HANDLE_EOF);
            assert_eq!((read, needed), (111, 222));
            for id in 10..14 {
                assert_eq!(simple_report(log, id), TRUE);
            }
            assert_eq!(
                ReadEventLogA(log, 5, 99, out, 0, &mut read, &mut needed),
                FALSE
            );
            let one = needed;
            assert!(one > 56 && one < 250);
            assert_eq!(
                ReadEventLogA(log, 5, 99, out, 3 * one - 1, &mut read, &mut needed),
                TRUE
            );
            assert_eq!((read, needed), (2 * one, 0));
            assert_eq!(dword(&bytes, 21), 10);
            assert_eq!(dword(&bytes, 21 + one as usize), 11);
            assert_eq!(bytes[1 + read as usize], 0xcd);
            assert_eq!(
                ReadEventLogA(log, 9, 0, out, one, &mut read, &mut needed),
                TRUE
            );
            assert_eq!(dword(&bytes, 21), 11);
            for bad in [0, 5, u32::MAX] {
                assert_eq!(
                    ReadEventLogA(log, 6, bad, out, one, &mut read, &mut needed),
                    FALSE
                );
                assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            }
            assert_eq!(
                ReadEventLogA(log, 9, 500, out, one, &mut read, &mut needed),
                TRUE
            );
            assert_eq!(dword(&bytes, 21), 10);
            assert_eq!(
                ReadEventLogA(log, 10, 4, out, one, &mut read, &mut needed),
                TRUE
            );
            assert_eq!(dword(&bytes, 21), 13);
            assert_eq!(
                ReadEventLogA(log, 9, 0, out, one, &mut read, &mut needed),
                TRUE
            );
            assert_eq!(dword(&bytes, 21), 12);
            assert_eq!(ClearEventLogW(log, null()), TRUE);
            assert_eq!(simple_report(log, 77), TRUE);
            assert_eq!(
                ReadEventLogA(log, 5, 0, out, one, &mut read, &mut needed),
                TRUE
            );
            assert_eq!(dword(&bytes, 9), 5);
            assert_eq!(dword(&bytes, 21), 77);
            assert_eq!(CloseEventLog(log), TRUE);
        }
    }

    #[test]
    fn eventlog_validation_does_not_write_or_consume_unrelated_handles() {
        unsafe {
            let log = independent_log();
            let mut storage = [0xcdu8; 32];
            let out = storage.as_mut_ptr().add(1).cast::<u32>();
            let needed = storage.as_mut_ptr().add(5).cast::<u32>();
            let buffer = storage.as_mut_ptr().add(9).cast();
            assert!(OpenEventLogA(c"other".as_ptr().cast(), null()).is_null());
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert!(
                RegisterEventSourceA(c"other".as_ptr().cast(), c"Test".as_ptr().cast()).is_null()
            );
            assert_eq!(last_error(), RPC_S_SERVER_UNAVAILABLE);
            assert!(OpenEventLogW(null(), odd_wide("Security").as_ptr().add(1).cast()).is_null());
            assert_eq!(last_error(), ERROR_ACCESS_DENIED);
            assert_eq!(
                GetEventLogInformation(null_mut(), 1, null_mut(), 0, null_mut()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_LEVEL);
            assert_eq!(
                GetEventLogInformation(null_mut(), 0, null_mut(), 0, null_mut()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(GetEventLogInformation(log, 0, null_mut(), 0, needed), FALSE);
            assert_eq!(last_error(), RPC_X_NULL_REF_POINTER);
            assert_eq!(GetOldestEventLogRecord(null_mut(), null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(GetNumberOfEventLogRecords(null_mut(), out), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            for flags in [0, 1, 2, 3, 4, 7, 8, 11, 12, 13, 14, 15, 21] {
                assert_eq!(ReadEventLogW(log, flags, 0, buffer, 12, out, needed), FALSE);
                assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            }
            assert_eq!(ReadEventLogW(log, 5, 0, null_mut(), 0, out, needed), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                ReadEventLogW(null_mut(), 5, 0, buffer, 12, out, needed),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert!(storage.iter().all(|&x| x == 0xcd));
            assert_eq!(GetEventLogInformation(log, 0, buffer, 3, needed), FALSE);
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(needed.read_unaligned(), 4);
            assert_eq!(buffer.cast::<u32>().read_unaligned(), 0xcdcd_cdcd);
            assert_eq!(GetEventLogInformation(log, 0, buffer, 8, needed), TRUE);
            assert_eq!(buffer.cast::<u32>().read_unaligned(), 0);
            assert_eq!((storage[8], storage[13]), (0, 0xcd));

            assert_eq!(
                ReportEventA(log, 4, 0, 1, null_mut(), 1, 0, null(), null_mut()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                ReportEventW(log, 4, 0, 1, null_mut(), 0, 1, null(), null_mut()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                ReportEventA(log, 4, 0, 1, null_mut(), 0, u32::MAX, null(), buffer),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                ReportEventW(log, 4, 0, 1, buffer, 0, 0, null(), null_mut()),
                FALSE
            );
            assert_eq!(last_error(), super::super::ERROR_INVALID_SID);
            let missing: LPCSTR = null();
            assert_eq!(
                ReportEventA(log, 1, 0, 1, null_mut(), 1, 0, &missing, null_mut()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                ReportEventA(log, 0x20, 0, 1, null_mut(), 0, 0, null(), null_mut()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_CRC);
            let oversized = vec![65u16; MAX_INSERT_UNITS + 1];
            assert_eq!(
                ReportEventW(
                    log,
                    1,
                    0,
                    1,
                    null_mut(),
                    1,
                    0,
                    &oversized.as_ptr(),
                    null_mut()
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(GetNumberOfEventLogRecords(log, out), TRUE);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(simple_report(log, 1), TRUE);
            assert_eq!(ClearEventLogA(log, c"file.evt".as_ptr().cast()), FALSE);
            assert_eq!(last_error(), crate::types::err::ERROR_PRIVILEGE_NOT_HELD);
            assert_eq!(GetNumberOfEventLogRecords(log, out), TRUE);
            assert_eq!(out.read_unaligned(), 1);
            assert_eq!(CloseEventLog(log), TRUE);
            assert_eq!(CloseEventLog(log), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(simple_report(log, 123), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn eventlog_notify_is_persistent_and_ends_on_close() {
        unsafe {
            let log = independent_log();
            let event = Arc::new(Event::new(false, false, None));
            let target = handles::insert(event.clone());
            assert_eq!(NotifyChangeEventLog(log, log), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(DeregisterEventSource(target), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(NotifyChangeEventLog(log, target), TRUE);
            assert_eq!(NotifyChangeEventLog(log, target), TRUE);
            assert!(!event.try_take());
            let retired = Arc::new(Event::new(false, false, None));
            let retired_handle = handles::insert(retired.clone());
            assert_eq!(NotifyChangeEventLog(log, retired_handle), TRUE);
            assert!(handles::close(retired_handle));
            let held_reader = handles::get_as::<LogHandle>(log).unwrap();
            let other = handles::insert(Arc::new(LogHandle {
                source: vec![65],
                channel: held_reader.channel.clone(),
                cursor: Mutex::default(),
            }));
            assert_eq!(simple_report(other, 1), TRUE);
            assert!(event.try_take());
            assert!(!retired.try_take());
            assert_eq!(ClearEventLogA(other, null()), TRUE);
            assert!(event.try_take());
            assert_eq!(CloseEventLog(log), TRUE);
            assert_eq!(simple_report(other, 2), TRUE);
            assert!(!event.try_take());
            drop(held_reader);
            assert_eq!(CloseEventLog(other), TRUE);
            assert!(handles::close(target));
        }
    }

    #[test]
    fn eventlog_source_aliases_have_independent_readers() {
        unsafe {
            let name = odd_wide("System");
            let log = OpenEventLogW(null(), name.as_ptr().add(1).cast());
            let alias = OpenEventLogA(
                c"\\\\localhost".as_ptr().cast(),
                c"EVENTLOG".as_ptr().cast(),
            );
            assert!(!alias.is_null() && !log.is_null() && log != alias);
            assert_eq!(ClearEventLogA(log, null()), TRUE);
            let input = c"message α".as_ptr().cast();
            assert_eq!(
                ReportEventA(alias, 1, 9, 10, null_mut(), 1, 0, &input, null_mut()),
                TRUE
            );
            assert_eq!(simple_report(log, 11), TRUE);
            let mut bytes = [0u8; 512];
            let out = bytes.as_mut_ptr().cast();
            let (mut read, mut needed) = (0, 0);
            assert_eq!(
                ReadEventLogW(log, 5, 0, out, 56, &mut read, &mut needed),
                FALSE
            );
            assert!(needed > 56 && needed < bytes.len() as u32);
            let one = needed;
            for handle in [log, alias] {
                assert_eq!(
                    ReadEventLogW(handle, 5, 0, out, one, &mut read, &mut needed),
                    TRUE
                );
                assert_eq!(dword(&bytes, 20), 10);
                assert!(bytes[56..].starts_with(&odd_wide("EVENTLOG")[1..]));
                let at = dword(&bytes, 36) as usize;
                assert!(bytes[at..].starts_with(&odd_wide("message α")[1..]));
                assert_eq!(dword(&bytes, 40), 0);
                assert_eq!(dword(&bytes, 44) as usize, at);
            }
            assert_eq!(
                ReadEventLogW(log, 5, 0, out, 512, &mut read, &mut needed),
                TRUE
            );
            assert_eq!(dword(&bytes, 20), 11);
            assert_eq!(ClearEventLogA(log, null()), TRUE);
            assert_eq!(CloseEventLog(log), TRUE);
            assert_eq!(CloseEventLog(alias), TRUE);
        }
    }

    #[test]
    fn eventlog_full_keeps_accepted_records_until_cleared() {
        unsafe {
            let log = independent_log();
            let mut data = vec![0x7bu8; MAX_RAW_DATA as usize];
            let mut count = 0;
            for _ in 0..=LOG_CAPACITY / data.len() {
                if ReportEventA(
                    log,
                    0,
                    0,
                    count,
                    null_mut(),
                    0,
                    MAX_RAW_DATA,
                    null(),
                    data.as_mut_ptr().cast(),
                ) == FALSE
                {
                    break;
                }
                count += 1;
            }
            assert!(count > 0);
            assert_eq!(last_error(), ERROR_LOG_FILE_FULL);
            let (mut full, mut size) = (0u32, 0);
            let info = (&mut full as *mut u32).cast();
            assert_eq!(GetEventLogInformation(log, 0, info, 4, &mut size), TRUE);
            assert_eq!((full, size), (1, 4));
            assert_eq!(simple_report(log, 42), FALSE);
            assert_eq!(last_error(), ERROR_LOG_FILE_FULL);
            let mut stored = 0;
            assert_eq!(GetNumberOfEventLogRecords(log, &mut stored), TRUE);
            assert_eq!(stored, count);
            assert_eq!(ClearEventLogA(log, null()), TRUE);
            assert_eq!(GetEventLogInformation(log, 0, info, 4, &mut size), TRUE);
            assert_eq!(full, 0);
            assert_eq!(simple_report(log, 42), TRUE);
            assert_eq!(CloseEventLog(log), TRUE);
        }
    }

    #[test]
    fn eventlog_registry_routes_only_immediate_sources() {
        let root = r"hklm\system\currentcontrolset\services\eventlog";
        let mut keys = BTreeMap::new();
        for key in [
            r"custom",
            r"custom\sample",
            r"custom\sample\nested",
            r"custom\other",
            r"other",
        ] {
            keys.insert(format!("{root}\\{key}"), ());
        }
        assert_eq!(configured_channel(&keys, "sample"), Some("custom"));
        assert_eq!(configured_channel(&keys, "other"), Some("other"));
        assert_eq!(configured_channel(&keys, "nested"), None);
        assert_eq!(configured_channel(&keys, r"custom\sample"), None);
        assert_eq!(configured_channel(&keys, "unknown"), None);
    }

    #[test]
    fn eventlog_concurrent_reports_assign_one_number_per_completed_record() {
        let handle = independent_log() as usize;
        std::thread::scope(|scope| {
            for worker in 0..4 {
                scope.spawn(move || {
                    for i in 0..12 {
                        assert_eq!(
                            unsafe { simple_report(handle as HANDLE, worker * 12 + i) },
                            TRUE
                        );
                    }
                });
            }
        });
        let mut bytes = vec![0u8; 65536];
        let (mut read, mut needed) = (0, 0);
        unsafe {
            assert_eq!(
                ReadEventLogA(
                    handle as HANDLE,
                    5,
                    0,
                    bytes.as_mut_ptr().cast(),
                    bytes.len() as u32,
                    &mut read,
                    &mut needed
                ),
                TRUE
            );
            assert_eq!(CloseEventLog(handle as HANDLE), TRUE);
        }
        let mut offset = 0;
        let mut ids = Vec::new();
        for number in 1..=48 {
            assert_eq!(dword(&bytes, offset + 8), number);
            ids.push(dword(&bytes, offset + 20));
            offset += dword(&bytes, offset) as usize;
        }
        assert_eq!(offset, read as usize);
        ids.sort_unstable();
        assert!(ids.into_iter().eq(0..48));
    }
}
