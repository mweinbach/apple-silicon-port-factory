//! Native named pipe creation, mailslot creation, and file-system control I/O.
//!
//! Adapted from Wine 12.0-rc2 dlls/ntdll/unix/file.c (NtCreateNamedPipeFile,
//! NtCreateMailslotFile, NtFsControlFile), server/named_pipe.c,
//! server/mailslot.c, dlls/kernelbase/sync.c, dlls/ntdll/tests/{file,pipe}.c,
//! and include/{ntstatus,winioctl,winternl}.h.
//! Copyright 1993 Erik Bos, 1996, 1998, 2004 Alexandre Julliard,
//! 2003 Eric Pouech, 2003, 2005 Mike McCormack and Wine contributors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! All handles share the real process-local Win32 named pipe, mailslot, file,
//! and token backends in `kernel32::file` and `ntdll::token_access`.

use super::{
    registry::{counted, read, writable, write},
    sync_objects::OBJ_CASE_INSENSITIVE,
    token_access::RtlImpersonateSelf,
    OBJ_INHERIT, OBJ_OPENIF, STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_BUFFER_OVERFLOW,
    STATUS_BUFFER_TOO_SMALL, STATUS_INFO_LENGTH_MISMATCH, STATUS_INVALID_DEVICE_REQUEST,
    STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, STATUS_NO_MEMORY,
    STATUS_OBJECT_NAME_COLLISION, STATUS_OBJECT_NAME_INVALID, STATUS_OBJECT_NAME_NOT_FOUND,
    STATUS_OBJECT_PATH_NOT_FOUND, STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
    UNICODE_STRING,
};
use crate::{
    handles::{self, Event, KObject, CURRENT_PROCESS, CURRENT_THREAD},
    kernel32::{file, memory},
    strings::to_wide_z,
    teb,
    types::{err, now_filetime, BOOL, FALSE, HANDLE, NTSTATUS, TRUE},
};
use std::{ffi::c_void, ptr, sync::Arc};

// NTSTATUS constants verified against Wine 12.0-rc2 include/ntstatus.h.
const STATUS_PENDING: NTSTATUS = 0x0000_0103;
const STATUS_OBJECT_PATH_SYNTAX_BAD: NTSTATUS = 0xC000_003Bu32 as i32;
const STATUS_SHARING_VIOLATION: NTSTATUS = 0xC000_0043u32 as i32;
const STATUS_MEDIA_WRITE_PROTECTED: NTSTATUS = 0xC000_00A2u32 as i32;
const STATUS_INSTANCE_NOT_AVAILABLE: NTSTATUS = 0xC000_00ABu32 as i32;
const STATUS_INVALID_PIPE_STATE: NTSTATUS = 0xC000_00ADu32 as i32;
const STATUS_PIPE_BUSY: NTSTATUS = 0xC000_00AEu32 as i32;
const STATUS_ILLEGAL_FUNCTION: NTSTATUS = 0xC000_00AFu32 as i32;
const STATUS_PIPE_DISCONNECTED: NTSTATUS = 0xC000_00B0u32 as i32;
const STATUS_PIPE_CLOSING: NTSTATUS = 0xC000_00B1u32 as i32;
const STATUS_PIPE_CONNECTED: NTSTATUS = 0xC000_00B2u32 as i32;
const STATUS_PIPE_LISTENING: NTSTATUS = 0xC000_00B3u32 as i32;
const STATUS_INVALID_READ_MODE: NTSTATUS = 0xC000_00B4u32 as i32;
const STATUS_IO_TIMEOUT: NTSTATUS = 0xC000_00B5u32 as i32;
const STATUS_BAD_NETWORK_PATH: NTSTATUS = 0xC000_00BEu32 as i32;
const STATUS_NAME_TOO_LONG: NTSTATUS = 0xC000_0106u32 as i32;
const STATUS_CANCELLED: NTSTATUS = 0xC000_0120u32 as i32;
const STATUS_PIPE_BROKEN: NTSTATUS = 0xC000_014Bu32 as i32;
const STATUS_NOT_FOUND: NTSTATUS = 0xC000_0225u32 as i32;
const STATUS_NOT_A_REPARSE_POINT: NTSTATUS = 0xC000_0275u32 as i32;
const STATUS_IO_REPARSE_DATA_INVALID: NTSTATUS = 0xC000_0278u32 as i32;

// Dispositions and I/O status information values (include/winternl.h).
const FILE_OPEN: u32 = 1;
const FILE_CREATE: u32 = 2;
const FILE_OPEN_IF: u32 = 3;
const FILE_OPENED: usize = 1;
const FILE_CREATED: usize = 2;

// Create options & Win32 open/access flags.
const FILE_DIRECTORY_FILE: u32 = 0x0000_0001;
const FILE_WRITE_THROUGH: u32 = 0x0000_0002;
const FILE_SYNCHRONOUS_IO_ALERT: u32 = 0x0000_0010;
const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0000_0020;
const FILE_SHARE_READ: u32 = 1;
const FILE_SHARE_WRITE: u32 = 2;
const FILE_READ_DATA: u32 = 0x0000_0001;
const FILE_WRITE_DATA: u32 = 0x0000_0002;
const FILE_APPEND_DATA: u32 = 0x0000_0004;
const GENERIC_ALL: u32 = 0x1000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_READ: u32 = 0x8000_0000;
const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const FILE_FLAG_WRITE_THROUGH: u32 = 0x8000_0000;

// Named pipe modes and states (include/winbase.h, include/winternl.h).
const PIPE_ACCESS_INBOUND: u32 = 1;
const PIPE_ACCESS_OUTBOUND: u32 = 2;
const PIPE_ACCESS_DUPLEX: u32 = 3;
const PIPE_SERVER_END: u32 = 1;
const PIPE_NOWAIT: u32 = 1;
const PIPE_READMODE_MESSAGE: u32 = 2;
const PIPE_TYPE_MESSAGE: u32 = 4;
const PIPE_UNLIMITED_INSTANCES: u32 = 255;
const FILE_PIPE_CONNECTED_STATE: u32 = 3;

// Win32 error codes returned by kernel32::file backends.
const ERROR_BAD_NETPATH: u32 = 53;
const ERROR_SEM_TIMEOUT: u32 = 121;
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
const ERROR_BAD_PIPE: u32 = 230;
const ERROR_PIPE_BUSY: u32 = 231;
const ERROR_NO_DATA: u32 = 232;
const ERROR_PIPE_NOT_CONNECTED: u32 = 233;
const ERROR_PIPE_CONNECTED: u32 = 535;
const ERROR_PIPE_LISTENING: u32 = 536;
const ERROR_OPERATION_ABORTED: u32 = 995;
const ERROR_NOT_A_REPARSE_POINT: u32 = 4390;
const ERROR_INVALID_REPARSE_DATA: u32 = 4392;

// FSCTL codes verified against Wine 12.0-rc2 include/winioctl.h.
const FSCTL_LOCK_VOLUME: u32 = 0x0009_0018;
const FSCTL_UNLOCK_VOLUME: u32 = 0x0009_001C;
const FSCTL_IS_VOLUME_MOUNTED: u32 = 0x0009_0028;
const FSCTL_GET_COMPRESSION: u32 = 0x0009_003C;
const FSCTL_SET_COMPRESSION: u32 = 0x0009_C040;
const FSCTL_GET_NTFS_VOLUME_DATA: u32 = 0x0009_0064;
const FSCTL_GET_OBJECT_ID: u32 = 0x0009_009C;
const FSCTL_GET_REPARSE_POINT: u32 = 0x0009_00A8;
const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;
const FSCTL_SET_ZERO_DATA: u32 = 0x0009_80C8;
const FSCTL_QUERY_ALLOCATED_RANGES: u32 = 0x0009_40CF;

const FSCTL_PIPE_DISCONNECT: u32 = 0x0011_0004;
const FSCTL_PIPE_LISTEN: u32 = 0x0011_0008;
const FSCTL_PIPE_PEEK: u32 = 0x0011_400C;
const FSCTL_PIPE_TRANSCEIVE: u32 = 0x0011_C017;
const FSCTL_PIPE_WAIT: u32 = 0x0011_0018;
const FSCTL_PIPE_IMPERSONATE: u32 = 0x0011_001C;
const FSCTL_PIPE_QUERY_CLIENT_PROCESS: u32 = 0x0011_0024;
const FSCTL_PIPE_GET_CONNECTION_ATTRIBUTE: u32 = 0x0011_0030;

const SECURITY_IMPERSONATION: u32 = 2;

/// Native NT calls do not disturb the Win32 last-error slot.
struct SaveLastError(u32);

impl SaveLastError {
    fn capture() -> Self {
        Self(teb::last_error())
    }
}

impl Drop for SaveLastError {
    fn drop(&mut self) {
        teb::set_last_error(self.0);
    }
}

#[repr(C)]
struct SecurityAttributes {
    n_length: u32,
    _pad: u32,
    security_descriptor: *mut c_void,
    inherit_handle: BOOL,
}

impl SecurityAttributes {
    fn from_oa_flags(flags: u32) -> Self {
        Self {
            n_length: std::mem::size_of::<Self>() as u32,
            _pad: 0,
            security_descriptor: ptr::null_mut(),
            inherit_handle: if flags & OBJ_INHERIT != 0 { TRUE } else { FALSE },
        }
    }
}

fn map_win32_error(code: u32) -> NTSTATUS {
    match code {
        err::ERROR_INVALID_FUNCTION => STATUS_INVALID_DEVICE_REQUEST,
        err::ERROR_FILE_NOT_FOUND => STATUS_OBJECT_NAME_NOT_FOUND,
        err::ERROR_PATH_NOT_FOUND => STATUS_OBJECT_PATH_NOT_FOUND,
        err::ERROR_ACCESS_DENIED => STATUS_ACCESS_DENIED,
        err::ERROR_INVALID_HANDLE => STATUS_INVALID_HANDLE,
        err::ERROR_NOT_ENOUGH_MEMORY | err::ERROR_OUTOFMEMORY => STATUS_NO_MEMORY,
        err::ERROR_WRITE_PROTECT => STATUS_MEDIA_WRITE_PROTECTED,
        err::ERROR_SHARING_VIOLATION => STATUS_SHARING_VIOLATION,
        err::ERROR_NOT_SUPPORTED => STATUS_NOT_SUPPORTED,
        ERROR_BAD_NETPATH => STATUS_BAD_NETWORK_PATH,
        err::ERROR_FILE_EXISTS | err::ERROR_ALREADY_EXISTS => STATUS_OBJECT_NAME_COLLISION,
        err::ERROR_INVALID_PARAMETER => STATUS_INVALID_PARAMETER,
        err::ERROR_BROKEN_PIPE => STATUS_PIPE_BROKEN,
        ERROR_SEM_TIMEOUT => STATUS_IO_TIMEOUT,
        err::ERROR_INSUFFICIENT_BUFFER => STATUS_BUFFER_TOO_SMALL,
        err::ERROR_INVALID_NAME => STATUS_OBJECT_NAME_INVALID,
        ERROR_FILENAME_EXCED_RANGE => STATUS_NAME_TOO_LONG,
        ERROR_BAD_PIPE => STATUS_INVALID_PIPE_STATE,
        ERROR_PIPE_BUSY => STATUS_PIPE_BUSY,
        ERROR_NO_DATA => STATUS_PIPE_CLOSING,
        ERROR_PIPE_NOT_CONNECTED => STATUS_PIPE_DISCONNECTED,
        err::ERROR_MORE_DATA => STATUS_BUFFER_OVERFLOW,
        ERROR_PIPE_CONNECTED => STATUS_PIPE_CONNECTED,
        ERROR_PIPE_LISTENING => STATUS_PIPE_LISTENING,
        ERROR_OPERATION_ABORTED => STATUS_CANCELLED,
        err::ERROR_IO_PENDING => STATUS_PENDING,
        err::ERROR_NOACCESS => STATUS_ACCESS_VIOLATION,
        err::ERROR_NOT_FOUND => STATUS_NOT_FOUND,
        ERROR_NOT_A_REPARSE_POINT => STATUS_NOT_A_REPARSE_POINT,
        ERROR_INVALID_REPARSE_DATA => STATUS_IO_REPARSE_DATA_INVALID,
        _ => STATUS_UNSUCCESSFUL,
    }
}

struct ParsedObjectAttributes {
    root: HANDLE,
    name: Option<String>,
    flags: u32,
}

unsafe fn parse_object_attributes(attr: *const c_void) -> Result<ParsedObjectAttributes, NTSTATUS> {
    if attr.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let raw = read::<48>(attr.cast())?;
    if u32::from_le_bytes(raw[0..4].try_into().unwrap()) != 48 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let root = usize::from_le_bytes(raw[8..16].try_into().unwrap()) as HANDLE;
    let name_ptr = usize::from_le_bytes(raw[16..24].try_into().unwrap()) as *const UNICODE_STRING;
    let flags = u32::from_le_bytes(raw[24..28].try_into().unwrap());
    if flags & !(OBJ_INHERIT | OBJ_CASE_INSENSITIVE | OBJ_OPENIF) != 0
        || raw[32..48].iter().any(|&b| b != 0)
    {
        return Err(STATUS_NOT_SUPPORTED);
    }
    let name = if name_ptr.is_null() {
        None
    } else {
        Some(counted(name_ptr, false)?)
    };
    Ok(ParsedObjectAttributes { root, name, flags })
}

