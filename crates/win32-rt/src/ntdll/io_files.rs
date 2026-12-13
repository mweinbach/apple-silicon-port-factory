//! Guest file deletion, byte-range locking, extended attributes and volume
//! label updates.
//!
//! ABI, struct layouts and status conventions verified against Wine 12.0-rc2
//! include/{winternl,winioctl,ntstatus}.h, dlls/ntdll/{ntdll.spec,unix/file.c,
//! unix/syscall.c}, server/{fd,file}.c, dlls/kernelbase/file.c,
//! dlls/kernel32/tests/file.c and dlls/ntdll/tests/{file,directory}.c.
//! Copyright 1993 Erik Bos, 1996, 2000, 2003, 2004 Alexandre Julliard,
//! 2003 Eric Pouech and the Wine project authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Extended attributes live in a process-local store keyed by backing file
//! identity and birth time so guest metadata never mutates host xattrs or
//! file data. Volume label updates target the existing guest virtual volume
//! label in kernel32::file without touching any physical host mount.

use super::{
    nt_path_to_win32,
    registry::{counted, read, writable, write},
    validate_optional_event, win32_file_err_to_ntstatus, STATUS_ACCESS_DENIED,
    STATUS_ACCESS_VIOLATION, STATUS_BUFFER_OVERFLOW, STATUS_BUFFER_TOO_SMALL,
    STATUS_INFO_LENGTH_MISMATCH, STATUS_INVALID_DEVICE_REQUEST, STATUS_INVALID_HANDLE,
    STATUS_INVALID_INFO_CLASS, STATUS_INVALID_PARAMETER, STATUS_NOT_A_DIRECTORY,
    STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY, STATUS_OBJECT_NAME_INVALID,
    STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_PATH_NOT_FOUND, STATUS_OBJECT_TYPE_MISMATCH,
    STATUS_SUCCESS, UNICODE_STRING,
};
use crate::handles;
use crate::kernel32::{file, memory};
use crate::path;
use crate::strings::to_wide_z;
use crate::teb;
use crate::types::{err, FALSE, HANDLE, NTSTATUS};
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::sync::{Arc, Mutex, OnceLock, Weak};

const STATUS_NO_MORE_EAS: NTSTATUS = 0x8000_0012u32 as i32;
const STATUS_INVALID_EA_NAME: NTSTATUS = 0x8000_0013u32 as i32;
const STATUS_EA_LIST_INCONSISTENT: NTSTATUS = 0x8000_0014u32 as i32;
const STATUS_INVALID_EA_FLAG: NTSTATUS = 0x8000_0015u32 as i32;
const STATUS_OBJECT_PATH_SYNTAX_BAD: NTSTATUS = 0xC000_003Bu32 as i32;
const STATUS_SHARING_VIOLATION: NTSTATUS = 0xC000_0043u32 as i32;
const STATUS_EA_TOO_LARGE: NTSTATUS = 0xC000_0050u32 as i32;
const STATUS_NONEXISTENT_EA_ENTRY: NTSTATUS = 0xC000_0051u32 as i32;
const STATUS_NO_EAS_ON_FILE: NTSTATUS = 0xC000_0052u32 as i32;
const STATUS_LOCK_NOT_GRANTED: NTSTATUS = 0xC000_0055u32 as i32;
const STATUS_RANGE_NOT_LOCKED: NTSTATUS = 0xC000_007Eu32 as i32;
const STATUS_INVALID_VOLUME_LABEL: NTSTATUS = 0xC000_0086u32 as i32;
const STATUS_DIRECTORY_NOT_EMPTY: NTSTATUS = 0xC000_0101u32 as i32;
const STATUS_CANCELLED: NTSTATUS = 0xC000_0120u32 as i32;
const STATUS_CANNOT_DELETE: NTSTATUS = 0xC000_0121u32 as i32;

const GENERIC_ALL: u32 = 0x1000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_READ: u32 = 0x8000_0000;
const FILE_READ_DATA: u32 = 0x0000_0001;
const FILE_WRITE_DATA: u32 = 0x0000_0002;
const FILE_READ_EA: u32 = 0x0000_0008;
const FILE_WRITE_EA: u32 = 0x0000_0010;

const LOCK_ACCESS: u32 =
    GENERIC_ALL | GENERIC_READ | GENERIC_WRITE | FILE_READ_DATA | FILE_WRITE_DATA;
const READ_EA_ACCESS: u32 = GENERIC_ALL | GENERIC_READ | FILE_READ_EA;
const WRITE_EA_ACCESS: u32 = GENERIC_ALL | GENERIC_WRITE | FILE_WRITE_EA;
const SET_VOLUME_LABEL_ACCESS: u32 = GENERIC_ALL | GENERIC_WRITE | FILE_WRITE_DATA;

const FILE_NEED_EA: u8 = 0x80;
const MAX_EA_TOTAL_BYTES: usize = 65_535;
const ERROR_LOCK_VIOLATION: u32 = 33;
const ERROR_NOT_LOCKED: u32 = 158;
const ERROR_DIRECTORY: u32 = 267;
const ERROR_INVALID_LABEL: u32 = 1299;
const ERROR_OPERATION_ABORTED: u32 = 995;

type Identity = (u64, u64);
type Birth = std::time::SystemTime;

#[derive(Clone)]
struct EaEntry {
    flags: u8,
    name: Vec<u8>,
    value: Vec<u8>,
}

struct EaRecord {
    birth: Birth,
    entries: Vec<EaEntry>,
}

struct EaCursor {
    owner: Weak<file::FileObj>,
    index: usize,
}

static EA_STORE: OnceLock<Mutex<HashMap<Identity, EaRecord>>> = OnceLock::new();
static EA_CURSORS: OnceLock<Mutex<HashMap<usize, EaCursor>>> = OnceLock::new();

fn ea_store() -> &'static Mutex<HashMap<Identity, EaRecord>> {
    EA_STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn ea_cursors() -> &'static Mutex<HashMap<usize, EaCursor>> {
    EA_CURSORS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn file_identity(f: &file::FileObj) -> Result<(Identity, Birth), NTSTATUS> {
    let meta = f.file().metadata().map_err(|e| {
        let code = e
            .raw_os_error()
            .map(crate::types::errno_to_win32)
            .unwrap_or(err::ERROR_INVALID_FUNCTION);
        file::win32_to_ntstatus(code) as NTSTATUS
    })?;
    // Without a creation timestamp, inode reuse could expose stale EAs.
    let birth = meta.created().map_err(|_| STATUS_NOT_SUPPORTED)?;
    Ok(((meta.dev(), meta.ino()), birth))
}

fn forget_ea_identity(id: Identity) {
    if let Some(store) = EA_STORE.get() {
        store.lock().unwrap().remove(&id);
    }
}

fn lookup_file(handle: HANDLE) -> Result<Arc<file::FileObj>, NTSTATUS> {
    if let Some(f) = file::get_file(handle) {
        Ok(f)
    } else if handles::get(handle).is_some()
        || handle == handles::CURRENT_PROCESS
        || handle == handles::CURRENT_THREAD
    {
        Err(STATUS_OBJECT_TYPE_MISMATCH)
    } else {
        Err(STATUS_INVALID_HANDLE)
    }
}

fn is_protected_file(f: &file::FileObj) -> bool {
    if f.kind != file::FileKind::Disk && f.kind != file::FileKind::Dir {
        return false;
    }
    f.host_path
        .as_deref()
        .is_some_and(path::is_protected_host_remove_or_rename)
        || path::is_protected_fd(f.fd())
}

fn is_guest_fs_file(f: &file::FileObj) -> bool {
    matches!(f.kind, file::FileKind::Disk | file::FileKind::Dir)
        && f.host_path.is_some()
        && !f.win_path.is_empty()
}

unsafe fn write_iosb(iosb: *mut u8, status: NTSTATUS, info: usize) -> NTSTATUS {
    if write(iosb.add(8), &info.to_le_bytes()).is_err()
        || write(iosb, &status.to_le_bytes()).is_err()
    {
        STATUS_ACCESS_VIOLATION
    } else {
        status
    }
}

