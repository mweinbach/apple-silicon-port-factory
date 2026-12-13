//! Immutable snapshots of classic .evt logs. The Win64 ABI and physical
//! layout follow Microsoft BackupEventLog, OpenBackupEventLog, EVENTLOGRECORD,
//! ELF_LOGFILE_HEADER and ELF_EOF_RECORD. There is no host event-log RPC.

use super::{
    Channel, Encoding, LogHandle, Record, RecordHeader, HEADER_SIZE, LOG_CAPACITY, MAX_READ,
    RPC_S_SERVER_UNAVAILABLE,
};
use crate::advapi32::{guest_io as io, TokenObj};
use crate::handles;
use crate::types::{err::*, BOOL, HANDLE, LPCSTR, LPCWSTR};
use std::sync::{Arc, Mutex};

const CORRUPT: u32 = 1500;
const MAGIC: u32 = 0x654c664c;
const HEADER: usize = 48;
const FOOTER: usize = 40;

fn end_marker(begin: u32, end: u32, next: u32, oldest: u32) -> [u32; 10] {
    [
        40,
        0x1111_1111,
        0x2222_2222,
        0x3333_3333,
        0x4444_4444,
        begin,
        end,
        next,
        oldest,
        40,
    ]
}

fn encoded(channel: &Channel) -> Vec<u8> {
    let end = (HEADER + channel.bytes) as u32;
    let first = if channel.records.is_empty() {
        0
    } else {
        channel.number(0)
    };
    let next = channel.number(channel.records.len());
    let words = [
        48,
        MAGIC,
        1,
        1,
        48,
        end,
        next,
        first,
        (LOG_CAPACITY + HEADER + FOOTER) as u32,
        if channel.full { 4 } else { 0 },
        0,
        48,
    ];
    let mut bytes = Vec::with_capacity(end as usize + FOOTER);
    bytes.extend(words.into_iter().flat_map(u32::to_le_bytes));
    for record in &channel.records {
        bytes.extend_from_slice(&record.wide);
    }
    bytes.extend(
        end_marker(48, end, next, first)
            .into_iter()
            .flat_map(u32::to_le_bytes),
    );
    bytes
}

fn dword(bytes: &[u8], at: usize) -> Result<u32, u32> {
    Ok(u32::from_le_bytes(
        bytes.get(at..at + 4).ok_or(CORRUPT)?.try_into().unwrap(),
    ))
}

fn strings(raw: &[u8], offset: usize, mut n: usize) -> Result<Vec<u16>, u32> {
    let mut result = Vec::new();
    if n == 0 {
        return Ok(result);
    }
    if offset % 2 != 0 || offset < HEADER_SIZE {
        return Err(CORRUPT);
    }
    for pair in raw.get(offset..).ok_or(CORRUPT)?.chunks_exact(2) {
        let c = u16::from_le_bytes([pair[0], pair[1]]);
        result.push(c);
        if c == 0 {
            n -= 1;
            if n == 0 {
                return Ok(result);
            }
        }
    }
    Err(CORRUPT)
}

fn field(raw: &[u8], offset: u32, bytes: u32, after: &mut usize) -> Result<Vec<u8>, u32> {
    if bytes == 0 {
        return Ok(Vec::new());
    }
    let start = offset as usize;
    if start < *after {
        return Err(CORRUPT);
    }
    *after = start.checked_add(bytes as usize).ok_or(CORRUPT)?;
    Ok(raw.get(start..*after).ok_or(CORRUPT)?.to_vec())
}