fn strip_ascii_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &text[prefix.len()..])
}

fn is_pipe_device_path(path: &str) -> bool {
    let norm = path.replace('/', "\\");
    norm.eq_ignore_ascii_case(r"\Device\NamedPipe")
        || norm.eq_ignore_ascii_case(r"\??\pipe")
        || norm.eq_ignore_ascii_case(r"\DosDevices\pipe")
        || norm.eq_ignore_ascii_case(r"\\.\pipe")
        || norm.eq_ignore_ascii_case(r"\\?\pipe")
}

fn is_pipe_dir_path(path: &str) -> bool {
    let norm = path.replace('/', "\\");
    norm.eq_ignore_ascii_case(r"\Device\NamedPipe\")
        || norm.eq_ignore_ascii_case(r"\??\pipe\")
        || norm.eq_ignore_ascii_case(r"\DosDevices\pipe\")
        || norm.eq_ignore_ascii_case(r"\\.\pipe\")
        || norm.eq_ignore_ascii_case(r"\\?\pipe\")
}

fn is_mailslot_root_path(path: &str) -> bool {
    let norm = path.replace('/', "\\");
    let trimmed = norm.trim_end_matches('\\');
    trimmed.eq_ignore_ascii_case(r"\Device\Mailslot")
        || trimmed.eq_ignore_ascii_case(r"\??\mailslot")
        || trimmed.eq_ignore_ascii_case(r"\DosDevices\mailslot")
        || trimmed.eq_ignore_ascii_case(r"\\.\mailslot")
        || trimmed.eq_ignore_ascii_case(r"\\?\mailslot")
}

fn resolve_pipe_win32_path(oa: &ParsedObjectAttributes) -> Result<String, NTSTATUS> {
    if !oa.root.is_null() {
        let Some((root_path, _)) = file::file_win_path(oa.root) else {
            return Err(
                if handles::get(oa.root).is_some()
                    || oa.root == CURRENT_PROCESS
                    || oa.root == CURRENT_THREAD
                {
                    STATUS_OBJECT_TYPE_MISMATCH
                } else {
                    STATUS_INVALID_HANDLE
                },
            );
        };
        if !is_pipe_dir_path(&root_path) {
            return Err(STATUS_OBJECT_NAME_INVALID);
        }
        let Some(ref rel) = oa.name else {
            return Err(STATUS_OBJECT_NAME_INVALID);
        };
        if rel.is_empty() || rel.starts_with('\\') || rel.contains('\0') {
            return Err(STATUS_OBJECT_NAME_INVALID);
        }
        return Ok(format!(r"\\.\pipe\{rel}"));
    }

    let Some(ref raw) = oa.name else {
        return Err(STATUS_OBJECT_PATH_SYNTAX_BAD);
    };
    if raw.is_empty() || !raw.starts_with('\\') {
        return Err(STATUS_OBJECT_PATH_SYNTAX_BAD);
    }
    if raw.contains('\0') {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    let tail = strip_ascii_prefix(raw, r"\Device\NamedPipe\")
        .or_else(|| strip_ascii_prefix(raw, r"\??\pipe\"))
        .or_else(|| strip_ascii_prefix(raw, r"\DosDevices\pipe\"));
    match tail {
        Some(rest) if !rest.is_empty() => Ok(format!(r"\\.\pipe\{rest}")),
        _ => Err(STATUS_OBJECT_NAME_INVALID),
    }
}

fn resolve_mailslot_win32_path(oa: &ParsedObjectAttributes) -> Result<String, NTSTATUS> {
    if !oa.root.is_null() {
        let Some((root_path, _)) = file::file_win_path(oa.root) else {
            return Err(
                if handles::get(oa.root).is_some()
                    || oa.root == CURRENT_PROCESS
                    || oa.root == CURRENT_THREAD
                {
                    STATUS_OBJECT_TYPE_MISMATCH
                } else {
                    STATUS_INVALID_HANDLE
                },
            );
        };
        if !is_mailslot_root_path(&root_path) {
            return Err(STATUS_OBJECT_NAME_INVALID);
        }
        let Some(ref rel) = oa.name else {
            return Err(STATUS_OBJECT_NAME_INVALID);
        };
        if rel.is_empty() || rel.starts_with('\\') || rel.contains('\0') {
            return Err(STATUS_OBJECT_NAME_INVALID);
        }
        return Ok(format!(r"\\.\mailslot\{rel}"));
    }

    let Some(ref raw) = oa.name else {
        return Err(STATUS_OBJECT_PATH_SYNTAX_BAD);
    };
    if raw.is_empty() || !raw.starts_with('\\') {
        return Err(STATUS_OBJECT_PATH_SYNTAX_BAD);
    }
    if raw.contains('\0') {
        return Err(STATUS_OBJECT_NAME_INVALID);
    }
    let tail = strip_ascii_prefix(raw, r"\Device\Mailslot\")
        .or_else(|| strip_ascii_prefix(raw, r"\??\mailslot\"))
        .or_else(|| strip_ascii_prefix(raw, r"\DosDevices\mailslot\"));
    match tail {
        Some(rest) if !rest.is_empty() => Ok(format!(r"\\.\mailslot\{rest}")),
        _ => Err(STATUS_OBJECT_NAME_INVALID),
    }
}

unsafe fn pipe_timeout_ms(timeout: *const i64) -> Result<u32, NTSTATUS> {
    if timeout.is_null() {
        return Ok(0);
    }
    let raw = i64::from_le_bytes(read::<8>(timeout.cast())?);
    if raw > 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if raw == 0 {
        return Ok(0);
    }
    let ticks = raw.unsigned_abs();
    let ms = ticks.div_ceil(10_000).min(u32::MAX as u64) as u32;
    Ok(ms)
}

unsafe fn mailslot_timeout_ms(timeout: *const i64) -> Result<u32, NTSTATUS> {
    if timeout.is_null() {
        return Ok(u32::MAX);
    }
    let raw = i64::from_le_bytes(read::<8>(timeout.cast())?);
    if raw == -1 || raw == i64::MAX || raw == i64::MIN {
        return Ok(u32::MAX);
    }
    if raw == 0 {
        return Ok(0);
    }
    if raw > 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let ticks = raw.unsigned_abs();
    let ms = ticks.div_ceil(10_000).min((u32::MAX - 1) as u64) as u32;
    Ok(ms)
}

fn wait_pipe_timeout_ms(timeout_specified: bool, raw: i64) -> u32 {
    if !timeout_specified {
        return 0; // NMPWAIT_USE_DEFAULT_WAIT
    }
    if raw == i64::MAX || raw == i64::MIN || raw == -1 {
        return u32::MAX; // NMPWAIT_WAIT_FOREVER
    }
    if raw == 0 {
        return 1;
    }
    if raw < 0 {
        let ms = raw.unsigned_abs().div_ceil(10_000);
        return ms.clamp(1, (u32::MAX - 1) as u64) as u32;
    }
    // Positive absolute FILETIME.
    let now = now_filetime() as i64;
    if raw <= now {
        1
    } else {
        let diff = (raw - now) as u64;
        diff.div_ceil(10_000).clamp(1, (u32::MAX - 1) as u64) as u32
    }
}

unsafe fn write_iosb_status(iosb: *mut u8, status: NTSTATUS) {
    let _ = write(iosb, &(status as u32).to_le_bytes());
}

unsafe fn write_iosb_full(iosb: *mut u8, status: NTSTATUS, information: usize) {
    let _ = write(iosb, &(status as u32).to_le_bytes());
    let _ = write(iosb.wrapping_add(8), &information.to_le_bytes());
}

fn validate_event_no_reset(event: HANDLE) -> Result<Option<Arc<Event>>, NTSTATUS> {
    if event.is_null() {
        return Ok(None);
    }
    if let Some(ev) = handles::get_as::<Event>(event) {
        return Ok(Some(ev));
    }
    let raw = event as usize;
    if raw & 1 != 0 && raw > 1 {
        if let Some(ev) = handles::get_as::<Event>((raw & !1) as HANDLE) {
            return Ok(Some(ev));
        }
    }
    if handles::get(event).is_some() || event == CURRENT_PROCESS || event == CURRENT_THREAD {
        Err(STATUS_OBJECT_TYPE_MISMATCH)
    } else {
        Err(STATUS_INVALID_HANDLE)
    }
}

fn check_handle_is_file(handle: HANDLE) -> Result<Option<Arc<file::FileObj>>, NTSTATUS> {
    if let Some(f) = file::get_file(handle) {
        return Ok(Some(f));
    }
    if let Some(obj) = handles::get(handle) {
        if obj.type_name() == "File" {
            // Valid non-FileObj file handle (for example, a mailslot handle).
            return Ok(None);
        }
        return Err(STATUS_OBJECT_TYPE_MISMATCH);
    }
    if handle == CURRENT_PROCESS || handle == CURRENT_THREAD {
        Err(STATUS_OBJECT_TYPE_MISMATCH)
    } else {
        Err(STATUS_INVALID_HANDLE)
    }
}

/// Heap-pinned `OVERLAPPED` + private manual-reset completion event bridging an
/// overlapped `kernel32::file` pipe operation back into an NT `IO_STATUS_BLOCK`
/// and optional caller event / IOCP completion context.
struct OwnedOverlapped {
    handle: HANDLE,
    ov: Box<file::OVERLAPPED>,
    priv_event: HANDLE,
    priv_ev_arc: Arc<Event>,
    armed: bool,
}

unsafe impl Send for OwnedOverlapped {}

impl Drop for OwnedOverlapped {
    fn drop(&mut self) {
        if self.armed {
            unsafe {
                let _ = file::CancelIoEx(self.handle, &mut *self.ov);
            }
            let obj: Arc<dyn KObject> = self.priv_ev_arc.clone();
            let _ = handles::wait_for(&[obj], false, u32::MAX, false);
        }
        if !self.priv_event.is_null() {
            handles::close(self.priv_event);
        }
    }
}

impl OwnedOverlapped {
    fn new(handle: HANDLE) -> Self {
        let priv_ev_arc = Arc::new(Event::new(true, false, None));
        let priv_event = handles::insert(priv_ev_arc.clone());
        let ov = Box::new(file::OVERLAPPED {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            // Bit 0 suppresses IOCP delivery on this internal OVERLAPPED so the
            // completion bridge delivers once with the caller's apc_context.
            h_event: ((priv_event as usize) | 1) as HANDLE,
        });
        Self {
            handle,
            ov,
            priv_event,
            priv_ev_arc,
            armed: false,
        }
    }
}

unsafe fn finish_overlapped_pipe_op(
    file_obj: Arc<file::FileObj>,
    caller_event: Option<Arc<Event>>,
    iosb: *mut u8,
    apc_context: usize,
    mut owned: OwnedOverlapped,
    ok: BOOL,
    immediate_bytes: usize,
) -> NTSTATUS {
    if ok != FALSE {
        drop(owned);
        file::complete_native_file_io(
            &file_obj,
            caller_event,
            iosb,
            apc_context,
            STATUS_SUCCESS as usize,
            immediate_bytes,
            true,
        );
        return STATUS_SUCCESS;
    }

    let win32_err = teb::last_error();
    if win32_err == err::ERROR_MORE_DATA {
        drop(owned);
        file::complete_native_file_io(
            &file_obj,
            caller_event,
            iosb,
            apc_context,
            STATUS_BUFFER_OVERFLOW as u32 as usize,
            immediate_bytes,
            true,
        );
        return STATUS_BUFFER_OVERFLOW;
    }

    if win32_err != err::ERROR_IO_PENDING {
        drop(owned);
        return map_win32_error(win32_err);
    }

    // Write STATUS_PENDING before spawning the bridge thread so the initial
    // state strictly happens-before the final completion store. Arm Drop so
    // an OOM thread-spawn failure cancels and drains before freeing `ov`.
    owned.armed = true;
    write_iosb_full(iosb, STATUS_PENDING, 0);
    let iosb_addr = iosb as usize;
    let spawned = std::thread::Builder::new()
        .name("nt-fsctl-async".to_owned())
        .spawn(move || {
            let obj: Arc<dyn KObject> = owned.priv_ev_arc.clone();
            let _ = handles::wait_for(&[obj], false, u32::MAX, false);
            owned.armed = false;
            unsafe {
                let status = file::load_ov_internal(&mut *owned.ov);
                let bytes = file::load_ov_internal_high(&mut *owned.ov);
                if memory::guest_io_accessible(iosb_addr, 16, true) {
                    file::complete_native_file_io(
                        &file_obj,
                        caller_event,
                        iosb_addr as *mut u8,
                        apc_context,
                        status,
                        bytes,
                        false,
                    );
                } else if let Some(ev) = caller_event {
                    ev.set();
                }
            }
            drop(owned);
        });

    match spawned {
        Ok(_) => STATUS_PENDING,
        Err(_) => STATUS_NO_MEMORY,
    }
}

fn pipe_access_ok(file_obj: &file::FileObj, need_read: bool, need_write: bool) -> bool {
    let read_ok = !need_read || (file_obj.access & (GENERIC_READ | GENERIC_ALL | FILE_READ_DATA)) != 0;
    let write_ok = !need_write
        || (file_obj.access & (GENERIC_WRITE | GENERIC_ALL | FILE_WRITE_DATA | FILE_APPEND_DATA)) != 0;
    read_ok && write_ok
}

unsafe fn query_pipe_flags(handle: HANDLE) -> Result<u32, NTSTATUS> {
    let mut flags = 0u32;
    if file::GetNamedPipeInfo(handle, &mut flags, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) != FALSE {
        Ok(flags)
    } else {
        Err(map_win32_error(teb::last_error()))
    }
}

unsafe fn fsctl_pipe_listen(
    handle: HANDLE,
    file_obj: Arc<file::FileObj>,
    event: Option<Arc<Event>>,
    iosb: *mut u8,
    apc_context: usize,
) -> NTSTATUS {
    let flags = match query_pipe_flags(handle) {
        Ok(f) => f,
        Err(STATUS_PIPE_DISCONNECTED) => return STATUS_ILLEGAL_FUNCTION,
        Err(STATUS_NOT_SUPPORTED) => return STATUS_INVALID_DEVICE_REQUEST,
        Err(st) => return st,
    };
    if flags & PIPE_SERVER_END == 0 {
        return STATUS_ILLEGAL_FUNCTION;
    }

    if file_obj.flags & FILE_FLAG_OVERLAPPED == 0 {
        let ok = file::ConnectNamedPipe(handle, ptr::null_mut());
        if ok != FALSE {
            file::complete_native_file_io(
                &file_obj,
                event,
                iosb,
                apc_context,
                STATUS_SUCCESS as usize,
                0,
                true,
            );
            STATUS_SUCCESS
        } else {
            match teb::last_error() {
                err::ERROR_INVALID_HANDLE => STATUS_ILLEGAL_FUNCTION,
                other => map_win32_error(other),
            }
        }
    } else {
        let mut owned = OwnedOverlapped::new(handle);
        let ov_ptr: *mut file::OVERLAPPED = &mut *owned.ov;
        let ok = file::ConnectNamedPipe(handle, ov_ptr);
        if ok == FALSE && teb::last_error() == err::ERROR_INVALID_HANDLE {
            drop(owned);
            return STATUS_ILLEGAL_FUNCTION;
        }
        finish_overlapped_pipe_op(file_obj, event, iosb, apc_context, owned, ok, 0)
    }
}

unsafe fn fsctl_pipe_disconnect(
    handle: HANDLE,
    file_obj: &file::FileObj,
    event: Option<Arc<Event>>,
    iosb: *mut u8,
    apc_context: usize,
) -> NTSTATUS {
    let flags = match query_pipe_flags(handle) {
        Ok(f) => f,
        Err(STATUS_PIPE_DISCONNECTED) | Err(STATUS_NOT_SUPPORTED) => {
            return STATUS_INVALID_DEVICE_REQUEST;
        }
        Err(st) => return st,
    };
    if flags & PIPE_SERVER_END == 0 {
        return STATUS_INVALID_DEVICE_REQUEST;
    }
    let mut pid = 0u32;
    if file::GetNamedPipeClientProcessId(handle, &mut pid) == FALSE {
        return match teb::last_error() {
            err::ERROR_NOT_FOUND => STATUS_PIPE_LISTENING,
            ERROR_PIPE_NOT_CONNECTED => STATUS_PIPE_DISCONNECTED,
            _ => STATUS_INVALID_DEVICE_REQUEST,
        };
    }
    if file::DisconnectNamedPipe(handle) != FALSE {
        file::complete_native_file_io(
            file_obj,
            event,
            iosb,
            apc_context,
            STATUS_SUCCESS as usize,
            0,
            true,
        );
        STATUS_SUCCESS
    } else {
        match teb::last_error() {
            err::ERROR_INVALID_HANDLE => STATUS_INVALID_DEVICE_REQUEST,
            other => map_win32_error(other),
        }
    }
}

unsafe fn fsctl_pipe_peek(
    handle: HANDLE,
    file_obj: &file::FileObj,
    event: Option<Arc<Event>>,
    iosb: *mut u8,
    apc_context: usize,
    output_buffer: *mut c_void,
    output_length: u32,
) -> NTSTATUS {
    const HEADER_SIZE: usize = 16; // offsetof(FILE_PIPE_PEEK_BUFFER, Data)
    if (output_length as usize) < HEADER_SIZE {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    if !pipe_access_ok(file_obj, true, false) {
        return STATUS_ACCESS_DENIED;
    }
    let (is_server, is_message) = match query_pipe_flags(handle) {
        Ok(flags) => ((flags & PIPE_SERVER_END) != 0, (flags & PIPE_TYPE_MESSAGE) != 0),
        Err(STATUS_PIPE_DISCONNECTED) => return STATUS_PIPE_DISCONNECTED,
        Err(STATUS_NOT_SUPPORTED) => (false, false), // raw POSIX pipe fallback
        Err(st) => return st,
    };
    if is_server {
        let mut pid = 0u32;
        if file::GetNamedPipeClientProcessId(handle, &mut pid) == FALSE {
            return match teb::last_error() {
                err::ERROR_NOT_FOUND | ERROR_PIPE_LISTENING => STATUS_INVALID_PIPE_STATE,
                ERROR_PIPE_NOT_CONNECTED => STATUS_INVALID_PIPE_STATE,
                other => map_win32_error(other),
            };
        }
    }

    let data_cap = (output_length as usize) - HEADER_SIZE;
    let mut stage = Vec::new();
    if data_cap > 0 {
        if stage.try_reserve_exact(data_cap).is_err() {
            return STATUS_NO_MEMORY;
        }
        stage.resize(data_cap, 0u8);
    }

    let mut read_bytes = 0u32;
    let mut avail_bytes = 0u32;
    let mut left_bytes = 0u32;
    let data_ptr = if data_cap > 0 {
        stage.as_mut_ptr().cast()
    } else {
        ptr::null_mut()
    };
    let ok = file::PeekNamedPipe(
        handle,
        data_ptr,
        data_cap as u32,
        &mut read_bytes,
        &mut avail_bytes,
        &mut left_bytes,
    );
    if ok == FALSE {
        return match teb::last_error() {
            ERROR_PIPE_LISTENING => STATUS_INVALID_PIPE_STATE,
            other => map_win32_error(other),
        };
    }

    let copied = (read_bytes as usize).min(data_cap);
    let message_length = if is_message && avail_bytes > 0 {
        read_bytes.saturating_add(left_bytes)
    } else {
        0
    };
    let mut header = [0u8; HEADER_SIZE];
    header[0..4].copy_from_slice(&FILE_PIPE_CONNECTED_STATE.to_le_bytes());
    header[4..8].copy_from_slice(&avail_bytes.to_le_bytes());
    header[8..12].copy_from_slice(&0u32.to_le_bytes()); // NumberOfMessages (Wine server/named_pipe.c)
    header[12..16].copy_from_slice(&message_length.to_le_bytes());

    if let Err(st) = write(output_buffer.cast(), &header) {
        return st;
    }
    if copied > 0 {
        if let Err(st) = write(output_buffer.cast::<u8>().wrapping_add(HEADER_SIZE), &stage[..copied]) {
            return st;
        }
    }

    let status = if is_message && message_length > read_bytes {
        STATUS_BUFFER_OVERFLOW
    } else {
        STATUS_SUCCESS
    };
    file::complete_native_file_io(
        file_obj,
        event,
        iosb,
        apc_context,
        status as u32 as usize,
        HEADER_SIZE + copied,
        true,
    );
    status
}

unsafe fn fsctl_pipe_transceive(
    handle: HANDLE,
    file_obj: Arc<file::FileObj>,
    event: Option<Arc<Event>>,
    iosb: *mut u8,
    apc_context: usize,
    input_buffer: *const c_void,
    input_length: u32,
    output_buffer: *mut c_void,
    output_length: u32,
) -> NTSTATUS {
    if !pipe_access_ok(&file_obj, true, true) {
        return STATUS_ACCESS_DENIED;
    }
    let flags = match query_pipe_flags(handle) {
        Ok(f) => f,
        Err(STATUS_PIPE_DISCONNECTED) => return STATUS_PIPE_DISCONNECTED,
        Err(STATUS_NOT_SUPPORTED) => return STATUS_INVALID_DEVICE_REQUEST,
        Err(st) => return st,
    };
    if flags & PIPE_SERVER_END != 0 {
        let mut pid = 0u32;
        if file::GetNamedPipeClientProcessId(handle, &mut pid) == FALSE {
            return STATUS_INVALID_PIPE_STATE;
        }
    }
    let mut state = 0u32;
    if file::GetNamedPipeHandleStateW(
        handle,
        &mut state,
        ptr::null_mut(),
        ptr::null_mut(),
        ptr::null_mut(),
        ptr::null_mut(),
        0,
    ) == FALSE
    {
        return map_win32_error(teb::last_error());
    }
    if state & PIPE_READMODE_MESSAGE == 0 {
        return STATUS_INVALID_READ_MODE;
    }
    if state & PIPE_NOWAIT != 0 {
        return STATUS_NOT_SUPPORTED;
    }

    let mut got = 0u32;
    if file_obj.flags & FILE_FLAG_OVERLAPPED == 0 {
        let ok = file::TransactNamedPipe(
            handle,
            input_buffer,
            input_length,
            output_buffer,
            output_length,
            &mut got,
            ptr::null_mut(),
        );
        if ok != FALSE {
            file::complete_native_file_io(
                &file_obj,
                event,
                iosb,
                apc_context,
                STATUS_SUCCESS as usize,
                got as usize,
                true,
            );
            STATUS_SUCCESS
        } else {
            let win32_err = teb::last_error();
            if win32_err == err::ERROR_MORE_DATA {
                file::complete_native_file_io(
                    &file_obj,
                    event,
                    iosb,
                    apc_context,
                    STATUS_BUFFER_OVERFLOW as u32 as usize,
                    got as usize,
                    true,
                );
                STATUS_BUFFER_OVERFLOW
            } else {
                map_win32_error(win32_err)
            }
        }
    } else {
        let mut owned = OwnedOverlapped::new(handle);
        let ov_ptr: *mut file::OVERLAPPED = &mut *owned.ov;
        let ok = file::TransactNamedPipe(
            handle,
            input_buffer,
            input_length,
            output_buffer,
            output_length,
            &mut got,
            ov_ptr,
        );
        finish_overlapped_pipe_op(
            file_obj,
            event,
            iosb,
            apc_context,
            owned,
            ok,
            got as usize,
        )
    }
}

unsafe fn fsctl_pipe_get_connection_attribute(
    handle: HANDLE,
    file_obj: &file::FileObj,
    event: Option<Arc<Event>>,
    iosb: *mut u8,
    apc_context: usize,
    input_buffer: *const c_void,
    input_length: u32,
    output_buffer: *mut c_void,
    output_length: u32,
) -> NTSTATUS {
    let mut name = [0u8; 32];
    let len = input_length as usize;
    if len == 0 || len > name.len() {
        return STATUS_ILLEGAL_FUNCTION;
    }
    if memory::read_guest_io_bytes(input_buffer.cast(), &mut name[..len]).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    let attr = &name[..len];

    let payload: Vec<u8> = match attr {
        b"ClientProcessId\0" | b"ServerProcessId\0" | b"ClientSessionId\0" | b"ServerSessionId\0" => {
            if output_length < 4 {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let mut val = 0u32;
            let ok = match attr {
                b"ClientProcessId\0" => file::GetNamedPipeClientProcessId(handle, &mut val),
                b"ServerProcessId\0" => file::GetNamedPipeServerProcessId(handle, &mut val),
                b"ClientSessionId\0" => file::GetNamedPipeClientSessionId(handle, &mut val),
                _ => file::GetNamedPipeServerSessionId(handle, &mut val),
            };
            if ok == FALSE {
                return map_win32_error(teb::last_error());
            }
            val.to_le_bytes().to_vec()
        }
        b"ClientComputerName\0" => {
            let mut wide = [0u16; 260];
            if file::GetNamedPipeClientComputerNameW(handle, wide.as_mut_ptr(), wide.len() as u32) == FALSE {
                return map_win32_error(teb::last_error());
            }
            let nul = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
            let bytes: Vec<u8> = wide[..=nul.min(wide.len() - 1)]
                .iter()
                .flat_map(|u| u.to_le_bytes())
                .collect();
            if (output_length as usize) < bytes.len() {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            bytes
        }
        _ => return STATUS_ILLEGAL_FUNCTION,
    };

    if let Err(st) = write(output_buffer.cast(), &payload) {
        return st;
    }
    file::complete_native_file_io(
        file_obj,
        event,
        iosb,
        apc_context,
        STATUS_SUCCESS as usize,
        payload.len(),
        true,
    );
    STATUS_SUCCESS
}

unsafe fn fsctl_pipe_impersonate(
    handle: HANDLE,
    file_obj: &file::FileObj,
    event: Option<Arc<Event>>,
    iosb: *mut u8,
    apc_context: usize,
) -> NTSTATUS {
    let flags = match query_pipe_flags(handle) {
        Ok(f) => f,
        Err(STATUS_PIPE_DISCONNECTED) | Err(STATUS_NOT_SUPPORTED) => {
            return STATUS_INVALID_DEVICE_REQUEST;
        }
        Err(st) => return st,
    };
    if flags & PIPE_SERVER_END == 0 {
        return STATUS_INVALID_DEVICE_REQUEST;
    }
    let mut pid = 0u32;
    if file::GetNamedPipeClientProcessId(handle, &mut pid) == FALSE {
        return match teb::last_error() {
            err::ERROR_NOT_FOUND | ERROR_PIPE_LISTENING => STATUS_PIPE_LISTENING,
            ERROR_PIPE_NOT_CONNECTED => STATUS_PIPE_DISCONNECTED,
            other => map_win32_error(other),
        };
    }
    let st = RtlImpersonateSelf(SECURITY_IMPERSONATION);
    if st != STATUS_SUCCESS {
        return st;
    }
    file::complete_native_file_io(
        file_obj,
        event,
        iosb,
        apc_context,
        STATUS_SUCCESS as usize,
        0,
        true,
    );
    STATUS_SUCCESS
}

unsafe fn fsctl_pipe_wait(
    file_obj: &file::FileObj,
    event: Option<Arc<Event>>,
    iosb: *mut u8,
    apc_context: usize,
    input_buffer: *const c_void,
    input_length: u32,
) -> NTSTATUS {
    // FILE_PIPE_WAIT_FOR_BUFFER: Timeout@0(8), NameLength@8(4), TimeoutSpecified@12(1), pad@13(1), Name@14.
    const MIN_SIZE: usize = 16;
    const NAME_OFFSET: usize = 14;
    if (input_length as usize) < MIN_SIZE {
        return STATUS_INVALID_PARAMETER;
    }
    let mut buf = Vec::new();
    if buf.try_reserve_exact(input_length as usize).is_err() {
        return STATUS_NO_MEMORY;
    }
    buf.resize(input_length as usize, 0u8);
    if memory::read_guest_io_bytes(input_buffer.cast(), &mut buf).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    let raw_timeout = i64::from_le_bytes(buf[0..8].try_into().unwrap());
    let name_len = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
    let timeout_specified = buf[12] != 0;
    let trimmed_len = (name_len / 2) * 2;
    if trimmed_len == 0 || NAME_OFFSET.saturating_add(trimmed_len) > buf.len() {
        return STATUS_INVALID_PARAMETER;
    }
    let units: Vec<u16> = buf[NAME_OFFSET..NAME_OFFSET + trimmed_len]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let Ok(name) = char::decode_utf16(units).collect::<Result<String, _>>() else {
        return STATUS_OBJECT_NAME_INVALID;
    };
    if name.contains('\0') {
        return STATUS_OBJECT_NAME_INVALID;
    }
    let win_name = to_wide_z(&format!(r"\\.\pipe\{name}"));
    let wait_ms = wait_pipe_timeout_ms(timeout_specified, raw_timeout);
    if file::WaitNamedPipeW(win_name.as_ptr(), wait_ms) != FALSE {
        file::complete_native_file_io(
            file_obj,
            event,
            iosb,
            apc_context,
            STATUS_SUCCESS as usize,
            0,
            true,
        );
        STATUS_SUCCESS
    } else {
        map_win32_error(teb::last_error())
    }
}

unsafe fn fsctl_get_object_id(
    file_obj: &file::FileObj,
    event: Option<Arc<Event>>,
    iosb: *mut u8,
    apc_context: usize,
    output_buffer: *mut c_void,
    output_length: u32,
) -> NTSTATUS {
    if !matches!(file_obj.kind, file::FileKind::Disk | file::FileKind::Dir)
        || file_obj.host_path.is_none()
    {
        return STATUS_INVALID_DEVICE_REQUEST;
    }
    if output_length < 64 {
        return STATUS_BUFFER_TOO_SMALL;
    }
    let mut st: libc::stat = std::mem::zeroed();
    if libc::fstat(file_obj.fd(), &mut st) != 0 {
        return STATUS_UNSUCCESSFUL;
    }
    let mut out = [0u8; 64];
    let dev = (st.st_dev as u64).to_le_bytes();
    let ino = (st.st_ino as u64).to_le_bytes();
    out[0..8].copy_from_slice(&dev);
    out[8..16].copy_from_slice(&ino);
    if let Err(err_st) = write(output_buffer.cast(), &out) {
        return err_st;
    }
    file::complete_native_file_io(
        file_obj,
        event,
        iosb,
        apc_context,
        STATUS_SUCCESS as usize,
        64,
        true,
    );
    STATUS_SUCCESS
}

unsafe fn fsctl_via_device_io_control(
    handle: HANDLE,
    file_obj: &file::FileObj,
    event: Option<Arc<Event>>,
    iosb: *mut u8,
    apc_context: usize,
    code: u32,
    input_buffer: *const c_void,
    input_length: u32,
    output_buffer: *mut c_void,
    output_length: u32,
) -> NTSTATUS {
    if !matches!(
        file_obj.kind,
        file::FileKind::Disk | file::FileKind::Dir | file::FileKind::Device
    ) {
        return STATUS_INVALID_DEVICE_REQUEST;
    }
    let mut in_stage = Vec::new();
    if input_length > 0 {
        if in_stage.try_reserve_exact(input_length as usize).is_err() {
            return STATUS_NO_MEMORY;
        }
        in_stage.resize(input_length as usize, 0u8);
        if memory::read_guest_io_bytes(input_buffer.cast(), &mut in_stage).is_err() {
            return STATUS_ACCESS_VIOLATION;
        }
    }
    let mut out_stage = Vec::new();
    if output_length > 0 {
        if out_stage.try_reserve_exact(output_length as usize).is_err() {
            return STATUS_NO_MEMORY;
        }
        out_stage.resize(output_length as usize, 0u8);
    }

    let mut returned = 0u32;
    let ok = file::DeviceIoControl(
        handle,
        code,
        if in_stage.is_empty() {
            ptr::null()
        } else {
            in_stage.as_ptr().cast()
        },
        input_length,
        if out_stage.is_empty() {
            ptr::null_mut()
        } else {
            out_stage.as_mut_ptr().cast()
        },
        output_length,
        &mut returned,
        ptr::null_mut(),
    );

    let status = if ok != FALSE {
        STATUS_SUCCESS
    } else {
        map_win32_error(teb::last_error())
    };
    let copied = (returned as usize).min(out_stage.len());
    if (status as u32) < 0xC000_0000 {
        if copied > 0 {
            if let Err(err_st) = write(output_buffer.cast(), &out_stage[..copied]) {
                return err_st;
            }
        }
        file::complete_native_file_io(
            file_obj,
            event,
            iosb,
            apc_context,
            status as u32 as usize,
            copied,
            true,
        );
    }
    status
}

// Guest parameters 9..13 are ULONG, but each Win64 stack argument occupies
// eight bytes. Reserve full usize slots so Darwin AAPCS64 does not pack pairs
// of 32-bit parameters into one slot and shift DefaultTimeout, and ignore any
// upper 32 bits in those slots.
pub unsafe extern "win64" fn NtCreateNamedPipeFile(
    file_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const c_void,
    io_status_block: *mut u8,
    share_access: u32,
    create_disposition: u32,
    create_options: u32,
    named_pipe_type: u32,
    read_mode: usize,
    completion_mode: usize,
    maximum_instances: usize,
    inbound_quota: usize,
    outbound_quota: usize,
    default_timeout: *const i64,
) -> NTSTATUS {
    let _guard = SaveLastError::capture();

    if writable(file_handle.cast(), 8).is_err() || writable(io_status_block, 16).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    if let Err(st) = write(file_handle.cast(), &0usize.to_le_bytes()) {
        return st;
    }

    let oa = match parse_object_attributes(object_attributes) {
        Ok(oa) => oa,
        Err(st) => return st,
    };

    let read_mode = read_mode as u32;
    let completion_mode = completion_mode as u32;
    let max_instances = maximum_instances as u32;
    let inbound_quota = inbound_quota as u32;
    let outbound_quota = outbound_quota as u32;

    if share_access == 0
        || share_access & !(FILE_SHARE_READ | FILE_SHARE_WRITE) != 0
        || named_pipe_type > 1
        || read_mode > 1
        || completion_mode > 1
        || (named_pipe_type == 0 && read_mode != 0)
        || max_instances == 0
        || !matches!(create_disposition, FILE_OPEN | FILE_CREATE | FILE_OPEN_IF)
        || create_options & FILE_DIRECTORY_FILE != 0
        || (create_options & (FILE_SYNCHRONOUS_IO_ALERT | FILE_SYNCHRONOUS_IO_NONALERT))
            == (FILE_SYNCHRONOUS_IO_ALERT | FILE_SYNCHRONOUS_IO_NONALERT)
    {
        return STATUS_INVALID_PARAMETER;
    }

    let timeout_ms = match pipe_timeout_ms(default_timeout) {
        Ok(ms) => ms,
        Err(st) => return st,
    };

    if desired_access == 0 {
        return STATUS_ACCESS_DENIED;
    }

    let win_path = match resolve_pipe_win32_path(&oa) {
        Ok(p) => p,
        Err(st) => return st,
    };

    let direction = match share_access {
        FILE_SHARE_WRITE => PIPE_ACCESS_INBOUND,
        FILE_SHARE_READ => PIPE_ACCESS_OUTBOUND,
        _ => PIPE_ACCESS_DUPLEX,
    };
    let mut open_mode = direction;
    if create_options & FILE_WRITE_THROUGH != 0 {
        open_mode |= FILE_FLAG_WRITE_THROUGH;
    }
    if create_options & (FILE_SYNCHRONOUS_IO_ALERT | FILE_SYNCHRONOUS_IO_NONALERT) == 0 {
        open_mode |= FILE_FLAG_OVERLAPPED;
    }
    let pipe_mode = (if named_pipe_type != 0 { PIPE_TYPE_MESSAGE } else { 0 })
        | (if read_mode != 0 { PIPE_READMODE_MESSAGE } else { 0 })
        | (if completion_mode != 0 { PIPE_NOWAIT } else { 0 });
    let win_max = if max_instances >= PIPE_UNLIMITED_INSTANCES {
        PIPE_UNLIMITED_INSTANCES
    } else {
        max_instances
    };

    let wpath = to_wide_z(&win_path);
    let mut sa = SecurityAttributes::from_oa_flags(oa.flags);
    let sa_ptr = (&mut sa as *mut SecurityAttributes).cast::<c_void>();

    let (handle, info) = match create_disposition {
        FILE_CREATE => {
            teb::set_last_error(0);
            let h = file::CreateNamedPipeW(
                wpath.as_ptr(),
                open_mode | FILE_FLAG_FIRST_PIPE_INSTANCE,
                pipe_mode,
                win_max,
                outbound_quota,
                inbound_quota,
                timeout_ms,
                sa_ptr,
            );
            if h == file::INVALID_HANDLE_VALUE || h.is_null() {
                let st = match teb::last_error() {
                    ERROR_PIPE_BUSY => STATUS_INSTANCE_NOT_AVAILABLE,
                    other => map_win32_error(other),
                };
                write_iosb_status(io_status_block, st);
                return st;
            }
            (h, FILE_CREATED)
        }
        FILE_OPEN => {
            // Probe existence without sleeping: FIRST_PIPE_INSTANCE fails with
            // ERROR_ACCESS_DENIED immediately if any instance already exists.
            teb::set_last_error(0);
            let probe = file::CreateNamedPipeW(
                wpath.as_ptr(),
                open_mode | FILE_FLAG_FIRST_PIPE_INSTANCE,
                pipe_mode,
                win_max,
                outbound_quota,
                inbound_quota,
                timeout_ms,
                sa_ptr,
            );
            if probe != file::INVALID_HANDLE_VALUE && !probe.is_null() {
                handles::close(probe);
                write_iosb_status(io_status_block, STATUS_OBJECT_NAME_NOT_FOUND);
                return STATUS_OBJECT_NAME_NOT_FOUND;
            }
            let probe_err = teb::last_error();
            if probe_err != err::ERROR_ACCESS_DENIED {
                let st = map_win32_error(probe_err);
                write_iosb_status(io_status_block, st);
                return st;
            }
            teb::set_last_error(0);
            let h = file::CreateNamedPipeW(
                wpath.as_ptr(),
                open_mode,
                pipe_mode,
                win_max,
                outbound_quota,
                inbound_quota,
                timeout_ms,
                sa_ptr,
            );
            if h == file::INVALID_HANDLE_VALUE || h.is_null() {
                let st = match teb::last_error() {
                    ERROR_PIPE_BUSY => STATUS_INSTANCE_NOT_AVAILABLE,
                    other => map_win32_error(other),
                };
                write_iosb_status(io_status_block, st);
                return st;
            }
            if teb::last_error() != err::ERROR_ALREADY_EXISTS {
                handles::close(h);
                write_iosb_status(io_status_block, STATUS_OBJECT_NAME_NOT_FOUND);
                return STATUS_OBJECT_NAME_NOT_FOUND;
            }
            (h, FILE_OPENED)
        }
        _ => {
            // FILE_OPEN_IF
            teb::set_last_error(0);
            let h = file::CreateNamedPipeW(
                wpath.as_ptr(),
                open_mode,
                pipe_mode,
                win_max,
                outbound_quota,
                inbound_quota,
                timeout_ms,
                sa_ptr,
            );
            if h == file::INVALID_HANDLE_VALUE || h.is_null() {
                let st = match teb::last_error() {
                    ERROR_PIPE_BUSY => STATUS_INSTANCE_NOT_AVAILABLE,
                    other => map_win32_error(other),
                };
                write_iosb_status(io_status_block, st);
                return st;
            }
            let info = if teb::last_error() == err::ERROR_ALREADY_EXISTS {
                FILE_OPENED
            } else {
                FILE_CREATED
            };
            (h, info)
        }
    };

    if let Err(st) = write(file_handle.cast(), &(handle as usize).to_le_bytes()) {
        handles::close(handle);
        return st;
    }
    write_iosb_full(io_status_block, STATUS_SUCCESS, info);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtCreateMailslotFile(
    file_handle: *mut HANDLE,
    desired_access: u32,
    object_attributes: *const c_void,
    io_status_block: *mut u8,
    create_options: u32,
    _mailslot_quota: u32,
    max_message_size: u32,
    read_timeout: *const i64,
) -> NTSTATUS {
    let _guard = SaveLastError::capture();

    if writable(file_handle.cast(), 8).is_err() || writable(io_status_block, 16).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }
    if let Err(st) = write(file_handle.cast(), &0usize.to_le_bytes()) {
        return st;
    }

    let oa = match parse_object_attributes(object_attributes) {
        Ok(oa) => oa,
        Err(st) => return st,
    };

    if create_options & FILE_DIRECTORY_FILE != 0
        || (create_options & (FILE_SYNCHRONOUS_IO_ALERT | FILE_SYNCHRONOUS_IO_NONALERT))
            == (FILE_SYNCHRONOUS_IO_ALERT | FILE_SYNCHRONOUS_IO_NONALERT)
    {
        return STATUS_INVALID_PARAMETER;
    }

    let timeout_ms = match mailslot_timeout_ms(read_timeout) {
        Ok(ms) => ms,
        Err(st) => return st,
    };

    if desired_access == 0 {
        return STATUS_ACCESS_DENIED;
    }

    let win_path = match resolve_mailslot_win32_path(&oa) {
        Ok(p) => p,
        Err(st) => return st,
    };

    let wpath = to_wide_z(&win_path);
    let mut sa = SecurityAttributes::from_oa_flags(oa.flags);
    teb::set_last_error(0);
    let h = file::CreateMailslotW(
        wpath.as_ptr(),
        max_message_size,
        timeout_ms,
        (&mut sa as *mut SecurityAttributes).cast::<c_void>(),
    );
    if h == file::INVALID_HANDLE_VALUE || h.is_null() {
        return map_win32_error(teb::last_error());
    }

    if let Err(st) = write(file_handle.cast(), &(h as usize).to_le_bytes()) {
        handles::close(h);
        return st;
    }
    write_iosb_full(io_status_block, STATUS_SUCCESS, FILE_CREATED);
    STATUS_SUCCESS
}

// Guest OutputBufferLength is ULONG in slot 10; keep a full usize slot so
// Darwin AAPCS64 matches Win64 8-byte stack slots and ignores upper 32 bits.
pub unsafe extern "win64" fn NtFsControlFile(
    file_handle: HANDLE,
    event: HANDLE,
    apc_routine: *const c_void,
    apc_context: *mut c_void,
    io_status_block: *mut u8,
    fs_control_code: u32,
    input_buffer: *const c_void,
    input_buffer_length: u32,
    output_buffer: *mut c_void,
    output_buffer_length: usize,
) -> NTSTATUS {
    let _guard = SaveLastError::capture();
    let out_len = output_buffer_length as u32;

    if io_status_block.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if writable(io_status_block, 16).is_err() {
        return STATUS_ACCESS_VIOLATION;
    }

    let file_obj = match check_handle_is_file(file_handle) {
        Ok(f) => f,
        Err(st) => return st,
    };
    let ev = match validate_event_no_reset(event) {
        Ok(ev) => ev,
        Err(st) => return st,
    };
    // Native I/O APCs take (ApcContext, IoStatusBlock, Reserved) rather than
    // Win32's completion-routine signature. Reject honestly before mutating
    // the event or handle.
    if !apc_routine.is_null() {
        return STATUS_NOT_SUPPORTED;
    }
    if (input_buffer_length != 0
        && !memory::guest_io_accessible(input_buffer as usize, input_buffer_length as usize, false))
        || (out_len != 0
            && !memory::guest_io_accessible(output_buffer as usize, out_len as usize, true))
    {
        return STATUS_ACCESS_VIOLATION;
    }

    if let Some(ref e) = ev {
        e.reset();
    }

    // Mailslot handles are valid File objects that support no FSCTLs.
    let Some(file_obj) = file_obj else {
        return STATUS_INVALID_DEVICE_REQUEST;
    };

    let apc_ctx = apc_context as usize;

    // Synthetic named-pipe device / directory handles (Wine server/named_pipe.c).
    if file_obj.kind == file::FileKind::Device {
        if is_pipe_dir_path(&file_obj.win_path) {
            return match fs_control_code {
                FSCTL_PIPE_WAIT => {
                    fsctl_pipe_wait(&file_obj, ev, io_status_block, apc_ctx, input_buffer, input_buffer_length)
                }
                FSCTL_PIPE_LISTEN | FSCTL_PIPE_IMPERSONATE => STATUS_ILLEGAL_FUNCTION,
                FSCTL_PIPE_DISCONNECT | FSCTL_PIPE_TRANSCEIVE => STATUS_PIPE_DISCONNECTED,
                FSCTL_PIPE_QUERY_CLIENT_PROCESS => STATUS_INVALID_PARAMETER,
                _ => STATUS_INVALID_DEVICE_REQUEST,
            };
        }
        if is_pipe_device_path(&file_obj.win_path) {
            return match fs_control_code {
                FSCTL_PIPE_WAIT | FSCTL_PIPE_LISTEN | FSCTL_PIPE_IMPERSONATE => STATUS_ILLEGAL_FUNCTION,
                FSCTL_PIPE_DISCONNECT | FSCTL_PIPE_TRANSCEIVE => STATUS_PIPE_DISCONNECTED,
                FSCTL_PIPE_QUERY_CLIENT_PROCESS => STATUS_INVALID_PARAMETER,
                _ => STATUS_INVALID_DEVICE_REQUEST,
            };
        }
    }

    match fs_control_code {
        FSCTL_PIPE_LISTEN => {
            if file_obj.kind != file::FileKind::Pipe {
                return STATUS_INVALID_DEVICE_REQUEST;
            }
            fsctl_pipe_listen(file_handle, file_obj, ev, io_status_block, apc_ctx)
        }
        FSCTL_PIPE_DISCONNECT => {
            if file_obj.kind != file::FileKind::Pipe {
                return STATUS_INVALID_DEVICE_REQUEST;
            }
            fsctl_pipe_disconnect(file_handle, &file_obj, ev, io_status_block, apc_ctx)
        }
        FSCTL_PIPE_PEEK => {
            if file_obj.kind != file::FileKind::Pipe {
                return STATUS_INVALID_DEVICE_REQUEST;
            }
            fsctl_pipe_peek(
                file_handle,
                &file_obj,
                ev,
                io_status_block,
                apc_ctx,
                output_buffer,
                out_len,
            )
        }
        FSCTL_PIPE_TRANSCEIVE => {
            if file_obj.kind != file::FileKind::Pipe {
                return STATUS_INVALID_DEVICE_REQUEST;
            }
            fsctl_pipe_transceive(
                file_handle,
                file_obj,
                ev,
                io_status_block,
                apc_ctx,
                input_buffer,
                input_buffer_length,
                output_buffer,
                out_len,
            )
        }
        FSCTL_PIPE_GET_CONNECTION_ATTRIBUTE => {
            if file_obj.kind != file::FileKind::Pipe {
                return STATUS_INVALID_DEVICE_REQUEST;
            }
            fsctl_pipe_get_connection_attribute(
                file_handle,
                &file_obj,
                ev,
                io_status_block,
                apc_ctx,
                input_buffer,
                input_buffer_length,
                output_buffer,
                out_len,
            )
        }
        FSCTL_PIPE_IMPERSONATE => {
            if file_obj.kind != file::FileKind::Pipe {
                return STATUS_INVALID_DEVICE_REQUEST;
            }
            fsctl_pipe_impersonate(file_handle, &file_obj, ev, io_status_block, apc_ctx)
        }
        FSCTL_PIPE_WAIT => STATUS_INVALID_DEVICE_REQUEST,
        FSCTL_GET_OBJECT_ID => {
            fsctl_get_object_id(&file_obj, ev, io_status_block, apc_ctx, output_buffer, out_len)
        }
        FSCTL_GET_REPARSE_POINT
        | FSCTL_SET_SPARSE
        | FSCTL_QUERY_ALLOCATED_RANGES
        | FSCTL_SET_ZERO_DATA
        | FSCTL_GET_COMPRESSION
        | FSCTL_SET_COMPRESSION
        | FSCTL_IS_VOLUME_MOUNTED
        | FSCTL_LOCK_VOLUME
        | FSCTL_UNLOCK_VOLUME
        | FSCTL_GET_NTFS_VOLUME_DATA => fsctl_via_device_io_control(
            file_handle,
            &file_obj,
            ev,
            io_status_block,
            apc_ctx,
            fs_control_code,
            input_buffer,
            input_buffer_length,
            output_buffer,
            out_len,
        ),
        _ => STATUS_INVALID_DEVICE_REQUEST,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32;
    use crate::kernel32::threads;
    use crate::ntdll::{NtClose, NtOpenThreadToken};
    use std::sync::atomic::{AtomicU32, Ordering};

    static SEQ: AtomicU32 = AtomicU32::new(1);

    fn unique_tag(prefix: &str) -> String {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}_{}_{}", std::process::id(), id)
    }

    struct RawAttr {
        _wide: Vec<u16>,
        // OBJECT_ATTRIBUTES points into this storage even after RawAttr moves.
        us_raw: Box<[u8; 17]>,
        oa_raw: [u8; 49],
    }

    impl RawAttr {
        /// Builds both `UNICODE_STRING` and `OBJECT_ATTRIBUTES` at an odd
        /// (unaligned) byte offset to prove unaligned guest memory safety.
        fn unaligned(name: Option<&str>, root: HANDLE, flags: u32) -> Self {
            let wide: Vec<u16> = name
                .map(|s| s.encode_utf16().collect())
                .unwrap_or_default();
            let mut this = Self {
                _wide: wide,
                us_raw: Box::new([0xCC; 17]),
                oa_raw: [0xCC; 49],
            };
            let us_ptr = unsafe { this.us_raw.as_mut_ptr().add(1) };
            let oa_ptr = unsafe { this.oa_raw.as_mut_ptr().add(1) };
            let byte_len = (this._wide.len() * 2) as u16;
            unsafe {
                us_ptr.cast::<u16>().write_unaligned(byte_len);
                us_ptr.add(2).cast::<u16>().write_unaligned(byte_len);
                us_ptr.add(4).cast::<u32>().write_unaligned(0);
                us_ptr
                    .add(8)
                    .cast::<*const u16>()
                    .write_unaligned(if this._wide.is_empty() {
                        ptr::null()
                    } else {
                        this._wide.as_ptr()
                    });

                oa_ptr.cast::<u32>().write_unaligned(48);
                oa_ptr.add(4).cast::<u32>().write_unaligned(0);
                oa_ptr.add(8).cast::<HANDLE>().write_unaligned(root);
                oa_ptr
                    .add(16)
                    .cast::<*const u8>()
                    .write_unaligned(if name.is_some() { us_ptr } else { ptr::null() });
                oa_ptr.add(24).cast::<u32>().write_unaligned(flags);
                oa_ptr.add(28).cast::<u32>().write_unaligned(0);
                oa_ptr.add(32).cast::<usize>().write_unaligned(0);
                oa_ptr.add(40).cast::<usize>().write_unaligned(0);
            }
            this
        }

        fn ptr(&self) -> *const c_void {
            unsafe { self.oa_raw.as_ptr().add(1).cast() }
        }

        fn set_u32_at(&mut self, offset: usize, val: u32) {
            unsafe {
                self.oa_raw
                    .as_mut_ptr()
                    .add(1 + offset)
                    .cast::<u32>()
                    .write_unaligned(val);
            }
        }

        fn set_usize_at(&mut self, offset: usize, val: usize) {
            unsafe {
                self.oa_raw
                    .as_mut_ptr()
                    .add(1 + offset)
                    .cast::<usize>()
                    .write_unaligned(val);
            }
        }
    }

    unsafe fn read_iosb(raw: &[u8; 17]) -> (NTSTATUS, usize) {
        let p = raw.as_ptr().add(1);
        (
            p.cast::<i32>().read_unaligned(),
            p.add(8).cast::<usize>().read_unaligned(),
        )
    }

    #[test]
    fn named_pipe_validation_dispositions_unaligned_and_stack_slots() {
        let tag = unique_tag("nt_pipe_val");
        let nt_name = format!(r"\Device\NamedPipe\{tag}");
        let win_name = to_wide_z(&format!(r"\\.\pipe\{tag}"));
        let oa = RawAttr::unaligned(Some(&nt_name), ptr::null_mut(), OBJ_CASE_INSENSITIVE | OBJ_INHERIT);

        let mut h_raw = [0xAAu8; 9];
        let mut iosb_raw = [0x55u8; 17];
        let mut to_raw = [0xBBu8; 9];
        unsafe {
            let h_ptr = h_raw.as_mut_ptr().add(1).cast::<HANDLE>();
            let iosb_ptr = iosb_raw.as_mut_ptr().add(1);
            let to_ptr = to_raw.as_mut_ptr().add(1).cast::<i64>();
            to_ptr.write_unaligned(-500_000); // 50 ms relative

            teb::set_last_error(0x1357);

            // Null / unwritable out pointers -> STATUS_ACCESS_VIOLATION.
            assert_eq!(
                NtCreateNamedPipeFile(
                    ptr::null_mut(),
                    GENERIC_READ | GENERIC_WRITE,
                    oa.ptr(),
                    iosb_ptr,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    FILE_CREATE,
                    FILE_SYNCHRONOUS_IO_NONALERT,
                    1,
                    1,
                    0,
                    2,
                    4096,
                    4096,
                    to_ptr,
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtCreateNamedPipeFile(
                    h_ptr,
                    GENERIC_READ | GENERIC_WRITE,
                    oa.ptr(),
                    ptr::null_mut(),
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    FILE_CREATE,
                    FILE_SYNCHRONOUS_IO_NONALERT,
                    1,
                    1,
                    0,
                    2,
                    4096,
                    4096,
                    to_ptr,
                ),
                STATUS_ACCESS_VIOLATION
            );

            // Null OA -> STATUS_INVALID_PARAMETER, clears *FileHandle.
            h_ptr.write_unaligned(0xdeadusize as HANDLE);
            assert_eq!(
                NtCreateNamedPipeFile(
                    h_ptr,
                    GENERIC_READ | GENERIC_WRITE,
                    ptr::null(),
                    iosb_ptr,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    FILE_CREATE,
                    FILE_SYNCHRONOUS_IO_NONALERT,
                    0,
                    0,
                    0,
                    2,
                    4096,
                    4096,
                    to_ptr,
                ),
                STATUS_INVALID_PARAMETER
            );
            assert!(h_ptr.read_unaligned().is_null());

            // Exact Wine 12 parameter error checks.
            assert_eq!(
                NtCreateNamedPipeFile(
                    h_ptr,
                    GENERIC_READ,
                    oa.ptr(),
                    iosb_ptr,
                    0, // share == 0
                    FILE_CREATE,
                    0,
                    0,
                    0,
                    0,
                    1,
                    256,
                    256,
                    to_ptr,
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtCreateNamedPipeFile(
                    h_ptr,
                    GENERIC_READ,
                    oa.ptr(),
                    iosb_ptr,
                    FILE_SHARE_READ,
                    4, // FILE_OVERWRITE invalid for named pipes
                    0,
                    0,
                    0,
                    0,
                    1,
                    256,
                    256,
                    to_ptr,
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtCreateNamedPipeFile(
                    h_ptr,
                    GENERIC_READ,
                    oa.ptr(),
                    iosb_ptr,
                    FILE_SHARE_READ,
                    FILE_CREATE,
                    0,
                    0, // byte type
                    1, // message read mode invalid on byte pipe
                    0,
                    1,
                    256,
                    256,
                    to_ptr,
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtCreateNamedPipeFile(
                    h_ptr,
                    0, // zero access
                    oa.ptr(),
                    iosb_ptr,
                    FILE_SHARE_READ,
                    FILE_CREATE,
                    0,
                    0,
                    0,
                    0,
                    1,
                    256,
                    256,
                    to_ptr,
                ),
                STATUS_ACCESS_DENIED
            );

            // Positive default timeout rejected with STATUS_INVALID_PARAMETER.
            to_ptr.write_unaligned(10_000);
            assert_eq!(
                NtCreateNamedPipeFile(
                    h_ptr,
                    GENERIC_READ,
                    oa.ptr(),
                    iosb_ptr,
                    FILE_SHARE_READ,
                    FILE_CREATE,
                    0,
                    0,
                    0,
                    0,
                    1,
                    256,
                    256,
                    to_ptr,
                ),
                STATUS_INVALID_PARAMETER
            );
            to_ptr.write_unaligned(-500_000);

            // Bare device / non-pipe names -> STATUS_OBJECT_NAME_INVALID; empty -> SYNTAX_BAD.
            for bad in [r"\Device\NamedPipe", r"\Device\NamedPipe\", r"\??\C:\file.txt"] {
                let bad_oa = RawAttr::unaligned(Some(bad), ptr::null_mut(), OBJ_CASE_INSENSITIVE);
                assert_eq!(
                    NtCreateNamedPipeFile(
                        h_ptr,
                        GENERIC_READ,
                        bad_oa.ptr(),
                        iosb_ptr,
                        FILE_SHARE_READ,
                        FILE_CREATE,
                        0,
                        0,
                        0,
                        0,
                        1,
                        256,
                        256,
                        to_ptr,
                    ),
                    STATUS_OBJECT_NAME_INVALID
                );
            }
            let empty_oa = RawAttr::unaligned(Some(""), ptr::null_mut(), OBJ_CASE_INSENSITIVE);
            assert_eq!(
                NtCreateNamedPipeFile(
                    h_ptr,
                    GENERIC_READ,
                    empty_oa.ptr(),
                    iosb_ptr,
                    FILE_SHARE_READ,
                    FILE_CREATE,
                    0,
                    0,
                    0,
                    0,
                    1,
                    256,
                    256,
                    to_ptr,
                ),
                STATUS_OBJECT_PATH_SYNTAX_BAD
            );

            // Non-null SecurityDescriptor -> STATUS_NOT_SUPPORTED.
            let mut sd_oa = RawAttr::unaligned(Some(&nt_name), ptr::null_mut(), OBJ_CASE_INSENSITIVE);
            sd_oa.set_usize_at(32, 0x1000);
            assert_eq!(
                NtCreateNamedPipeFile(
                    h_ptr,
                    GENERIC_READ,
                    sd_oa.ptr(),
                    iosb_ptr,
                    FILE_SHARE_READ,
                    FILE_CREATE,
                    0,
                    0,
                    0,
                    0,
                    1,
                    256,
                    256,
                    to_ptr,
                ),
                STATUS_NOT_SUPPORTED
            );

            // FILE_OPEN before creation -> STATUS_OBJECT_NAME_NOT_FOUND.
            assert_eq!(
                NtCreateNamedPipeFile(
                    h_ptr,
                    GENERIC_READ | GENERIC_WRITE,
                    oa.ptr(),
                    iosb_ptr,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    FILE_OPEN,
                    FILE_SYNCHRONOUS_IO_NONALERT,
                    1,
                    1,
                    0,
                    2,
                    1024,
                    2048,
                    to_ptr,
                ),
                STATUS_OBJECT_NAME_NOT_FOUND
            );

            // Create first instance with dirty upper 32 bits in Win64 stack slots 9..13.
            let hi = 0xDEAD_BEEF_0000_0000usize;
            assert_eq!(
                NtCreateNamedPipeFile(
                    h_ptr,
                    GENERIC_READ | GENERIC_WRITE,
                    oa.ptr(),
                    iosb_ptr,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    FILE_CREATE,
                    FILE_SYNCHRONOUS_IO_NONALERT,
                    1,
                    hi | 1,
                    hi | 0,
                    hi | 2,
                    hi | 1024,
                    hi | 2048,
                    to_ptr,
                ),
                STATUS_SUCCESS
            );
            let s1 = h_ptr.read_unaligned();
            assert!(!s1.is_null());
            assert_eq!(read_iosb(&iosb_raw), (STATUS_SUCCESS, FILE_CREATED));
            assert_eq!(h_raw[0], 0xAA);
            assert_eq!(iosb_raw[0], 0x55);

            // Verify real pipe attributes via GetNamedPipeInfo.
            let (mut flags, mut out_sz, mut in_sz, mut max_i) = (0u32, 0u32, 0u32, 0u32);
            assert_eq!(file::GetNamedPipeInfo(s1, &mut flags, &mut out_sz, &mut in_sz, &mut max_i), TRUE);
            assert_eq!(flags, PIPE_SERVER_END | PIPE_TYPE_MESSAGE);
            assert_eq!((out_sz, in_sz, max_i), (2048, 1024, 2));

            // FILE_CREATE on existing pipe -> STATUS_ACCESS_DENIED.
            assert_eq!(
                NtCreateNamedPipeFile(
                    h_ptr,
                    GENERIC_READ | GENERIC_WRITE,
                    oa.ptr(),
                    iosb_ptr,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    FILE_CREATE,
                    FILE_SYNCHRONOUS_IO_NONALERT,
                    1,
                    1,
                    0,
                    2,
                    1024,
                    2048,
                    to_ptr,
                ),
                STATUS_ACCESS_DENIED
            );

            // FILE_OPEN with mismatched sharing -> STATUS_ACCESS_DENIED.
            assert_eq!(
                NtCreateNamedPipeFile(
                    h_ptr,
                    GENERIC_READ,
                    oa.ptr(),
                    iosb_ptr,
                    FILE_SHARE_WRITE,
                    FILE_OPEN,
                    FILE_SYNCHRONOUS_IO_NONALERT,
                    1,
                    1,
                    0,
                    2,
                    1024,
                    2048,
                    to_ptr,
                ),
                STATUS_ACCESS_DENIED
            );

            // FILE_OPEN opens second instance -> STATUS_SUCCESS, FILE_OPENED.
            assert_eq!(
                NtCreateNamedPipeFile(
                    h_ptr,
                    GENERIC_READ | GENERIC_WRITE,
                    oa.ptr(),
                    iosb_ptr,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    FILE_OPEN,
                    FILE_SYNCHRONOUS_IO_NONALERT,
                    1,
                    1,
                    0,
                    2,
                    1024,
                    2048,
                    to_ptr,
                ),
                STATUS_SUCCESS
            );
            let s2 = h_ptr.read_unaligned();
            assert!(!s2.is_null());
            assert_eq!(read_iosb(&iosb_raw), (STATUS_SUCCESS, FILE_OPENED));

            // Third instance exceeds max_instances=2 -> STATUS_INSTANCE_NOT_AVAILABLE.
            assert_eq!(
                NtCreateNamedPipeFile(
                    h_ptr,
                    GENERIC_READ | GENERIC_WRITE,
                    oa.ptr(),
                    iosb_ptr,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    FILE_OPEN_IF,
                    FILE_SYNCHRONOUS_IO_NONALERT,
                    1,
                    1,
                    0,
                    2,
                    1024,
                    2048,
                    to_ptr,
                ),
                STATUS_INSTANCE_NOT_AVAILABLE
            );

            // Real client connects via CreateFileW and exchanges a message.
            let c1 = file::CreateFileW(
                win_name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null_mut(),
                3, // OPEN_EXISTING
                0,
                ptr::null_mut(),
            );
            assert_ne!(c1, file::INVALID_HANDLE_VALUE);
            let mut n = 0u32;
            assert_eq!(file::WriteFile(c1, b"hello".as_ptr().cast(), 5, &mut n, ptr::null_mut()), TRUE);
            let mut rx = [0u8; 16];
            assert_eq!(file::ReadFile(s1, rx.as_mut_ptr().cast(), 16, &mut n, ptr::null_mut()), TRUE);
            assert_eq!(&rx[..n as usize], b"hello");

            assert_eq!(NtClose(c1), STATUS_SUCCESS);
            assert_eq!(NtClose(s2), STATUS_SUCCESS);
            assert_eq!(NtClose(s1), STATUS_SUCCESS);

            // Last-error was preserved across NtCreateNamedPipeFile calls.
            assert_eq!(teb::last_error(), 0x1357);
        }
    }

    #[test]
    fn mailslot_create_timeouts_collision_and_roundtrip() {
        let tag = unique_tag("nt_slot");
        let nt_name = format!(r"\??\mailslot\{tag}");
        let win_name = to_wide_z(&format!(r"\\.\mailslot\{tag}"));
        let oa = RawAttr::unaligned(Some(&nt_name), ptr::null_mut(), OBJ_CASE_INSENSITIVE);

        let mut h_raw = [0x99u8; 9];
        let mut iosb_raw = [0x44u8; 17];
        let mut to_raw = [0x77u8; 9];
        unsafe {
            let h_ptr = h_raw.as_mut_ptr().add(1).cast::<HANDLE>();
            let iosb_ptr = iosb_raw.as_mut_ptr().add(1);
            let to_ptr = to_raw.as_mut_ptr().add(1).cast::<i64>();
            teb::set_last_error(0x2468);

            // NULL handle -> STATUS_ACCESS_VIOLATION (Wine tests/file.c).
            assert_eq!(
                NtCreateMailslotFile(ptr::null_mut(), GENERIC_READ, oa.ptr(), iosb_ptr, 0, 0, 0, ptr::null()),
                STATUS_ACCESS_VIOLATION
            );
            // NULL attr -> STATUS_INVALID_PARAMETER.
            assert_eq!(
                NtCreateMailslotFile(h_ptr, GENERIC_READ, ptr::null(), iosb_ptr, 0, 0, 0, ptr::null()),
                STATUS_INVALID_PARAMETER
            );
            // Zero access -> STATUS_ACCESS_DENIED.
            assert_eq!(
                NtCreateMailslotFile(h_ptr, 0, oa.ptr(), iosb_ptr, 0, 0, 0, ptr::null()),
                STATUS_ACCESS_DENIED
            );
            // Invalid positive finite timeout -> STATUS_INVALID_PARAMETER.
            to_ptr.write_unaligned(50_000);
            assert_eq!(
                NtCreateMailslotFile(h_ptr, GENERIC_READ, oa.ptr(), iosb_ptr, 0, 0, 0, to_ptr),
                STATUS_INVALID_PARAMETER
            );
            // Bad length in OA -> STATUS_INVALID_PARAMETER.
            let mut bad_oa = RawAttr::unaligned(Some(&nt_name), ptr::null_mut(), OBJ_CASE_INSENSITIVE);
            bad_oa.set_u32_at(0, 32);
            assert_eq!(
                NtCreateMailslotFile(h_ptr, GENERIC_READ, bad_oa.ptr(), iosb_ptr, 0, 0, 0, ptr::null()),
                STATUS_INVALID_PARAMETER
            );

            // NULL timeout maps to MAILSLOT_WAIT_FOREVER (u32::MAX).
            assert_eq!(
                NtCreateMailslotFile(h_ptr, GENERIC_READ, oa.ptr(), iosb_ptr, 0, 0, 64, ptr::null()),
                STATUS_SUCCESS
            );
            let h1 = h_ptr.read_unaligned();
            assert!(!h1.is_null());
            assert_eq!(read_iosb(&iosb_raw), (STATUS_SUCCESS, FILE_CREATED));
            let (mut max_s, mut next_s, mut count, mut wait_ms) = (0u32, 0u32, 0u32, 0u32);
            assert_eq!(file::GetMailslotInfo(h1, &mut max_s, &mut next_s, &mut count, &mut wait_ms), TRUE);
            assert_eq!((max_s, next_s, count, wait_ms), (64, u32::MAX, 0, u32::MAX));

            // Duplicate create collides even with OBJ_OPENIF.
            let dup_oa = RawAttr::unaligned(Some(&nt_name), ptr::null_mut(), OBJ_CASE_INSENSITIVE | OBJ_OPENIF);
            assert_eq!(
                NtCreateMailslotFile(h_ptr, GENERIC_READ, dup_oa.ptr(), iosb_ptr, 0, 0, 64, ptr::null()),
                STATUS_OBJECT_NAME_COLLISION
            );
            assert!(h_ptr.read_unaligned().is_null());

            // NtFsControlFile on a mailslot handle -> STATUS_INVALID_DEVICE_REQUEST.
            assert_eq!(
                NtFsControlFile(h1, ptr::null_mut(), ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_PIPE_PEEK, ptr::null(), 0, ptr::null_mut(), 0),
                STATUS_INVALID_DEVICE_REQUEST
            );

            // Open Win32 writer, write a message, verify via GetMailslotInfo and ReadFile.
            let writer = file::CreateFileW(
                win_name.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ,
                ptr::null_mut(),
                3, // OPEN_EXISTING
                0,
                ptr::null_mut(),
            );
            assert_ne!(writer, file::INVALID_HANDLE_VALUE);
            let mut n = 0u32;
            assert_eq!(file::WriteFile(writer, b"slotmsg".as_ptr().cast(), 7, &mut n, ptr::null_mut()), TRUE);
            assert_eq!(n, 7);
            assert_eq!(file::GetMailslotInfo(h1, ptr::null_mut(), &mut next_s, &mut count, ptr::null_mut()), TRUE);
            assert_eq!((next_s, count), (7, 1));
            let mut rx = [0u8; 16];
            assert_eq!(file::ReadFile(h1, rx.as_mut_ptr().cast(), 16, &mut n, ptr::null_mut()), TRUE);
            assert_eq!(&rx[..n as usize], b"slotmsg");

            assert_eq!(NtClose(writer), STATUS_SUCCESS);
            assert_eq!(NtClose(h1), STATUS_SUCCESS);

            // Finite relative timeout (-50_000 = 5ms) via \Device\Mailslot\ prefix.
            let dev_name = format!(r"\Device\Mailslot\{tag}");
            let dev_oa = RawAttr::unaligned(Some(&dev_name), ptr::null_mut(), OBJ_CASE_INSENSITIVE);
            to_ptr.write_unaligned(-50_000);
            assert_eq!(
                NtCreateMailslotFile(h_ptr, GENERIC_READ, dev_oa.ptr(), iosb_ptr, 0, 0, 32, to_ptr),
                STATUS_SUCCESS
            );
            let h2 = h_ptr.read_unaligned();
            assert_eq!(file::GetMailslotInfo(h2, &mut max_s, ptr::null_mut(), ptr::null_mut(), &mut wait_ms), TRUE);
            assert_eq!((max_s, wait_ms), (32, 5));
            assert_eq!(NtClose(h2), STATUS_SUCCESS);

            assert_eq!(teb::last_error(), 0x2468);
        }
    }

    #[test]
    fn fsctl_pipe_listen_peek_transceive_attributes_impersonate_disconnect_and_wait() {
        let tag = unique_tag("nt_fsctl_pipe");
        let nt_name = format!(r"\??\pipe\{tag}");
        let win_name = to_wide_z(&format!(r"\\.\pipe\{tag}"));
        let oa = RawAttr::unaligned(Some(&nt_name), ptr::null_mut(), OBJ_CASE_INSENSITIVE);

        let mut iosb_raw = [0x55u8; 17];
        let mut h = ptr::null_mut();
        unsafe {
            let iosb_ptr = iosb_raw.as_mut_ptr().add(1);
            teb::set_last_error(0x369C);

            // Create overlapped message-mode duplex server pipe.
            assert_eq!(
                NtCreateNamedPipeFile(
                    &mut h,
                    GENERIC_READ | GENERIC_WRITE,
                    oa.ptr(),
                    iosb_ptr,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    FILE_CREATE,
                    0, // overlapped
                    1, // FILE_PIPE_TYPE_MESSAGE
                    1, // FILE_PIPE_MESSAGE_MODE
                    0, // queue / blocking
                    2,
                    4096,
                    4096,
                    ptr::null(),
                ),
                STATUS_SUCCESS
            );

            assert_eq!(teb::last_error(), 0x369C);
            // Win32 setup calls such as CreateEventW can reset LastError.
            // Check each native operation before any intervening Win32 call.
            macro_rules! checked_fsctl {
                ($($arg:expr),+ $(,)?) => {{
                    teb::set_last_error(0x369C);
                    let status = NtFsControlFile($($arg),+);
                    assert_eq!(teb::last_error(), 0x369C);
                    status
                }};
            }

            // Unconnected server: PEEK -> INVALID_PIPE_STATE, DISCONNECT -> PIPE_LISTENING,
            // ClientProcessId -> NOT_FOUND.
            let mut peek_raw = [0xCCu8; 49];
            let peek_ptr = peek_raw.as_mut_ptr().add(1);
            assert_eq!(
                checked_fsctl!(h, ptr::null_mut(), ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_PIPE_PEEK, ptr::null(), 0, peek_ptr.cast(), 15),
                STATUS_INFO_LENGTH_MISMATCH
            );
            assert_eq!(
                checked_fsctl!(h, ptr::null_mut(), ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_PIPE_PEEK, ptr::null(), 0, peek_ptr.cast(), 48),
                STATUS_INVALID_PIPE_STATE
            );
            assert_eq!(
                checked_fsctl!(h, ptr::null_mut(), ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_PIPE_DISCONNECT, ptr::null(), 0, ptr::null_mut(), 0),
                STATUS_PIPE_LISTENING
            );
            let mut pid = 0u32;
            assert_eq!(
                checked_fsctl!(
                    h,
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null_mut(),
                    iosb_ptr,
                    FSCTL_PIPE_GET_CONNECTION_ATTRIBUTE,
                    b"ClientProcessId\0".as_ptr().cast(),
                    16,
                    (&mut pid as *mut u32).cast(),
                    4,
                ),
                STATUS_NOT_FOUND
            );

            // FSCTL_PIPE_WAIT on synthetic pipe directory vs bare pipe device handle.
            // These synthetic device handles borrow a real descriptor for their lifetime.
            use std::os::fd::AsRawFd;
            let backing = std::fs::File::open("/dev/null").unwrap();
            let dir_h = file::wrap_non_owned_fd(backing.as_raw_fd(), file::FileKind::Device, r"\Device\NamedPipe\".to_owned(), GENERIC_READ);
            let dev_h = file::wrap_non_owned_fd(backing.as_raw_fd(), file::FileKind::Device, r"\Device\NamedPipe".to_owned(), GENERIC_READ);
            let name_u16: Vec<u16> = tag.encode_utf16().collect();
            let mut wait_buf = vec![0u8; 14 + name_u16.len() * 2];
            wait_buf[0..8].copy_from_slice(&(-100_000i64).to_le_bytes()); // 10ms
            wait_buf[8..12].copy_from_slice(&((name_u16.len() * 2) as u32).to_le_bytes());
            wait_buf[12] = 1; // TimeoutSpecified
            for (i, u) in name_u16.iter().enumerate() {
                wait_buf[14 + i * 2..16 + i * 2].copy_from_slice(&u.to_le_bytes());
            }
            assert_eq!(
                checked_fsctl!(dev_h, ptr::null_mut(), ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_PIPE_WAIT, wait_buf.as_ptr().cast(), wait_buf.len() as u32, ptr::null_mut(), 0),
                STATUS_ILLEGAL_FUNCTION
            );
            assert_eq!(
                checked_fsctl!(dir_h, ptr::null_mut(), ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_PIPE_WAIT, wait_buf.as_ptr().cast(), wait_buf.len() as u32, ptr::null_mut(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(NtClose(dev_h), STATUS_SUCCESS);
            assert_eq!(NtClose(dir_h), STATUS_SUCCESS);

            // Async FSCTL_PIPE_LISTEN returns STATUS_PENDING, then completes when client connects.
            let ev = threads::CreateEventW(ptr::null_mut(), TRUE, FALSE, ptr::null());
            assert!(!ev.is_null());
            assert_eq!(
                checked_fsctl!(h, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_PIPE_LISTEN, ptr::null(), 0, ptr::null_mut(), 0),
                STATUS_PENDING
            );
            let client = file::CreateFileW(
                win_name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null_mut(),
                3, // OPEN_EXISTING
                0,
                ptr::null_mut(),
            );
            assert_ne!(client, file::INVALID_HANDLE_VALUE);
            assert_eq!(threads::WaitForSingleObject(ev, 5000), 0);
            assert_eq!(read_iosb(&iosb_raw), (STATUS_SUCCESS, 0));

            // Already connected -> STATUS_PIPE_CONNECTED; client listen -> STATUS_ILLEGAL_FUNCTION.
            assert_eq!(
                checked_fsctl!(h, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_PIPE_LISTEN, ptr::null(), 0, ptr::null_mut(), 0),
                STATUS_PIPE_CONNECTED
            );
            assert_eq!(
                checked_fsctl!(client, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_PIPE_LISTEN, ptr::null(), 0, ptr::null_mut(), 0),
                STATUS_ILLEGAL_FUNCTION
            );

            // Connection attributes (with dirty upper bits on output_buffer_length slot).
            let mut pid_raw = [0xEEu8; 5];
            let pid_ptr = pid_raw.as_mut_ptr().add(1);
            assert_eq!(
                checked_fsctl!(
                    h,
                    ev,
                    ptr::null(),
                    ptr::null_mut(),
                    iosb_ptr,
                    FSCTL_PIPE_GET_CONNECTION_ATTRIBUTE,
                    b"ClientProcessId\0".as_ptr().cast(),
                    16,
                    pid_ptr.cast(),
                    0xABCD_0000_0000_0004usize,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(pid_ptr.cast::<u32>().read_unaligned(), std::process::id());
            assert_eq!(read_iosb(&iosb_raw), (STATUS_SUCCESS, 4));
            assert_eq!(
                checked_fsctl!(
                    client,
                    ev,
                    ptr::null(),
                    ptr::null_mut(),
                    iosb_ptr,
                    FSCTL_PIPE_GET_CONNECTION_ATTRIBUTE,
                    b"ServerProcessId\0".as_ptr().cast(),
                    16,
                    pid_ptr.cast(),
                    4,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(pid_ptr.cast::<u32>().read_unaligned(), std::process::id());
            assert_eq!(
                checked_fsctl!(
                    client,
                    ev,
                    ptr::null(),
                    ptr::null_mut(),
                    iosb_ptr,
                    FSCTL_PIPE_GET_CONNECTION_ATTRIBUTE,
                    b"UnknownAttr\0".as_ptr().cast(),
                    12,
                    pid_ptr.cast(),
                    4,
                ),
                STATUS_ILLEGAL_FUNCTION
            );

            // Client writes a 6-byte message; server peeks truncated (4 bytes -> BUFFER_OVERFLOW), then full.
            let mut n = 0u32;
            assert_eq!(file::WriteFile(client, b"abcdef".as_ptr().cast(), 6, &mut n, ptr::null_mut()), TRUE);
            assert_eq!(
                checked_fsctl!(h, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_PIPE_PEEK, ptr::null(), 0, peek_ptr.cast(), 20),
                STATUS_BUFFER_OVERFLOW
            );
            assert_eq!(read_iosb(&iosb_raw), (STATUS_BUFFER_OVERFLOW, 20));
            assert_eq!(peek_ptr.cast::<u32>().read_unaligned(), FILE_PIPE_CONNECTED_STATE);
            assert_eq!(peek_ptr.add(4).cast::<u32>().read_unaligned(), 6);
            assert_eq!(peek_ptr.add(12).cast::<u32>().read_unaligned(), 6);
            assert_eq!(&peek_raw[17..21], b"abcd");

            assert_eq!(
                checked_fsctl!(h, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_PIPE_PEEK, ptr::null(), 0, peek_ptr.cast(), 32),
                STATUS_SUCCESS
            );
            assert_eq!(read_iosb(&iosb_raw), (STATUS_SUCCESS, 22));
            assert_eq!(&peek_raw[17..23], b"abcdef");

            // Drain message so server queue is empty.
            let mut drain = [0u8; 16];
            assert_eq!(file::ReadFile(h, drain.as_mut_ptr().cast(), 16, &mut n, ptr::null_mut()), TRUE);
            assert_eq!(&drain[..n as usize], b"abcdef");

            // Transceive on client in default byte read mode -> STATUS_INVALID_READ_MODE.
            let mut reply_raw = [0xCCu8; 33];
            let reply_ptr = reply_raw.as_mut_ptr().add(1);
            assert_eq!(
                checked_fsctl!(
                    client,
                    ev,
                    ptr::null(),
                    ptr::null_mut(),
                    iosb_ptr,
                    FSCTL_PIPE_TRANSCEIVE,
                    b"ping".as_ptr().cast(),
                    4,
                    reply_ptr.cast(),
                    16,
                ),
                STATUS_INVALID_READ_MODE
            );

            // Switch client to message read mode and run a real round-trip transaction.
            let mode = PIPE_READMODE_MESSAGE;
            assert_eq!(file::SetNamedPipeHandleState(client, &mode, ptr::null(), ptr::null()), TRUE);
            let srv_raw = h as usize;
            let responder = std::thread::spawn(move || {
                let mut req = [0u8; 16];
                let mut got = 0u32;
                assert_eq!(file::ReadFile(srv_raw as HANDLE, req.as_mut_ptr().cast(), 16, &mut got, ptr::null_mut()), TRUE);
                assert_eq!(&req[..got as usize], b"ping");
                assert_eq!(file::WriteFile(srv_raw as HANDLE, b"pong!".as_ptr().cast(), 5, &mut got, ptr::null_mut()), TRUE);
            });
            assert_eq!(
                checked_fsctl!(
                    client,
                    ev,
                    ptr::null(),
                    ptr::null_mut(),
                    iosb_ptr,
                    FSCTL_PIPE_TRANSCEIVE,
                    b"ping".as_ptr().cast(),
                    4,
                    reply_ptr.cast(),
                    16,
                ),
                STATUS_SUCCESS
            );
            responder.join().unwrap();
            assert_eq!(read_iosb(&iosb_raw), (STATUS_SUCCESS, 5));
            assert_eq!(&reply_raw[1..6], b"pong!");

            // Server impersonates client (real thread token), then reverts.
            assert_eq!(
                checked_fsctl!(h, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_PIPE_IMPERSONATE, ptr::null(), 0, ptr::null_mut(), 0),
                STATUS_SUCCESS
            );
            let mut tok = ptr::null_mut();
            assert_eq!(NtOpenThreadToken(CURRENT_THREAD, 0x0008 /* TOKEN_QUERY */, 1, &mut tok), STATUS_SUCCESS);
            assert!(!tok.is_null());
            assert_eq!(NtClose(tok), STATUS_SUCCESS);
            assert_eq!(advapi32::RevertToSelf(), TRUE);

            // Client cannot impersonate or disconnect.
            assert_eq!(
                checked_fsctl!(client, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_PIPE_IMPERSONATE, ptr::null(), 0, ptr::null_mut(), 0),
                STATUS_INVALID_DEVICE_REQUEST
            );
            assert_eq!(
                checked_fsctl!(client, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_PIPE_DISCONNECT, ptr::null(), 0, ptr::null_mut(), 0),
                STATUS_INVALID_DEVICE_REQUEST
            );

            // Server disconnects -> STATUS_SUCCESS; client sees STATUS_PIPE_DISCONNECTED.
            assert_eq!(
                checked_fsctl!(h, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_PIPE_DISCONNECT, ptr::null(), 0, ptr::null_mut(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(
                checked_fsctl!(client, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_PIPE_PEEK, ptr::null(), 0, peek_ptr.cast(), 32),
                STATUS_PIPE_DISCONNECTED
            );

            // Reconnect an overlapped client to verify async FSCTL_PIPE_TRANSCEIVE and PIPE_BUSY.
            let ov_client = file::CreateFileW(
                win_name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null_mut(),
                3, // OPEN_EXISTING
                FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            );
            assert_ne!(ov_client, file::INVALID_HANDLE_VALUE);
            assert_eq!(file::SetNamedPipeHandleState(ov_client, &mode, ptr::null(), ptr::null()), TRUE);

            // Pre-existing unread message on client rejects FSCTL_PIPE_TRANSCEIVE with STATUS_PIPE_BUSY.
            assert_eq!(file::WriteFile(h, b"queued".as_ptr().cast(), 6, &mut n, ptr::null_mut()), TRUE);
            assert_eq!(
                checked_fsctl!(
                    ov_client,
                    ev,
                    ptr::null(),
                    ptr::null_mut(),
                    iosb_ptr,
                    FSCTL_PIPE_TRANSCEIVE,
                    b"req".as_ptr().cast(),
                    3,
                    reply_ptr.cast(),
                    16,
                ),
                STATUS_PIPE_BUSY
            );
            assert_eq!(file::ReadFile(ov_client, drain.as_mut_ptr().cast(), 16, &mut n, ptr::null_mut()), TRUE);

            // Overlapped FSCTL_PIPE_TRANSCEIVE completes asynchronously via bridge thread.
            let srv_raw2 = h as usize;
            let async_responder = std::thread::spawn(move || {
                let mut req = [0u8; 16];
                let mut got = 0u32;
                assert_eq!(file::ReadFile(srv_raw2 as HANDLE, req.as_mut_ptr().cast(), 16, &mut got, ptr::null_mut()), TRUE);
                assert_eq!(&req[..got as usize], b"ask");
                assert_eq!(file::WriteFile(srv_raw2 as HANDLE, b"ans!".as_ptr().cast(), 4, &mut got, ptr::null_mut()), TRUE);
            });
            let tr_st = checked_fsctl!(
                ov_client,
                ev,
                ptr::null(),
                ptr::null_mut(),
                iosb_ptr,
                FSCTL_PIPE_TRANSCEIVE,
                b"ask".as_ptr().cast(),
                3,
                reply_ptr.cast(),
                16,
            );
            assert!(tr_st == STATUS_PENDING || tr_st == STATUS_SUCCESS);
            if tr_st == STATUS_PENDING {
                assert_eq!(threads::WaitForSingleObject(ev, 5000), 0);
            }
            async_responder.join().unwrap();
            assert_eq!(read_iosb(&iosb_raw), (STATUS_SUCCESS, 4));
            assert_eq!(&reply_raw[1..5], b"ans!");

            // Disconnect and start pending listen, then cancel via NtClose -> STATUS_CANCELLED.
            assert_eq!(NtClose(ov_client), STATUS_SUCCESS);
            assert_eq!(
                checked_fsctl!(h, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_PIPE_DISCONNECT, ptr::null(), 0, ptr::null_mut(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(
                checked_fsctl!(h, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_PIPE_LISTEN, ptr::null(), 0, ptr::null_mut(), 0),
                STATUS_PENDING
            );
            assert_eq!(NtClose(h), STATUS_SUCCESS);
            assert_eq!(threads::WaitForSingleObject(ev, 5000), 0);
            assert_eq!(read_iosb(&iosb_raw).0, STATUS_CANCELLED);

            teb::set_last_error(0x369C);
            assert_eq!(NtClose(client), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x369C);
            assert_eq!(NtClose(ev), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x369C);
        }
    }

    #[test]
    fn fsctl_disk_controls_and_error_contracts() {
        let dir = std::env::temp_dir().join(format!("port-nt-fsctl-{}", unique_tag("disk")));
        std::fs::create_dir_all(&dir).unwrap();
        let file_path = dir.join("sample.bin");
        std::fs::write(&file_path, vec![0xABu8; 8192]).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"P:\nt-fsctl", &dir);

        let win_file = to_wide_z(r"P:\nt-fsctl\sample.bin");
        let mut iosb_raw = [0x55u8; 17];
        unsafe {
            let iosb_ptr = iosb_raw.as_mut_ptr().add(1);
            let fh = file::CreateFileW(
                win_file.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null_mut(),
                3, // OPEN_EXISTING
                0,
                ptr::null_mut(),
            );
            assert_ne!(fh, file::INVALID_HANDLE_VALUE);
            let ev = threads::CreateEventW(ptr::null_mut(), TRUE, TRUE, ptr::null());
            assert!(!ev.is_null());

            // Unknown FSCTL resets event and leaves IOSB untouched (Wine tests/file.c).
            assert_eq!(
                NtFsControlFile(fh, ev, ptr::null(), ptr::null_mut(), iosb_ptr, 0xDEAD_BEEF, ptr::null(), 0, ptr::null_mut(), 0),
                STATUS_INVALID_DEVICE_REQUEST
            );
            assert_eq!(threads::WaitForSingleObject(ev, 0), 0x102); // WAIT_TIMEOUT (reset!)
            assert_eq!(read_iosb(&iosb_raw).0, 0x5555_5555);

            // Invalid event handle -> STATUS_INVALID_HANDLE; non-event -> OBJECT_TYPE_MISMATCH.
            assert_eq!(
                NtFsControlFile(fh, 0xDEAD_BEEFusize as HANDLE, ptr::null(), ptr::null_mut(), iosb_ptr, 0xDEAD_BEEF, ptr::null(), 0, ptr::null_mut(), 0),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtFsControlFile(fh, fh, ptr::null(), ptr::null_mut(), iosb_ptr, 0xDEAD_BEEF, ptr::null(), 0, ptr::null_mut(), 0),
                STATUS_OBJECT_TYPE_MISMATCH
            );

            // Non-null APC rejected before resetting event.
            assert_eq!(threads::SetEvent(ev), TRUE);
            assert_eq!(
                NtFsControlFile(fh, ev, 0x1000usize as *const c_void, ptr::null_mut(), iosb_ptr, FSCTL_IS_VOLUME_MOUNTED, ptr::null(), 0, ptr::null_mut(), 0),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(threads::WaitForSingleObject(ev, 0), 0);

            // FSCTL_GET_OBJECT_ID: short buffer -> BUFFER_TOO_SMALL, 64B unaligned -> SUCCESS.
            let mut oid_raw = [0xCCu8; 65];
            let oid_ptr = oid_raw.as_mut_ptr().add(1);
            assert_eq!(
                NtFsControlFile(fh, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_GET_OBJECT_ID, ptr::null(), 0, oid_ptr.cast(), 32),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(
                NtFsControlFile(fh, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_GET_OBJECT_ID, ptr::null(), 0, oid_ptr.cast(), 64),
                STATUS_SUCCESS
            );
            assert_eq!(read_iosb(&iosb_raw), (STATUS_SUCCESS, 64));
            assert_eq!(threads::WaitForSingleObject(ev, 0), 0);
            assert!(oid_raw[1..17].iter().any(|&b| b != 0));

            // FSCTL_GET_COMPRESSION, FSCTL_SET_COMPRESSION, FSCTL_SET_SPARSE, FSCTL_IS_VOLUME_MOUNTED,
            // FSCTL_GET_REPARSE_POINT (normal file -> STATUS_NOT_A_REPARSE_POINT).
            let mut comp_raw = [0xFFu8; 3];
            let comp_ptr = comp_raw.as_mut_ptr().add(1);
            assert_eq!(
                NtFsControlFile(fh, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_GET_COMPRESSION, ptr::null(), 0, comp_ptr.cast(), 2),
                STATUS_SUCCESS
            );
            assert_eq!(comp_ptr.cast::<u16>().read_unaligned(), 0);
            assert_eq!(read_iosb(&iosb_raw), (STATUS_SUCCESS, 2));

            let comp_one = 1u16;
            assert_eq!(
                NtFsControlFile(fh, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_SET_COMPRESSION, (&comp_one as *const u16).cast(), 2, ptr::null_mut(), 0),
                STATUS_NOT_SUPPORTED
            );
            assert_eq!(
                NtFsControlFile(fh, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_SET_SPARSE, ptr::null(), 0, ptr::null_mut(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtFsControlFile(fh, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_IS_VOLUME_MOUNTED, ptr::null(), 0, ptr::null_mut(), 0),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtFsControlFile(fh, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_GET_REPARSE_POINT, ptr::null(), 0, oid_ptr.cast(), 64),
                STATUS_NOT_A_REPARSE_POINT
            );

            // FSCTL_SET_ZERO_DATA zeroes first 4096 bytes of the file.
            let mut zrange = [0u8; 17];
            let zptr = zrange.as_mut_ptr().add(1);
            zptr.cast::<i64>().write_unaligned(0);
            zptr.add(8).cast::<i64>().write_unaligned(4096);
            assert_eq!(
                NtFsControlFile(fh, ev, ptr::null(), ptr::null_mut(), iosb_ptr, FSCTL_SET_ZERO_DATA, zptr.cast(), 16, ptr::null_mut(), 0),
                STATUS_SUCCESS
            );
            let data = std::fs::read(&file_path).unwrap();
            assert!(data[..4096].iter().all(|&b| b == 0));
            assert!(data[4096..].iter().all(|&b| b == 0xAB));

            assert_eq!(NtClose(ev), STATUS_SUCCESS);
            assert_eq!(NtClose(fh), STATUS_SUCCESS);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