unsafe fn read_guest_slice(ptr: *const u8, len: usize) -> Result<Vec<u8>, NTSTATUS> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if !memory::guest_io_accessible(ptr as usize, len, false) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut buf = Vec::new();
    buf.try_reserve_exact(len).map_err(|_| STATUS_NO_MEMORY)?;
    buf.resize(len, 0);
    memory::read_guest_io_bytes(ptr, &mut buf).map_err(|_| STATUS_ACCESS_VIOLATION)?;
    Ok(buf)
}

unsafe fn zero_guest_buffer(ptr: *mut u8, len: usize) -> Result<(), NTSTATUS> {
    if len == 0 {
        return Ok(());
    }
    writable(ptr, len)?;
    let zeros = [0u8; 4096];
    let mut done = 0usize;
    while done < len {
        let chunk = (len - done).min(zeros.len());
        write(ptr.add(done), &zeros[..chunk])?;
        done += chunk;
    }
    Ok(())
}

fn strip_nt_dos_prefix(raw: &str) -> Option<&str> {
    if let Some(rest) = raw.strip_prefix(r"\??\").or_else(|| raw.strip_prefix(r"\\?\")) {
        return Some(rest);
    }
    let prefix = r"\DosDevices\";
    if raw.len() >= prefix.len() && raw[..prefix.len()].eq_ignore_ascii_case(prefix) {
        return Some(&raw[prefix.len()..]);
    }
    None
}