fn decode_record(bytes: &[u8], number: u32) -> Result<Record, u32> {
    if bytes.len() < HEADER_SIZE + 4 || bytes.len() > MAX_READ || bytes.len() % 4 != 0 {
        return Err(CORRUPT);
    }
    let header = unsafe { bytes.as_ptr().cast::<RecordHeader>().read_unaligned() };
    let raw = &bytes[..bytes.len() - 4];
    if header.length as usize != bytes.len()
        || dword(bytes, raw.len())? != header.length
        || header.reserved != MAGIC
        || header.number != number
    {
        return Err(CORRUPT);
    }
    let names = strings(raw, HEADER_SIZE, 2)?;
    let mut after = HEADER_SIZE + names.len() * 2;
    let sid = field(raw, header.sid_offset, header.sid_len, &mut after)?;
    if !sid.is_empty()
        && (sid.len() < 8 || sid[0] != 1 || sid[1] > 15 || sid.len() != 8 + sid[1] as usize * 4)
    {
        return Err(CORRUPT);
    }
    let inserts = strings(raw, header.strings_offset as usize, header.count as usize)?;
    if !inserts.is_empty() {
        if (header.strings_offset as usize) < after {
            return Err(CORRUPT);
        }
        after = header.strings_offset as usize + inserts.len() * 2;
    }
    let data = field(raw, header.data_offset, header.data_len, &mut after)?;
    let ansi = Record::encode(header, Encoding::Ansi, &names, &sid, &inserts, &data);
    if ansi.len() > MAX_READ {
        return Err(CORRUPT);
    }
    Ok(Record {
        wide: bytes.into(),
        ansi,
    })
}
fn decode(bytes: &[u8]) -> Result<Channel, u32> {
    if bytes.starts_with(b"ElfFile\0") {
        return Err(ERROR_NOT_SUPPORTED);
    } // EVTX
    if bytes.len() < HEADER + FOOTER
        || dword(bytes, 0)? != 48
        || dword(bytes, 44)? != 48
        || dword(bytes, 4)? != MAGIC
        || dword(bytes, 8)? != 1
        || dword(bytes, 12)? != 1
    {
        return Err(CORRUPT);
    }
    let flags = dword(bytes, 36)?;
    if flags & 1 != 0 {
        return Err(CORRUPT);
    }
    if flags & 2 != 0 {
        return Err(ERROR_NOT_SUPPORTED);
    } // non-linear, wrapped log
    let begin = dword(bytes, 16)?;
    let end = dword(bytes, 20)?;
    let next = dword(bytes, 24)?;
    let oldest = dword(bytes, 28)?;
    if begin < 48
        || begin > end
        || begin % 4 != 0
        || end % 4 != 0
        || end as usize + FOOTER > bytes.len()
        || next == 0
        || (oldest == 0) != (begin == end)
        || end - begin > LOG_CAPACITY as u32
    {
        return Err(CORRUPT);
    }
    for (i, word) in end_marker(begin, end, next, oldest).into_iter().enumerate() {
        if dword(bytes, end as usize + i * 4)? != word {
            return Err(CORRUPT);
        }
    }
    let mut channel = Channel {
        first: oldest.saturating_sub(1) as u64,
        full: flags & 4 != 0,
        immutable: true,
        ..Default::default()
    };
    let mut at = begin as usize;
    while at < end as usize {
        let size = dword(bytes, at)? as usize;
        if size == 0 || at + size > end as usize {
            return Err(CORRUPT);
        }
        let record = decode_record(&bytes[at..at + size], channel.number(channel.records.len()))?;
        channel.records.push(record);
        channel.bytes += size;
        at += size;
    }
    if !channel.records.is_empty() && next != channel.number(channel.records.len()) {
        return Err(CORRUPT);
    }
    Ok(channel)
}

fn write(channel: &Channel, name: &str) -> Result<(), u32> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let path = io::local_path(name, true)?;
    let bytes = encoded(channel);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                ERROR_ALREADY_EXISTS
            } else {
                io::io_error(e)
            }
        })?;
    // A failed write must never trigger clearing, nor remove or replace a
    // path that may now belong to another caller.
    file.write_all(&bytes)
        .and_then(|_| file.sync_all())
        .map_err(io::io_error)
}

pub(super) unsafe fn save(channel: &Channel, name: *const u8, wide: bool) -> Result<(), u32> {
    if channel.immutable {
        return Err(ERROR_ACCESS_DENIED);
    }
    let name = io::name(name, wide, 32768)?;
    if name.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let effective = TokenObj::resolve(-6isize as HANDLE, 8)?;
    if !effective
        .snapshot()
        .privileges
        .iter()
        .any(|&(luid, attributes)| luid == 17 && attributes & 2 != 0)
    {
        return Err(ERROR_PRIVILEGE_NOT_HELD);
    }
    write(channel, &name)
}

unsafe fn backup(handle: HANDLE, name: *const u8, wide: bool) -> Result<(), u32> {
    let log = handles::get_as::<LogHandle>(handle).ok_or(ERROR_INVALID_HANDLE)?;
    let channel = log.channel.lock().unwrap();
    save(&channel, name, wide)
}