unsafe fn resolve_delete_target(object_attributes: *const c_void) -> Result<String, NTSTATUS> {
    let oa = read::<48>(object_attributes.cast())?;
    let length = u32::from_le_bytes(oa[0..4].try_into().unwrap());
    if length != 48 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let root_dir = usize::from_le_bytes(oa[8..16].try_into().unwrap()) as HANDLE;
    let name_ptr = usize::from_le_bytes(oa[16..24].try_into().unwrap()) as *const UNICODE_STRING;
    if name_ptr.is_null() {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    let raw = counted(name_ptr, false)?;

    if !root_dir.is_null() {
        let root = lookup_file(root_dir)?;
        if !is_guest_fs_file(&root) {
            return Err(STATUS_INVALID_DEVICE_REQUEST);
        }
        if raw.starts_with('\\') {
            return Err(STATUS_OBJECT_NAME_INVALID);
        }
        if raw.is_empty() {
            return Ok(root.win_path.clone());
        }
        if root.kind != file::FileKind::Dir {
            return Err(STATUS_NOT_A_DIRECTORY);
        }
        return Ok(format!("{}\\{}", root.win_path.trim_end_matches('\\'), raw));
    }

    if raw.is_empty() {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    if !raw.starts_with('\\') {
        return Err(STATUS_OBJECT_PATH_SYNTAX_BAD);
    }
    if let Some(win) = path::nt_device_path_to_win32(&raw) {
        return Ok(win);
    }
    let Some(stripped) = strip_nt_dos_prefix(&raw) else {
        return Err(STATUS_OBJECT_PATH_NOT_FOUND);
    };
    if stripped.is_empty() {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    let win = nt_path_to_win32(&raw);
    let bytes = win.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return Err(STATUS_OBJECT_PATH_NOT_FOUND);
    }
    Ok(win)
}

fn map_delete_error(win_err: u32, readonly_file: bool) -> NTSTATUS {
    match win_err {
        err::ERROR_ACCESS_DENIED if readonly_file => STATUS_CANNOT_DELETE,
        err::ERROR_SHARING_VIOLATION => STATUS_SHARING_VIOLATION,
        err::ERROR_DIR_NOT_EMPTY => STATUS_DIRECTORY_NOT_EMPTY,
        ERROR_DIRECTORY => STATUS_NOT_A_DIRECTORY,
        other => win32_file_err_to_ntstatus(other),
    }
}

pub unsafe extern "win64" fn NtDeleteFile(object_attributes: *const c_void) -> NTSTATUS {
    let win_path = match resolve_delete_target(object_attributes) {
        Ok(p) => p,
        Err(st) => return st,
    };
    if path::device_name(&win_path).is_some() {
        return STATUS_INVALID_DEVICE_REQUEST;
    }
    let Some(host) = path::to_host(&win_path) else {
        return STATUS_OBJECT_PATH_NOT_FOUND;
    };
    if path::is_protected_host_remove_or_rename(&host) {
        return STATUS_ACCESS_DENIED;
    }
    let meta = match host.symlink_metadata() {
        Ok(m) => m,
        Err(e) => {
            return match e.kind() {
                std::io::ErrorKind::NotFound => {
                    if host.parent().is_some_and(|p| p.exists()) {
                        STATUS_OBJECT_NAME_NOT_FOUND
                    } else {
                        STATUS_OBJECT_PATH_NOT_FOUND
                    }
                }
                std::io::ErrorKind::PermissionDenied => STATUS_ACCESS_DENIED,
                _ => win32_file_err_to_ntstatus(
                    e.raw_os_error()
                        .map(crate::types::errno_to_win32)
                        .unwrap_or(err::ERROR_INVALID_FUNCTION),
                ),
            };
        }
    };

    let identity = (meta.dev(), meta.ino());
    let is_symlink = meta.file_type().is_symlink();
    let is_dir = meta.is_dir();
    let readonly_file = meta.is_file() && (meta.permissions().mode() & 0o200) == 0;
    let wide = to_wide_z(&win_path);

    let saved = teb::last_error();
    let (ok, win_err) = if is_dir {
        let ok = file::RemoveDirectoryW(wide.as_ptr()) != FALSE;
        (ok, teb::last_error())
    } else {
        let ok = file::DeleteFileW(wide.as_ptr()) != FALSE;
        let err_code = teb::last_error();
        if !ok && is_symlink && err_code == err::ERROR_ACCESS_DENIED {
            let ok2 = file::RemoveDirectoryW(wide.as_ptr()) != FALSE;
            (ok2, teb::last_error())
        } else {
            (ok, err_code)
        }
    };
    teb::set_last_error(saved);

    if ok {
        // Unlinking one name must not discard the EAs of surviving hard links.
        if is_dir || meta.nlink() == 1 {
            forget_ea_identity(identity);
        }
        STATUS_SUCCESS
    } else {
        map_delete_error(win_err, readonly_file)
    }
}

unsafe fn read_lock_params(
    io_status_block: *mut u8,
    byte_offset: *const i64,
    length: *const i64,
    key: *const u32,
) -> Result<(u64, u64), NTSTATUS> {
    writable(io_status_block, 16)?;
    let start = u64::from_le_bytes(read::<8>(byte_offset.cast())?);
    let len = u64::from_le_bytes(read::<8>(length.cast())?);
    if !key.is_null() {
        let key_val = u32::from_le_bytes(read::<4>(key.cast())?);
        if key_val != 0 {
            return Err(STATUS_NOT_SUPPORTED);
        }
    }
    Ok((start, len))
}

fn validate_lock_target(file_handle: HANDLE, start: u64, len: u64) -> Result<Arc<file::FileObj>, NTSTATUS> {
    let f = lookup_file(file_handle)?;
    if f.kind != file::FileKind::Disk {
        return Err(STATUS_INVALID_DEVICE_REQUEST);
    }
    if f.access & LOCK_ACCESS == 0 {
        return Err(STATUS_ACCESS_DENIED);
    }
    if (start as u128) + (len.max(1) as u128) > (1u128 << 64) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(f)
}

// Arguments 9 and 10 are BOOLEANs in separate eight-byte Win64 stack slots.
// Use pointer-width slots so Darwin arm64 does not pack both into one slot,
// and inspect only the low byte because Win64 leaves upper bytes unspecified.
pub unsafe extern "win64" fn NtLockFile(
    file_handle: HANDLE,
    event: HANDLE,
    apc_routine: *const c_void,
    apc_context: *mut c_void,
    io_status_block: *mut u8,
    byte_offset: *const i64,
    length: *const i64,
    key: *const u32,
    fail_immediately: usize,
    exclusive_lock: usize,
) -> NTSTATUS {
    let (start, len) = match read_lock_params(io_status_block, byte_offset, length, key) {
        Ok(v) => v,
        Err(st) => return st,
    };
    let f = match validate_lock_target(file_handle, start, len) {
        Ok(f) => f,
        Err(st) => return st,
    };
    if !apc_routine.is_null() {
        return STATUS_NOT_SUPPORTED;
    }
    let ev = match validate_optional_event(event) {
        Ok(e) => e,
        Err(st) => return st,
    };

    let fail_imm = (fail_immediately as u8) != 0;
    let exclusive = (exclusive_lock as u8) != 0;
    let flags = (if exclusive { 2 } else { 0 }) | u32::from(fail_imm);
    let saved = teb::last_error();
    let result = file::acquire_native(file_handle, &f, start, len, flags, ev, io_status_block, apc_context);
    teb::set_last_error(saved);
    let win_err = match result {
        Ok(()) => return STATUS_SUCCESS,
        Err(err::ERROR_IO_PENDING) => return file::STATUS_PENDING as NTSTATUS,
        Err(code) => code,
    };
    match win_err {
        ERROR_LOCK_VIOLATION => write_iosb(io_status_block, STATUS_LOCK_NOT_GRANTED, 0),
        ERROR_OPERATION_ABORTED => write_iosb(io_status_block, STATUS_CANCELLED, 0),
        err::ERROR_ACCESS_DENIED => STATUS_ACCESS_DENIED,
        err::ERROR_INVALID_HANDLE => STATUS_INVALID_HANDLE,
        err::ERROR_INVALID_FUNCTION => STATUS_INVALID_DEVICE_REQUEST,
        err::ERROR_NOT_SUPPORTED => STATUS_NOT_SUPPORTED,
        err::ERROR_INVALID_PARAMETER => STATUS_INVALID_PARAMETER,
        err::ERROR_NOT_ENOUGH_MEMORY => STATUS_NO_MEMORY,
        other => write_iosb(io_status_block, file::win32_to_ntstatus(other) as NTSTATUS, 0),
    }
}

pub unsafe extern "win64" fn NtUnlockFile(
    file_handle: HANDLE,
    io_status_block: *mut u8,
    byte_offset: *const i64,
    length: *const i64,
    key: *const u32,
) -> NTSTATUS {
    let (start, len) = match read_lock_params(io_status_block, byte_offset, length, key) {
        Ok(v) => v,
        Err(st) => return st,
    };
    if let Err(st) = validate_lock_target(file_handle, start, len) {
        return st;
    }

    let mut ov = file::OVERLAPPED {
        internal: 0,
        internal_high: 0,
        offset: start as u32,
        offset_high: (start >> 32) as u32,
        h_event: std::ptr::null_mut(),
    };
    let saved = teb::last_error();
    let ok = file::UnlockFileEx(
        file_handle,
        0,
        len as u32,
        (len >> 32) as u32,
        &mut ov,
    ) != FALSE;
    let win_err = teb::last_error();
    teb::set_last_error(saved);

    if ok {
        return write_iosb(io_status_block, STATUS_SUCCESS, 0);
    }

    match win_err {
        ERROR_NOT_LOCKED => write_iosb(io_status_block, STATUS_RANGE_NOT_LOCKED, 0),
        err::ERROR_ACCESS_DENIED => STATUS_ACCESS_DENIED,
        err::ERROR_INVALID_HANDLE => STATUS_INVALID_HANDLE,
        err::ERROR_INVALID_FUNCTION => STATUS_INVALID_DEVICE_REQUEST,
        err::ERROR_NOT_SUPPORTED => STATUS_NOT_SUPPORTED,
        err::ERROR_INVALID_PARAMETER => STATUS_INVALID_PARAMETER,
        other => write_iosb(io_status_block, file::win32_to_ntstatus(other) as NTSTATUS, 0),
    }
}

fn valid_ea_name(bytes: &[u8]) -> bool {
    !bytes.is_empty()
        && bytes
            .iter()
            .all(|&b| (0x20..0x7f).contains(&b) && !b"\"/\\[]:|=,+*?<>".contains(&b))
}

fn align4(n: usize) -> usize {
    (n + 3) & !3
}

fn ea_entry_unpadded_len(name_len: usize, value_len: usize) -> usize {
    8 + name_len + 1 + value_len
}

fn ea_total_packed_size(entries: &[EaEntry]) -> usize {
    let mut total = 0usize;
    for (i, entry) in entries.iter().enumerate() {
        let raw = ea_entry_unpadded_len(entry.name.len(), entry.value.len());
        total += if i + 1 < entries.len() { align4(raw) } else { raw };
    }
    total
}

// FileEaInformation, FileAllInformation and directory queries must agree
// with the FILE_FULL_EA_INFORMATION records the guest can actually retrieve.
fn stored_size(id: Identity, birth: Birth) -> u32 {
    let Some(store) = EA_STORE.get() else { return 0 };
    store.lock().unwrap().get(&id)
        .filter(|record| record.birth == birth)
        .map_or(0, |record| ea_total_packed_size(&record.entries) as u32)
}

pub(super) fn ea_size(file: &file::FileObj) -> u32 {
    if EA_STORE.get().is_none() || !is_guest_fs_file(file) {
        return 0;
    }
    file_identity(file).map_or(0, |(id, birth)| stored_size(id, birth))
}

#[cfg(target_vendor = "apple")]
pub(super) fn directory_ea_size(stat: &libc::stat) -> u32 {
    if EA_STORE.get().is_none() { return 0; }
    let Ok(seconds) = u64::try_from(stat.st_birthtime) else { return 0 };
    let Ok(nanos) = u32::try_from(stat.st_birthtime_nsec) else { return 0 };
    if nanos >= 1_000_000_000 { return 0; }
    let Some(birth) = std::time::UNIX_EPOCH.checked_add(std::time::Duration::new(seconds, nanos))
        else { return 0 };
    stored_size((stat.st_dev as u64, stat.st_ino as u64), birth)
}

#[cfg(not(target_vendor = "apple"))]
pub(super) fn directory_ea_size(_: &libc::stat) -> u32 { 0 }

fn parse_full_ea_list(buf: &[u8]) -> Result<Vec<EaEntry>, (NTSTATUS, usize)> {
    if buf.is_empty() {
        return Err((STATUS_EA_LIST_INCONSISTENT, 0));
    }
    let mut out = Vec::new();
    let mut off = 0usize;
    loop {
        if off.checked_add(8).is_none_or(|end| end > buf.len()) {
            return Err((STATUS_EA_LIST_INCONSISTENT, off));
        }
        let next = u32::from_le_bytes(buf[off..off + 4].try_into().unwrap()) as usize;
        let flags = buf[off + 4];
        let name_len = buf[off + 5] as usize;
        let val_len = u16::from_le_bytes(buf[off + 6..off + 8].try_into().unwrap()) as usize;
        if flags & !FILE_NEED_EA != 0 {
            return Err((STATUS_INVALID_EA_FLAG, off));
        }
        let required = ea_entry_unpadded_len(name_len, val_len);
        if off.checked_add(required).is_none_or(|end| end > buf.len()) {
            return Err((STATUS_EA_LIST_INCONSISTENT, off));
        }
        if name_len == 0 {
            return Err((STATUS_INVALID_EA_NAME, off));
        }
        let name_start = off + 8;
        let name_end = name_start + name_len;
        if buf[name_end] != 0 {
            return Err((STATUS_EA_LIST_INCONSISTENT, off));
        }
        let name_raw = &buf[name_start..name_end];
        if !valid_ea_name(name_raw) {
            return Err((STATUS_INVALID_EA_NAME, off));
        }
        let val_start = name_end + 1;
        let value = buf[val_start..val_start + val_len].to_vec();
        let name = name_raw.to_ascii_uppercase();
        out.push(EaEntry { flags, name, value });

        if next == 0 {
            break;
        }
        let aligned = align4(required);
        if (next & 3) != 0 || next != aligned || off.checked_add(next).is_none_or(|n| n >= buf.len()) {
            return Err((STATUS_EA_LIST_INCONSISTENT, off));
        }
        off += next;
    }
    Ok(out)
}

fn parse_get_ea_list(buf: &[u8]) -> Result<Vec<Vec<u8>>, (NTSTATUS, usize)> {
    if buf.is_empty() {
        return Err((STATUS_EA_LIST_INCONSISTENT, 0));
    }
    let mut names = Vec::new();
    let mut off = 0usize;
    loop {
        if off.checked_add(5).is_none_or(|end| end > buf.len()) {
            return Err((STATUS_EA_LIST_INCONSISTENT, off));
        }
        let next = u32::from_le_bytes(buf[off..off + 4].try_into().unwrap()) as usize;
        let name_len = buf[off + 4] as usize;
        let required = 5 + name_len + 1;
        if off.checked_add(required).is_none_or(|end| end > buf.len()) {
            return Err((STATUS_EA_LIST_INCONSISTENT, off));
        }
        if name_len == 0 {
            return Err((STATUS_INVALID_EA_NAME, off));
        }
        let name_start = off + 5;
        let name_end = name_start + name_len;
        if buf[name_end] != 0 {
            return Err((STATUS_EA_LIST_INCONSISTENT, off));
        }
        let name_raw = &buf[name_start..name_end];
        if !valid_ea_name(name_raw) {
            return Err((STATUS_INVALID_EA_NAME, off));
        }
        names.push(name_raw.to_ascii_uppercase());

        if next == 0 {
            break;
        }
        let aligned = align4(required);
        if (next & 3) != 0 || next != aligned || off.checked_add(next).is_none_or(|n| n >= buf.len()) {
            return Err((STATUS_EA_LIST_INCONSISTENT, off));
        }
        off += next;
    }
    Ok(names)
}

fn serialize_ea_entries(
    entries: &[EaEntry],
    capacity: usize,
    single_entry: bool,
) -> Result<(Vec<u8>, usize, bool), NTSTATUS> {
    if entries.is_empty() {
        return Ok((Vec::new(), 0, false));
    }
    let first_len = ea_entry_unpadded_len(entries[0].name.len(), entries[0].value.len());
    if first_len > capacity {
        return Err(STATUS_BUFFER_TOO_SMALL);
    }

    let mut out = Vec::with_capacity(capacity.min(4096));
    let mut count = 0usize;
    let limit = if single_entry { 1 } else { entries.len() };
    let mut prev_start = 0usize;
    let mut prev_raw = 0usize;

    for entry in &entries[..limit] {
        let raw_len = ea_entry_unpadded_len(entry.name.len(), entry.value.len());
        if count == 0 {
            prev_start = 0;
            prev_raw = raw_len;
        } else {
            let prev_aligned = align4(prev_raw);
            let next_start = prev_start + prev_aligned;
            if next_start + raw_len > capacity {
                return Ok((out, count, true));
            }
            out[prev_start..prev_start + 4].copy_from_slice(&(prev_aligned as u32).to_le_bytes());
            out.resize(next_start, 0);
            prev_start = next_start;
            prev_raw = raw_len;
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        out.push(entry.flags);
        out.push(entry.name.len() as u8);
        out.extend_from_slice(&(entry.value.len() as u16).to_le_bytes());
        out.extend_from_slice(&entry.name);
        out.push(0);
        out.extend_from_slice(&entry.value);
        count += 1;
    }
    let more_remain = !single_entry && count < entries.len();
    Ok((out, count, more_remain))
}

pub unsafe extern "win64" fn NtSetEaFile(
    file_handle: HANDLE,
    io_status_block: *mut u8,
    buffer: *const u8,
    length: u32,
) -> NTSTATUS {
    if let Err(st) = writable(io_status_block, 16) {
        return st;
    }
    let f = match lookup_file(file_handle) {
        Ok(f) => f,
        Err(st) => return st,
    };
    if !is_guest_fs_file(&f) {
        return STATUS_INVALID_DEVICE_REQUEST;
    }
    if f.access & WRITE_EA_ACCESS == 0 || is_protected_file(&f) {
        return STATUS_ACCESS_DENIED;
    }
    if length == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if length as usize > MAX_EA_TOTAL_BYTES + 4 {
        if !memory::guest_io_accessible(buffer as usize, 8, false) {
            return STATUS_ACCESS_VIOLATION;
        }
        return write_iosb(io_status_block, STATUS_EA_TOO_LARGE, 0);
    }
    let raw = match read_guest_slice(buffer, length as usize) {
        Ok(b) => b,
        Err(st) => return st,
    };
    let updates = match parse_full_ea_list(&raw) {
        Ok(v) => v,
        Err((st, err_off)) => return write_iosb(io_status_block, st, err_off),
    };
    let (id, birth) = match file_identity(&f) {
        Ok(v) => v,
        Err(st) => return write_iosb(io_status_block, st, 0),
    };

    let mut store = ea_store().lock().unwrap();
    let mut next_entries = store
        .get(&id)
        .filter(|rec| rec.birth == birth)
        .map(|rec| rec.entries.clone())
        .unwrap_or_default();

    for item in updates {
        if let Some(pos) = next_entries
            .iter()
            .position(|existing| existing.name.eq_ignore_ascii_case(&item.name))
        {
            if item.value.is_empty() {
                next_entries.remove(pos);
            } else {
                next_entries[pos] = item;
            }
        } else if !item.value.is_empty() {
            next_entries.push(item);
        }
    }

    if ea_total_packed_size(&next_entries) > MAX_EA_TOTAL_BYTES {
        drop(store);
        return write_iosb(io_status_block, STATUS_EA_TOO_LARGE, 0);
    }

    if next_entries.is_empty() {
        store.remove(&id);
    } else {
        store.insert(
            id,
            EaRecord {
                birth,
                entries: next_entries,
            },
        );
    }
    drop(store);
    write_iosb(io_status_block, STATUS_SUCCESS, 0)
}

// Argument 9 (`restart_scan: BOOLEAN`) starts the Darwin stack tail.
// Consume the entire 8-byte Win64 stack slot and inspect only the low byte.
pub unsafe extern "win64" fn NtQueryEaFile(
    file_handle: HANDLE,
    io_status_block: *mut u8,
    buffer: *mut u8,
    length: u32,
    return_single_entry: u8,
    ea_list: *const u8,
    ea_list_length: u32,
    ea_index: *const u32,
    restart_scan: usize,
) -> NTSTATUS {
    if let Err(st) = writable(io_status_block, 16) {
        return st;
    }
    let f = match lookup_file(file_handle) {
        Ok(f) => f,
        Err(st) => return st,
    };
    if !is_guest_fs_file(&f) {
        return STATUS_INVALID_DEVICE_REQUEST;
    }
    if f.access & READ_EA_ACCESS == 0 || is_protected_file(&f) {
        return STATUS_ACCESS_DENIED;
    }
    let explicit_index = if !ea_index.is_null() {
        match read::<4>(ea_index.cast()).map(u32::from_le_bytes) {
            Ok(v) => Some(v),
            Err(st) => return st,
        }
    } else {
        None
    };
    if ea_list.is_null() && ea_list_length != 0 {
        return STATUS_ACCESS_VIOLATION;
    }
    let requested_names = if !ea_list.is_null() && ea_list_length > 0 {
        if ea_list_length as usize > MAX_EA_TOTAL_BYTES + 4 {
            if !memory::guest_io_accessible(ea_list as usize, 5, false) {
                return STATUS_ACCESS_VIOLATION;
            }
            return write_iosb(io_status_block, STATUS_EA_LIST_INCONSISTENT, 0);
        }
        let raw_list = match read_guest_slice(ea_list, ea_list_length as usize) {
            Ok(b) => b,
            Err(st) => return st,
        };
        match parse_get_ea_list(&raw_list) {
            Ok(v) => Some(v),
            Err((st, err_off)) => return write_iosb(io_status_block, st, err_off),
        }
    } else {
        None
    };

    let out_len = length as usize;
    if out_len > 0 && writable(buffer, out_len).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }

    let (id, birth) = match file_identity(&f) {
        Ok(v) => v,
        Err(st) => return write_iosb(io_status_block, st, 0),
    };
    let stored: Vec<EaEntry> = {
        let store = ea_store().lock().unwrap();
        store
            .get(&id)
            .filter(|rec| rec.birth == birth)
            .map(|rec| rec.entries.clone())
            .unwrap_or_default()
    };

    if stored.is_empty() {
        // Match Windows and Wine ntdll/tests/file.c: zero the caller buffer
        // when length > 0 and leave IO_STATUS_BLOCK untouched.
        if zero_guest_buffer(buffer, out_len).is_err() {
            return STATUS_ACCESS_VIOLATION;
        }
        return STATUS_NO_EAS_ON_FILE;
    }

    let single = return_single_entry != 0;
    let restart = (restart_scan as u8) != 0;

    if let Some(names) = requested_names {
        let resolved: Vec<EaEntry> = names
            .into_iter()
            .map(|wanted| {
                stored
                    .iter()
                    .find(|e| e.name.eq_ignore_ascii_case(&wanted))
                    .cloned()
                    .unwrap_or(EaEntry {
                        flags: 0,
                        name: wanted,
                        value: Vec::new(),
                    })
            })
            .collect();
        return match serialize_ea_entries(&resolved, out_len, single) {
            Ok((bytes, _count, overflow)) => {
                if write(buffer, &bytes).is_err() {
                    return STATUS_ACCESS_VIOLATION;
                }
                let status = if overflow {
                    STATUS_BUFFER_OVERFLOW
                } else {
                    STATUS_SUCCESS
                };
                write_iosb(io_status_block, status, bytes.len())
            }
            Err(st) => write_iosb(io_status_block, st, 0),
        };
    }

    let handle_key = Arc::as_ptr(&f) as usize;
    let start_index = if let Some(one_based) = explicit_index {
        if one_based == 0 || one_based as usize > stored.len() {
            return write_iosb(io_status_block, STATUS_NONEXISTENT_EA_ENTRY, 0);
        }
        (one_based - 1) as usize
    } else if restart {
        0
    } else {
        let mut cursors = ea_cursors().lock().unwrap();
        cursors.retain(|_, c| c.owner.strong_count() > 0);
        cursors
            .get(&handle_key)
            .filter(|c| c.owner.upgrade().is_some_and(|o| Arc::ptr_eq(&o, &f)))
            .map(|c| c.index)
            .unwrap_or(0)
    };

    if start_index >= stored.len() {
        return write_iosb(io_status_block, STATUS_NO_MORE_EAS, 0);
    }

    let (bytes, emitted, overflow) = match serialize_ea_entries(&stored[start_index..], out_len, single) {
        Ok(v) => v,
        Err(st) => return write_iosb(io_status_block, st, 0),
    };
    if write(buffer, &bytes).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }

    {
        let mut cursors = ea_cursors().lock().unwrap();
        cursors.retain(|_, c| c.owner.strong_count() > 0);
        cursors.insert(
            handle_key,
            EaCursor {
                owner: Arc::downgrade(&f),
                index: start_index + emitted,
            },
        );
    }

    let status = if overflow {
        STATUS_BUFFER_OVERFLOW
    } else {
        STATUS_SUCCESS
    };
    write_iosb(io_status_block, status, bytes.len())
}

fn volume_root_for_file(f: &file::FileObj) -> Option<String> {
    let raw = f
        .win_path
        .strip_prefix(r"\\.\")
        .or_else(|| f.win_path.strip_prefix(r"\\?\"))
        .unwrap_or(&f.win_path);
    let b = raw.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        Some(format!("{}:\\", (b[0] as char).to_ascii_uppercase()))
    } else {
        None
    }
}

pub unsafe extern "win64" fn NtSetVolumeInformationFile(
    file_handle: HANDLE,
    io_status_block: *mut u8,
    fs_information: *const u8,
    length: u32,
    fs_information_class: u32,
) -> NTSTATUS {
    if let Err(st) = writable(io_status_block, 16) {
        return st;
    }
    let f = match lookup_file(file_handle) {
        Ok(f) => f,
        Err(st) => return st,
    };
    let root = match f.kind {
        file::FileKind::Disk | file::FileKind::Dir if f.host_path.is_some() => {
            if is_protected_file(&f) {
                return STATUS_ACCESS_DENIED;
            }
            match volume_root_for_file(&f) {
                Some(r) => r,
                None => return STATUS_INVALID_DEVICE_REQUEST,
            }
        }
        file::FileKind::Device => match volume_root_for_file(&f) {
            Some(r) => r,
            None => return STATUS_INVALID_DEVICE_REQUEST,
        },
        _ => return STATUS_INVALID_DEVICE_REQUEST,
    };

    match fs_information_class {
        2 => {
            // FileFsLabelInformation: ULONG VolumeLabelLength + WCHAR VolumeLabel[...]
            if f.access & SET_VOLUME_LABEL_ACCESS == 0 {
                return STATUS_ACCESS_DENIED;
            }
            if length < 4 {
                return write_iosb(io_status_block, STATUS_INFO_LENGTH_MISMATCH, 0);
            }
            let label_bytes = match read::<4>(fs_information).map(u32::from_le_bytes) {
                Ok(n) => n as usize,
                Err(st) => return st,
            };
            if (label_bytes & 1) != 0 {
                return write_iosb(io_status_block, STATUS_INVALID_VOLUME_LABEL, 0);
            }
            if 4usize.checked_add(label_bytes).is_none_or(|need| need > length as usize) {
                return write_iosb(io_status_block, STATUS_INFO_LENGTH_MISMATCH, 0);
            }
            if label_bytes / 2 > 32 {
                return write_iosb(io_status_block, STATUS_INVALID_VOLUME_LABEL, 0);
            }
            let raw = match read_guest_slice(fs_information.add(4), label_bytes) {
                Ok(b) => b,
                Err(st) => return st,
            };
            let words = raw
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]));
            let label = match char::decode_utf16(words).collect::<Result<String, _>>() {
                Ok(s) => s,
                Err(_) => return write_iosb(io_status_block, STATUS_INVALID_VOLUME_LABEL, 0),
            };
            if label.contains('\0')
                || label.chars().any(|c| c < ' ' || r#"\/:*?"<>|"#.contains(c))
            {
                return write_iosb(io_status_block, STATUS_INVALID_VOLUME_LABEL, 0);
            }
            let root_w = to_wide_z(&root);
            let label_w = to_wide_z(&label);
            let saved = teb::last_error();
            let ok = file::SetVolumeLabelW(root_w.as_ptr(), label_w.as_ptr()) != FALSE;
            let win_err = teb::last_error();
            teb::set_last_error(saved);

            let status = if ok {
                STATUS_SUCCESS
            } else {
                match win_err {
                    ERROR_INVALID_LABEL => STATUS_INVALID_VOLUME_LABEL,
                    err::ERROR_INVALID_NAME => STATUS_OBJECT_NAME_INVALID,
                    err::ERROR_FILE_NOT_FOUND => STATUS_OBJECT_NAME_NOT_FOUND,
                    err::ERROR_INVALID_PARAMETER => STATUS_INVALID_PARAMETER,
                    other => file::win32_to_ntstatus(other) as NTSTATUS,
                }
            };
            write_iosb(io_status_block, status, 0)
        }
        6 | 8 => {
            // FileFsControlInformation, FileFsObjectIdInformation
            write_iosb(io_status_block, STATUS_NOT_SUPPORTED, 0)
        }
        _ => write_iosb(io_status_block, STATUS_INVALID_INFO_CLASS, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::{CloseHandle, CreateEventW, WaitForSingleObject};
    use crate::types::TRUE;
    use std::path::PathBuf;
    use std::ptr::{null, null_mut};

    const FILE_SHARE_ALL: u32 = 7;
    const OPEN_EXISTING: u32 = 3;
    const CREATE_ALWAYS: u32 = 2;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const GENERIC_RW: u32 = GENERIC_READ | GENERIC_WRITE;

    struct Fixture {
        root: PathBuf,
        prefix: String,
        _mount: path::tests::ScopedMountGuard,
    }

    impl Fixture {
        fn new(label: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "port-nt-io-files-{label}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir(&root).unwrap();
            let prefix = format!(r"Q:\nt-io-{label}");
            let _mount = path::tests::scoped_mount_for_test(&prefix, &root);
            Self {
                root,
                prefix,
                _mount,
            }
        }

        fn win(&self, rel: &str) -> String {
            format!(r"{}\{rel}", self.prefix)
        }

        unsafe fn open(&self, rel: &str, access: u32, share: u32, disp: u32, flags: u32) -> HANDLE {
            let w = to_wide_z(&self.win(rel));
            let h = file::CreateFileW(w.as_ptr(), access, share, null_mut(), disp, flags, null_mut());
            assert_ne!(h, file::INVALID_HANDLE_VALUE, "open {rel} err={}", teb::last_error());
            h
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    struct LabelGuard(Vec<u16>);
    impl LabelGuard {
        unsafe fn capture() -> Self {
            let mut buf = vec![0u16; 64];
            assert_ne!(
                file::GetVolumeInformationW(
                    null(),
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    0,
                ),
                FALSE
            );
            Self(buf)
        }
    }
    impl Drop for LabelGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = file::SetVolumeLabelW(null(), self.0.as_ptr());
            }
        }
    }

    fn make_oa(root: HANDLE, name: &UNICODE_STRING) -> [u8; 48] {
        let mut oa = [0u8; 48];
        oa[0..4].copy_from_slice(&48u32.to_le_bytes());
        oa[8..16].copy_from_slice(&(root as usize).to_le_bytes());
        oa[16..24].copy_from_slice(&(name as *const UNICODE_STRING as usize).to_le_bytes());
        oa[24..28].copy_from_slice(&0x40u32.to_le_bytes()); // OBJ_CASE_INSENSITIVE
        oa
    }

    fn push_full_ea(buf: &mut Vec<u8>, flags: u8, name: &[u8], value: &[u8], has_next: bool) {
        let raw = ea_entry_unpadded_len(name.len(), value.len());
        let next = if has_next { align4(raw) as u32 } else { 0 };
        buf.extend_from_slice(&next.to_le_bytes());
        buf.push(flags);
        buf.push(name.len() as u8);
        buf.extend_from_slice(&(value.len() as u16).to_le_bytes());
        buf.extend_from_slice(name);
        buf.push(0);
        buf.extend_from_slice(value);
        if has_next {
            let pad = align4(raw) - raw;
            buf.resize(buf.len() + pad, 0);
        }
    }

    fn push_get_ea(buf: &mut Vec<u8>, name: &[u8], has_next: bool) {
        let raw = 5 + name.len() + 1;
        let next = if has_next { align4(raw) as u32 } else { 0 };
        buf.extend_from_slice(&next.to_le_bytes());
        buf.push(name.len() as u8);
        buf.extend_from_slice(name);
        buf.push(0);
        if has_next {
            let pad = align4(raw) - raw;
            buf.resize(buf.len() + pad, 0);
        }
    }

    fn read_iosb(iosb: &[u8; 16]) -> (NTSTATUS, usize) {
        (
            i32::from_le_bytes(iosb[0..4].try_into().unwrap()),
            usize::from_le_bytes(iosb[8..16].try_into().unwrap()),
        )
    }

    #[test]
    fn delete_file_removes_files_empty_dirs_and_respects_sharing_and_readonly() {
        let fx = Fixture::new("delete");
        std::fs::write(fx.root.join("plain.txt"), b"hello").unwrap();
        std::fs::write(fx.root.join("shared.txt"), b"held").unwrap();
        std::fs::write(fx.root.join("ro.txt"), b"keep").unwrap();
        std::fs::set_permissions(fx.root.join("ro.txt"), std::fs::Permissions::from_mode(0o444))
            .unwrap();
        std::fs::create_dir(fx.root.join("empty_dir")).unwrap();
        std::fs::create_dir(fx.root.join("full_dir")).unwrap();
        std::fs::write(fx.root.join("full_dir/child.txt"), b"x").unwrap();

        unsafe {
            assert_eq!(NtDeleteFile(null()), STATUS_ACCESS_VIOLATION);

            // Relative path without RootDirectory -> syntax bad.
            let mut rel_w: Vec<u16> = "plain.txt".encode_utf16().collect();
            let rel_us = UNICODE_STRING {
                len: (rel_w.len() * 2) as u16,
                max: (rel_w.len() * 2) as u16,
                buf: rel_w.as_mut_ptr(),
            };
            let rel_oa = make_oa(null_mut(), &rel_us);
            assert_eq!(NtDeleteFile(rel_oa.as_ptr().cast()), STATUS_OBJECT_PATH_SYNTAX_BAD);

            // Absolute \??\ delete preserves LastError.
            teb::set_last_error(0x1357);
            let mut plain_w: Vec<u16> = format!(r"\??\{}", fx.win("plain.txt"))
                .encode_utf16()
                .collect();
            let plain_us = UNICODE_STRING {
                len: (plain_w.len() * 2) as u16,
                max: (plain_w.len() * 2) as u16,
                buf: plain_w.as_mut_ptr(),
            };
            let plain_oa = make_oa(null_mut(), &plain_us);
            assert_eq!(NtDeleteFile(plain_oa.as_ptr().cast()), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x1357);
            assert!(!fx.root.join("plain.txt").exists());
            assert_eq!(
                NtDeleteFile(plain_oa.as_ptr().cast()),
                STATUS_OBJECT_NAME_NOT_FOUND
            );

            // Open without FILE_SHARE_DELETE blocks NtDeleteFile.
            let held = fx.open("shared.txt", GENERIC_READ, 1, OPEN_EXISTING, 0);
            let mut shared_w: Vec<u16> = format!(r"\??\{}", fx.win("shared.txt"))
                .encode_utf16()
                .collect();
            let shared_us = UNICODE_STRING {
                len: (shared_w.len() * 2) as u16,
                max: (shared_w.len() * 2) as u16,
                buf: shared_w.as_mut_ptr(),
            };
            let shared_oa = make_oa(null_mut(), &shared_us);
            assert_eq!(
                NtDeleteFile(shared_oa.as_ptr().cast()),
                STATUS_SHARING_VIOLATION
            );
            assert!(fx.root.join("shared.txt").exists());
            assert_eq!(CloseHandle(held), TRUE);

            // Relative delete through an open directory RootDirectory handle.
            let dir_h = fx.open(
                "full_dir",
                GENERIC_READ,
                FILE_SHARE_ALL,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
            );
            let mut full_w: Vec<u16> = format!(r"\??\{}", fx.win("full_dir"))
                .encode_utf16()
                .collect();
            let full_us = UNICODE_STRING {
                len: (full_w.len() * 2) as u16,
                max: (full_w.len() * 2) as u16,
                buf: full_w.as_mut_ptr(),
            };
            let full_oa = make_oa(null_mut(), &full_us);
            assert_eq!(
                NtDeleteFile(full_oa.as_ptr().cast()),
                STATUS_DIRECTORY_NOT_EMPTY
            );

            let mut child_w: Vec<u16> = "child.txt".encode_utf16().collect();
            let child_us = UNICODE_STRING {
                len: (child_w.len() * 2) as u16,
                max: (child_w.len() * 2) as u16,
                buf: child_w.as_mut_ptr(),
            };
            let child_oa = make_oa(dir_h, &child_us);
            assert_eq!(NtDeleteFile(child_oa.as_ptr().cast()), STATUS_SUCCESS);
            assert_eq!(CloseHandle(dir_h), TRUE);

            // Now empty directories can be deleted.
            assert_eq!(NtDeleteFile(full_oa.as_ptr().cast()), STATUS_SUCCESS);
            assert!(!fx.root.join("full_dir").exists());
            let mut empty_w: Vec<u16> = format!(r"\??\{}", fx.win("empty_dir"))
                .encode_utf16()
                .collect();
            let empty_us = UNICODE_STRING {
                len: (empty_w.len() * 2) as u16,
                max: (empty_w.len() * 2) as u16,
                buf: empty_w.as_mut_ptr(),
            };
            let empty_oa = make_oa(null_mut(), &empty_us);
            assert_eq!(NtDeleteFile(empty_oa.as_ptr().cast()), STATUS_SUCCESS);
            assert!(!fx.root.join("empty_dir").exists());

            // Read-only file fails with STATUS_CANNOT_DELETE and preserves data.
            let mut ro_w: Vec<u16> = format!(r"\??\{}", fx.win("ro.txt"))
                .encode_utf16()
                .collect();
            let ro_us = UNICODE_STRING {
                len: (ro_w.len() * 2) as u16,
                max: (ro_w.len() * 2) as u16,
                buf: ro_w.as_mut_ptr(),
            };
            let ro_oa = make_oa(null_mut(), &ro_us);
            assert_eq!(NtDeleteFile(ro_oa.as_ptr().cast()), STATUS_CANNOT_DELETE);
            assert_eq!(std::fs::read(fx.root.join("ro.txt")).unwrap(), b"keep");
            std::fs::set_permissions(fx.root.join("ro.txt"), std::fs::Permissions::from_mode(0o644))
                .unwrap();
        }
    }

    #[test]
    fn lock_and_unlock_share_byte_range_table_and_validate_stack_booleans() {
        let fx = Fixture::new("locks");
        std::fs::write(fx.root.join("data.bin"), b"0123456789abcdef").unwrap();

        unsafe {
            let a = fx.open("data.bin", GENERIC_RW, FILE_SHARE_ALL, OPEN_EXISTING, 0);
            let b = fx.open("data.bin", GENERIC_RW, FILE_SHARE_ALL, OPEN_EXISTING, 0);
            let meta_only = fx.open("data.bin", 0x80, FILE_SHARE_ALL, OPEN_EXISTING, 0); // FILE_READ_ATTRIBUTES
            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ev.is_null());

            let off: i64 = 4;
            let len: i64 = 6;
            let mut iosb = [0xCCu8; 16];

            // Null IOSB -> ACCESS_VIOLATION.
            assert_eq!(
                NtUnlockFile(a, null_mut(), &off, &len, null()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtLockFile(a, null_mut(), null(), null_mut(), null_mut(), &off, &len, null(), 1, 1),
                STATUS_ACCESS_VIOLATION
            );

            // Metadata-only handle lacks lock rights; IOSB preserved.
            assert_eq!(
                NtLockFile(
                    meta_only,
                    null_mut(),
                    null(),
                    null_mut(),
                    iosb.as_mut_ptr(),
                    &off,
                    &len,
                    null(),
                    1,
                    1,
                ),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(iosb, [0xCCu8; 16]);

            // Non-zero key honestly rejected; zero key accepted.
            let nz_key = 7u32;
            let z_key = 0u32;
            assert_eq!(
                NtLockFile(
                    a,
                    null_mut(),
                    null(),
                    null_mut(),
                    iosb.as_mut_ptr(),
                    &off,
                    &len,
                    &nz_key,
                    1,
                    1,
                ),
                STATUS_NOT_SUPPORTED
            );

            // Unlock before lock -> STATUS_RANGE_NOT_LOCKED and IOSB updated.
            assert_eq!(
                NtUnlockFile(a, iosb.as_mut_ptr(), &off, &len, &z_key),
                STATUS_RANGE_NOT_LOCKED
            );
            assert_eq!(read_iosb(&iosb), (STATUS_RANGE_NOT_LOCKED, 0));

            // Exclusive lock via NtLockFile with upper garbage in stack BOOLEAN slots.
            teb::set_last_error(0x2468);
            assert_eq!(
                NtLockFile(
                    a,
                    ev,
                    null(),
                    null_mut(),
                    iosb.as_mut_ptr(),
                    &off,
                    &len,
                    &z_key,
                    0xDEAD_BEEF_0000_0001usize,
                    0xCAFE_BABE_0000_0001usize,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x2468);
            assert_eq!(read_iosb(&iosb), (STATUS_SUCCESS, 0));
            assert_eq!(WaitForSingleObject(ev, 0), 0);

            // Conflicting read on handle b hits the shared kernel32 range ledger.
            let mut rbuf = [0u8; 4];
            let mut got = 0u32;
            let mut ov = file::OVERLAPPED {
                internal: 0,
                internal_high: 0,
                offset: 4,
                offset_high: 0,
                h_event: null_mut(),
            };
            assert_eq!(
                file::ReadFile(b, rbuf.as_mut_ptr().cast(), 4, &mut got, &mut ov),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_LOCK_VIOLATION);

            // Conflicting fail-immediately lock on b returns STATUS_LOCK_NOT_GRANTED.
            assert_eq!(
                NtLockFile(
                    b,
                    null_mut(),
                    null(),
                    null_mut(),
                    iosb.as_mut_ptr(),
                    &off,
                    &len,
                    null(),
                    1,
                    0xDEAD_0000usize, // low byte 0 => shared
                ),
                STATUS_LOCK_NOT_GRANTED
            );
            assert_eq!(read_iosb(&iosb), (STATUS_LOCK_NOT_GRANTED, 0));

            // Unlock from wrong handle b -> STATUS_RANGE_NOT_LOCKED; from a -> STATUS_SUCCESS.
            assert_eq!(
                NtUnlockFile(b, iosb.as_mut_ptr(), &off, &len, null()),
                STATUS_RANGE_NOT_LOCKED
            );
            assert_eq!(
                NtUnlockFile(a, iosb.as_mut_ptr(), &off, &len, null()),
                STATUS_SUCCESS
            );
            assert_eq!(read_iosb(&iosb), (STATUS_SUCCESS, 0));

            // Shared locks on both handles coexist when exclusive low byte is 0.
            assert_eq!(
                NtLockFile(
                    a,
                    null_mut(),
                    null(),
                    null_mut(),
                    iosb.as_mut_ptr(),
                    &off,
                    &len,
                    null(),
                    1,
                    0xFFFF_FF00usize,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtLockFile(
                    b,
                    null_mut(),
                    null(),
                    null_mut(),
                    iosb.as_mut_ptr(),
                    &off,
                    &len,
                    null(),
                    1,
                    0,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(NtUnlockFile(a, iosb.as_mut_ptr(), &off, &len, null()), STATUS_SUCCESS);
            assert_eq!(NtUnlockFile(b, iosb.as_mut_ptr(), &off, &len, null()), STATUS_SUCCESS);

            assert_eq!(CloseHandle(ev), TRUE);
            assert_eq!(CloseHandle(meta_only), TRUE);
            assert_eq!(CloseHandle(b), TRUE);
            assert_eq!(CloseHandle(a), TRUE);
        }
    }

    #[test]
    fn ea_set_query_enumerate_filter_delete_and_access_checks() {
        let fx = Fixture::new("ea");
        std::fs::write(fx.root.join("item.dat"), b"payload").unwrap();

        unsafe {
            let rw = fx.open("item.dat", GENERIC_RW, FILE_SHARE_ALL, OPEN_EXISTING, 0);
            let ro = fx.open("item.dat", GENERIC_READ, FILE_SHARE_ALL, OPEN_EXISTING, 0);
            let wo = fx.open("item.dat", GENERIC_WRITE, FILE_SHARE_ALL, OPEN_EXISTING, 0);
            let mut iosb = [0xAAu8; 16];
            let mut out = [0xCCu8; 128];

            // Handle classification matches Wine ntdll/tests/file.c.
            assert_eq!(
                NtQueryEaFile(
                    file::INVALID_HANDLE_VALUE,
                    iosb.as_mut_ptr(),
                    out.as_mut_ptr(),
                    out.len() as u32,
                    1,
                    null(),
                    0,
                    null(),
                    0,
                ),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(iosb, [0xAAu8; 16]);
            assert_eq!(out[0], 0xCC);

            assert_eq!(
                NtQueryEaFile(
                    0xdead_beefusize as HANDLE,
                    iosb.as_mut_ptr(),
                    out.as_mut_ptr(),
                    out.len() as u32,
                    1,
                    null(),
                    0,
                    null(),
                    0,
                ),
                STATUS_INVALID_HANDLE
            );

            // Empty file: zeroes buffer and preserves IOSB.
            assert_eq!(
                NtQueryEaFile(
                    ro,
                    iosb.as_mut_ptr(),
                    out.as_mut_ptr(),
                    16,
                    1,
                    null(),
                    0,
                    null(),
                    0,
                ),
                STATUS_NO_EAS_ON_FILE
            );
            assert_eq!(iosb, [0xAAu8; 16]);
            assert!(out[..16].iter().all(|&b| b == 0));
            assert_eq!(out[16], 0xCC);

            // Access checks: read-only cannot set, write-only cannot query.
            let mut set_buf = Vec::new();
            push_full_ea(&mut set_buf, FILE_NEED_EA, b"alpha", b"one", true);
            push_full_ea(&mut set_buf, 0, b"beta", b"two2", false);
            assert_eq!(
                NtSetEaFile(ro, iosb.as_mut_ptr(), set_buf.as_ptr(), set_buf.len() as u32),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtQueryEaFile(
                    wo,
                    iosb.as_mut_ptr(),
                    out.as_mut_ptr(),
                    out.len() as u32,
                    1,
                    null(),
                    0,
                    null(),
                    0,
                ),
                STATUS_ACCESS_DENIED
            );

            // Invalid flag rejected without mutating store.
            let mut bad_flag = Vec::new();
            push_full_ea(&mut bad_flag, 0x01, b"bad", b"x", false);
            assert_eq!(
                NtSetEaFile(rw, iosb.as_mut_ptr(), bad_flag.as_ptr(), bad_flag.len() as u32),
                STATUS_INVALID_EA_FLAG
            );
            assert_eq!(read_iosb(&iosb), (STATUS_INVALID_EA_FLAG, 0));

            // Set two EAs via rw, then read from distinct handle ro (same inode).
            assert_eq!(
                NtSetEaFile(rw, iosb.as_mut_ptr(), set_buf.as_ptr(), set_buf.len() as u32),
                STATUS_SUCCESS
            );
            assert_eq!(read_iosb(&iosb), (STATUS_SUCCESS, 0));

            // Single-entry enumeration + cursor + restart_scan via 9th slot.
            assert_eq!(
                NtQueryEaFile(ro, iosb.as_mut_ptr(), out.as_mut_ptr(), 4, 1, null(), 0, null(), 0),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(
                NtQueryEaFile(ro, iosb.as_mut_ptr(), out.as_mut_ptr(), 64, 1, null(), 0, null(), 0),
                STATUS_SUCCESS
            );
            let (st1, n1) = read_iosb(&iosb);
            assert_eq!(st1, STATUS_SUCCESS);
            assert_eq!(n1, ea_entry_unpadded_len(5, 3));
            assert_eq!(out[4], FILE_NEED_EA);
            assert_eq!(&out[8..14], b"ALPHA\0");
            assert_eq!(&out[14..17], b"one");

            assert_eq!(
                NtQueryEaFile(ro, iosb.as_mut_ptr(), out.as_mut_ptr(), 64, 1, null(), 0, null(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(&out[8..13], b"BETA\0");
            assert_eq!(&out[13..17], b"two2");

            assert_eq!(
                NtQueryEaFile(
                    ro,
                    iosb.as_mut_ptr(),
                    out.as_mut_ptr(),
                    64,
                    1,
                    null(),
                    0,
                    null(),
                    0xABCD_0000usize, // low byte 0 => no restart
                ),
                STATUS_NO_MORE_EAS
            );

            // Restart scan (low byte 1, upper garbage ignored).
            assert_eq!(
                NtQueryEaFile(
                    ro,
                    iosb.as_mut_ptr(),
                    out.as_mut_ptr(),
                    64,
                    0,
                    null(),
                    0,
                    null(),
                    0xABCD_0001usize,
                ),
                STATUS_SUCCESS
            );
            let next_off = u32::from_le_bytes(out[0..4].try_into().unwrap()) as usize;
            assert_eq!(next_off, align4(ea_entry_unpadded_len(5, 3)));
            assert_eq!(&out[next_off + 8..next_off + 13], b"BETA\0");

            // EaList lookup (case-insensitive) including a missing name.
            let mut get_list = Vec::new();
            push_get_ea(&mut get_list, b"Beta", true);
            push_get_ea(&mut get_list, b"missing", false);
            assert_eq!(
                NtQueryEaFile(
                    ro,
                    iosb.as_mut_ptr(),
                    out.as_mut_ptr(),
                    out.len() as u32,
                    0,
                    get_list.as_ptr(),
                    get_list.len() as u32,
                    null(),
                    0,
                ),
                STATUS_SUCCESS
            );
            let off2 = u32::from_le_bytes(out[0..4].try_into().unwrap()) as usize;
            assert_eq!(&out[8..13], b"BETA\0");
            assert_eq!(&out[off2 + 8..off2 + 16], b"MISSING\0");
            assert_eq!(u16::from_le_bytes(out[off2 + 6..off2 + 8].try_into().unwrap()), 0);

            // Delete ALPHA by setting zero-length value.
            let mut del_buf = Vec::new();
            push_full_ea(&mut del_buf, 0, b"alpha", b"", false);
            assert_eq!(
                NtSetEaFile(rw, iosb.as_mut_ptr(), del_buf.as_ptr(), del_buf.len() as u32),
                STATUS_SUCCESS
            );
            let idx2 = 2u32;
            assert_eq!(
                NtQueryEaFile(ro, iosb.as_mut_ptr(), out.as_mut_ptr(), 64, 1, null(), 0, &idx2, 0),
                STATUS_NONEXISTENT_EA_ENTRY
            );

            // File payload on disk is untouched.
            assert_eq!(std::fs::read(fx.root.join("item.dat")).unwrap(), b"payload");

            assert_eq!(CloseHandle(wo), TRUE);
            assert_eq!(CloseHandle(ro), TRUE);
            assert_eq!(CloseHandle(rw), TRUE);
        }
    }

    #[test]
    fn set_volume_information_updates_virtual_label_and_rejects_bad_classes() {
        let fx = Fixture::new("vol");
        std::fs::write(fx.root.join("probe.txt"), b"ok").unwrap();

        unsafe {
            let _restore = LabelGuard::capture();
            let rw = fx.open("probe.txt", GENERIC_RW, FILE_SHARE_ALL, CREATE_ALWAYS, 0);
            let ro = fx.open("probe.txt", GENERIC_READ, FILE_SHARE_ALL, OPEN_EXISTING, 0);
            let mut iosb = [0xEEu8; 16];

            // Build FILE_FS_LABEL_INFORMATION for "GUESTVOL".
            let name_w: Vec<u16> = "GUESTVOL".encode_utf16().collect();
            let mut info = Vec::with_capacity(4 + name_w.len() * 2);
            info.extend_from_slice(&((name_w.len() * 2) as u32).to_le_bytes());
            for ch in &name_w {
                info.extend_from_slice(&ch.to_le_bytes());
            }

            // Read-only handle denied; IOSB preserved.
            assert_eq!(
                NtSetVolumeInformationFile(
                    ro,
                    iosb.as_mut_ptr(),
                    info.as_ptr(),
                    info.len() as u32,
                    2,
                ),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(iosb, [0xEEu8; 16]);

            // Query-only class rejected honestly (no fake success).
            assert_eq!(
                NtSetVolumeInformationFile(
                    rw,
                    iosb.as_mut_ptr(),
                    info.as_ptr(),
                    info.len() as u32,
                    3,
                ),
                STATUS_INVALID_INFO_CLASS
            );
            assert_eq!(read_iosb(&iosb), (STATUS_INVALID_INFO_CLASS, 0));

            // Unsupported settable class rejected honestly.
            assert_eq!(
                NtSetVolumeInformationFile(
                    rw,
                    iosb.as_mut_ptr(),
                    info.as_ptr(),
                    info.len() as u32,
                    6,
                ),
                STATUS_NOT_SUPPORTED
            );

            // Set virtual label and read it back via GetVolumeInformationW.
            teb::set_last_error(0x369C);
            assert_eq!(
                NtSetVolumeInformationFile(
                    rw,
                    iosb.as_mut_ptr(),
                    info.as_ptr(),
                    info.len() as u32,
                    2,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x369C);
            assert_eq!(read_iosb(&iosb), (STATUS_SUCCESS, 0));

            let mut readback = [0u16; 32];
            assert_ne!(
                file::GetVolumeInformationW(
                    null(),
                    readback.as_mut_ptr(),
                    readback.len() as u32,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    0,
                ),
                FALSE
            );
            let nul = readback.iter().position(|&c| c == 0).unwrap();
            assert_eq!(String::from_utf16_lossy(&readback[..nul]), "GUESTVOL");

            // Invalid character in label fails with STATUS_INVALID_VOLUME_LABEL.
            let bad_w: Vec<u16> = "BAD*NAME".encode_utf16().collect();
            let mut bad_info = Vec::with_capacity(4 + bad_w.len() * 2);
            bad_info.extend_from_slice(&((bad_w.len() * 2) as u32).to_le_bytes());
            for ch in &bad_w {
                bad_info.extend_from_slice(&ch.to_le_bytes());
            }
            assert_eq!(
                NtSetVolumeInformationFile(
                    rw,
                    iosb.as_mut_ptr(),
                    bad_info.as_ptr(),
                    bad_info.len() as u32,
                    2,
                ),
                STATUS_INVALID_VOLUME_LABEL
            );

            assert_eq!(CloseHandle(ro), TRUE);
            assert_eq!(CloseHandle(rw), TRUE);
        }
    }
}