unsafe fn open(server: *const u8, name: *const u8, wide: bool) -> Result<HANDLE, u32> {
    if !server.is_null() {
        let machine = io::name(server, wide, 256)?;
        let host = machine.strip_prefix(r"\\").unwrap_or(&machine);
        if !host.is_empty()
            && host != "."
            && !host.eq_ignore_ascii_case("localhost")
            && !host.eq_ignore_ascii_case(&crate::config::app_config().computer_name)
        {
            return Err(RPC_S_SERVER_UNAVAILABLE);
        }
    }
    let name = io::name(name, wide, 32768)?;
    if !matches!(name.as_bytes(),[drive,b':',b'\\'|b'/',..] if drive.is_ascii_alphabetic()) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let bytes = io::guest_log_input(&name, LOG_CAPACITY + 65536)?;
    let channel = decode(&bytes)?;
    Ok(handles::insert(Arc::new(LogHandle {
        source: Vec::new(),
        channel: Arc::new(Mutex::new(channel)),
        cursor: Mutex::default(),
    })))
}

pub unsafe extern "win64" fn BackupEventLogA(handle: HANDLE, name: LPCSTR) -> BOOL {
    io::boolean(backup(handle, name, false))
}
pub unsafe extern "win64" fn BackupEventLogW(handle: HANDLE, name: LPCWSTR) -> BOOL {
    io::boolean(backup(handle, name.cast(), true))
}
pub unsafe extern "win64" fn OpenBackupEventLogA(server: LPCSTR, name: LPCSTR) -> HANDLE {
    open(server, name, false).unwrap_or_else(|err| super::err(err, std::ptr::null_mut()))
}
pub unsafe extern "win64" fn OpenBackupEventLogW(server: LPCWSTR, name: LPCWSTR) -> HANDLE {
    open(server.cast(), name.cast(), true)
        .unwrap_or_else(|err| super::err(err, std::ptr::null_mut()))
}

#[cfg(test)]
mod tests {
    use super::super::{ClearEventLogA, CloseEventLog, GetNumberOfEventLogRecords};
    use super::*;
    use crate::types::{FALSE, TRUE};
    fn source() -> LogHandle {
        let log = LogHandle {
            source: "Guest source".encode_utf16().collect(),
            channel: Arc::default(),
            cursor: Mutex::default(),
        };
        log.append(
            RecordHeader {
                reserved: MAGIC,
                count: 1,
                id: 42,
                ty: 4,
                ..Default::default()
            },
            &[],
            &"Insert\0".encode_utf16().collect::<Vec<_>>(),
            &[1, 2, 3],
        )
        .unwrap();
        log
    }
    #[test]
    fn classic_evt_round_trip_rejects_corruption() {
        let log = source();
        let channel = log.channel.lock().unwrap();
        let saved = encoded(&channel);
        let backup = decode(&saved).unwrap();
        assert!(backup.immutable);
        assert_eq!(backup.records[0].ansi, channel.records[0].ansi);
        assert_eq!(encoded(&backup), saved);
        for at in [4, 36, HEADER, HEADER + 8, HEADER + 36, saved.len() - 8] {
            let mut corrupt = saved.clone();
            corrupt[at] ^= 1;
            assert_eq!(decode(&corrupt).err(), Some(CORRUPT));
        }
        assert_eq!(decode(b"ElfFile\0").err(), Some(ERROR_NOT_SUPPORTED));
        assert_eq!(decode(&saved[..saved.len() - 1]).err(), Some(CORRUPT));
    }
    #[test]
    fn snapshots_are_read_only_and_never_replace_existing_files() {
        let root = std::env::temp_dir().join(format!(
            "evt-backup-{}-{}",
            std::process::id(),
            crate::types::now_filetime()
        ));
        std::fs::create_dir(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\GuestLog", &root);
        let name = r"Q:\GuestLog\fixture.evt";
        let log = source();
        let channel = log.channel.lock().unwrap();
        write(&channel, name).unwrap();
        assert_eq!(write(&channel, name), Err(ERROR_ALREADY_EXISTS));
        unsafe {
            let path = std::ffi::CString::new(name).unwrap();
            let handle = OpenBackupEventLogA(std::ptr::null(), path.as_ptr().cast());
            assert!(!handle.is_null());
            let mut count = 0;
            assert_eq!(GetNumberOfEventLogRecords(handle, &mut count), TRUE);
            assert_eq!(count, 1);
            assert_eq!(ClearEventLogA(handle, std::ptr::null()), FALSE);
            assert_eq!(GetNumberOfEventLogRecords(handle, &mut count), TRUE);
            assert_eq!(count, 1);
            assert_eq!(CloseEventLog(handle), TRUE);
        }
        std::fs::remove_file(root.join("fixture.evt")).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
