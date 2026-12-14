//! Guest-local legacy LAN Manager logging, alerting, messaging, service
//! control/install, and server service announcement bit providers:
//! - `NetErrorLogWrite` / `NetErrorLogRead` / `NetErrorLogClear` (`lmerrlog.h`)
//! - `NetAuditWrite` / `NetAuditRead` / `NetAuditClear` (`lmaudit.h`)
//! - `NetAlertRaise` / `NetAlertRaiseEx` (`lmalert.h`, via `\\.\MAILSLOT\Alerter`)
//! - `NetMessageBufferSend` (`lmmsg.h`, against local `NetMessageName*` aliases)
//! - `NetServiceControl` / `NetServiceInstall` (`lmsvc.h`, bridged to guest SCM)
//! - `I_NetServerSetServiceBits` / `I_NetServerSetServiceBitsEx` (`[MS-SRVS]`)
//!
//! References:
//! - MinGW-w64 public-domain `lmerrlog.h`, `lmaudit.h`, `lmalert.h`, `lmmsg.h`,
//!   `lmsvc.h`, `lmserver.h`, `lmcons.h`, `lmerr.h`
//! - `[MS-SRVS]` 3.1.4.49 (`NetrServerSetServiceBits`) and 3.1.4.50
//!   (`NetrServerSetServiceBitsEx`)
//! - Wine 12.0-rc2 `dlls/netapi32/netapi32.spec`, `dlls/srvcli/srvcli.spec`,
//!   and `include/lmmsg.h`
//! - Microsoft Learn Win32 Network Management API contracts
//!
//! Scope and limits:
//! - All state stays strictly inside the running guest process and guest VFS.
//! - Remote `server` / `servername` targets always fail with `NERR_INVALID_COMPUTER`.
//! - `NetErrorLog*` and `NetAudit*` store records in bounded process-local stores
//!   and export optional backup files through guest `CreateFileW(CREATE_NEW)`;
//!   they do not touch host logs or Windows Event Log channels.
//! - `NetAlertRaise` / `NetAlertRaiseEx` deliver `STD_ALERT` + payload packets to
//!   the guest mailslot `\\.\MAILSLOT\Alerter` and return `ERROR_FILE_NOT_FOUND`
//!   when no guest listener has created that mailslot.
//! - `NetMessageBufferSend` delivers only to aliases present in the local
//!   `NetMessageName*` table with a live `\\.\MAILSLOT\Messngr` listener;
//!   unregistered aliases fail with `NERR_NAME_NOT_FOUND`
//!   and no NetBIOS or network traffic is sent.
//! - `NetServiceControl` / `NetServiceInstall` bridge directly to `advapi32`'s
//!   in-memory guest SCM (`OpenSCManagerW`, `OpenServiceW`, `StartServiceW`,
//!   `ControlService`, `QueryServiceStatusEx`, `QueryServiceConfigW`); no host
//!   services or external binaries are launched.
//! - `I_NetServerSetServiceBits` / `I_NetServerSetServiceBitsEx` track local
//!   primary, transport-scoped, and emulated-server service bit masks (rejecting
//!   query-only `SV_TYPE_LOCAL_LIST_ONLY | SV_TYPE_DOMAIN_ENUM`); no network
//!   browser announcements are broadcast.

use super::transports::ServerTransportInfo0;
use super::*;
use crate::advapi32::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceConfigW,
    QueryServiceStatusEx, StartServiceW, SERVICE_STATUS, SERVICE_STATUS_PROCESS,
};
use crate::kernel32::file::{CreateFileW, WriteFile, INVALID_HANDLE_VALUE};
use crate::kernel32::threads::CloseHandle;
use crate::misc::mswsock::storage::{bytes as read_bytes, read, readable, string, writable};
use crate::strings::{read_wide_z, to_wide_z, wupper};
use crate::types::{FALSE, HANDLE};
use std::collections::BTreeMap;
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};
use std::time::{SystemTime, UNIX_EPOCH};

// ---------------------------------------------------------------------------
// Constants verified against MinGW-w64 lmerr.h / lmalert.h / lmcons.h / lmsvc.h
// ---------------------------------------------------------------------------

const NERR_SERVICE_INSTALLED: DWORD = NERR_BASE + 82; // 2182
const NERR_SERVICE_NOT_INSTALLED: DWORD = NERR_BASE + 84; // 2184
const NERR_BAD_SERVICE_NAME: DWORD = NERR_BASE + 85; // 2185
const NERR_SERVICE_CTL_TIMEOUT: DWORD = NERR_BASE + 86; // 2186
const NERR_SERVICE_NOT_CTRL: DWORD = NERR_BASE + 89; // 2189
const NERR_SERVICE_CTL_NOT_VALID: DWORD = NERR_BASE + 91; // 2191
const NERR_NAME_NOT_FOUND: DWORD = NERR_BASE + 173; // 2273
const NERR_LOG_OVERFLOW: DWORD = NERR_BASE + 277; // 2377
const NERR_LOG_FILE_CHANGED: DWORD = NERR_BASE + 278; // 2378
const NERR_INVALID_LOG_SEEK: DWORD = NERR_BASE + 340; // 2440

// HLOG offsetflag values (lmerrlog.h / lmaudit.h)
const LOGFLAGS_FORWARD: DWORD = 0x0;
const LOGFLAGS_BACKWARD: DWORD = 0x1;
const LOGFLAGS_SEEK: DWORD = 0x2;
const LOGFLAGS_VALID_MASK: DWORD = LOGFLAGS_FORWARD | LOGFLAGS_BACKWARD | LOGFLAGS_SEEK;

// Alert constants (lmalert.h / lmcons.h)
const EVLEN: usize = 16;
const SNLEN: usize = 80;
const ALERTER_MAILSLOT: &str = r"\\.\MAILSLOT\Alerter";
const MESSENGER_MAILSLOT: &str = r"\\.\MAILSLOT\Messngr";

// File/mailslot I/O constants (winnt.h / winbase.h)
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const CREATE_NEW: u32 = 1;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;

// Win32 SCM & LAN Manager service mapping constants (winsvc.h / lmsvc.h)
const SC_MANAGER_CONNECT: u32 = 0x0001;
const SERVICE_QUERY_CONFIG: u32 = 0x0001;
const SERVICE_QUERY_STATUS: u32 = 0x0004;
const SERVICE_START: u32 = 0x0010;
const SERVICE_STOP: u32 = 0x0020;
const SERVICE_PAUSE_CONTINUE: u32 = 0x0040;
const SERVICE_INTERROGATE: u32 = 0x0080;
const SERVICE_USER_DEFINED_CONTROL: u32 = 0x0100;
const SC_STATUS_PROCESS_INFO: u32 = 0;

const SERVICE_CONTROL_STOP: u32 = 1;
const SERVICE_CONTROL_PAUSE: u32 = 2;
const SERVICE_CONTROL_CONTINUE: u32 = 3;
const SERVICE_CONTROL_INTERROGATE: u32 = 4;

const SERVICE_STOPPED: u32 = 1;
const SERVICE_START_PENDING: u32 = 2;
const SERVICE_STOP_PENDING: u32 = 3;
const SERVICE_RUNNING: u32 = 4;
const SERVICE_CONTINUE_PENDING: u32 = 5;
const SERVICE_PAUSE_PENDING: u32 = 6;
const SERVICE_PAUSED: u32 = 7;

const SERVICE_ACCEPT_STOP: u32 = 0x1;
const SERVICE_ACCEPT_PAUSE_CONTINUE: u32 = 0x2;

const ERROR_INVALID_SERVICE_CONTROL: u32 = 1052;
const ERROR_SERVICE_REQUEST_TIMEOUT: u32 = 1053;
const ERROR_SERVICE_ALREADY_RUNNING: u32 = 1056;
const ERROR_SERVICE_DOES_NOT_EXIST: u32 = 1060;
const ERROR_SERVICE_CANNOT_ACCEPT_CTRL: u32 = 1061;
const ERROR_SERVICE_NOT_ACTIVE: u32 = 1062;
const ERROR_SERVICE_SPECIFIC_ERROR: u32 = 1066;

const SERVICE_CTRL_INTERROGATE: DWORD = 0;
const SERVICE_CTRL_PAUSE: DWORD = 1;
const SERVICE_CTRL_CONTINUE: DWORD = 2;
const SERVICE_CTRL_UNINSTALL: DWORD = 3;

const LM_SERVICE_UNINSTALLED: DWORD = 0x00;
const LM_SERVICE_INSTALL_PENDING: DWORD = 0x01;
const LM_SERVICE_UNINSTALL_PENDING: DWORD = 0x02;
const LM_SERVICE_INSTALLED: DWORD = 0x03;
const LM20_SERVICE_ACTIVE: DWORD = 0x00;
const LM20_SERVICE_CONTINUE_PENDING: DWORD = 0x04;
const LM20_SERVICE_PAUSE_PENDING: DWORD = 0x08;
const LM20_SERVICE_PAUSED: DWORD = 0x0C;
const LM_SERVICE_UNINSTALLABLE: DWORD = 0x10;
const LM_SERVICE_PAUSABLE: DWORD = 0x20;
const SERVICE_CCP_QUERY_HINT: DWORD = 0x10000;
const SERVICE_UIC_SYSTEM: DWORD = 3056;

// Server service announcement bits (lmserver.h)
const SV_TYPE_LOCAL_LIST_ONLY: DWORD = 0x4000_0000;
const SV_TYPE_DOMAIN_ENUM: DWORD = 0x8000_0000;
const SV_TYPE_QUERY_ONLY_MASK: DWORD = SV_TYPE_LOCAL_LIST_ONLY | SV_TYPE_DOMAIN_ENUM;

// Memory safety bounds
const MAX_LOG_RECORDS: usize = 4096;
const MAX_LOG_BYTES: usize = 4 * 1024 * 1024;
const MAX_RECORD_DATA_BYTES: u32 = 64 * 1024;
const MAX_ERROR_STRINGS: DWORD = 64;
const MAX_ERROR_STRING_UNITS: usize = 16 * 1024;
const MAX_ALERT_PAYLOAD: u32 = 64 * 1024;
const MAX_MESSAGE_BYTES: u32 = 64 * 1024;
const MAX_SERVICE_BITS_SCOPES: usize = 256;
const NETBIOS_NAME_LEN: usize = 16;

// ---------------------------------------------------------------------------
// Exact Win64 (LLP64) structures (lmerrlog.h / lmaudit.h / lmalert.h / lmsvc.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HLog {
    pub time: DWORD,
    pub last_flags: DWORD,
    pub offset: DWORD,
    pub rec_offset: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct ErrorLog {
    pub el_len: DWORD,
    pub el_reserved: DWORD,
    pub el_time: DWORD,
    pub el_error: DWORD,
    pub el_name: LPWSTR,
    pub el_text: LPWSTR,
    pub el_data: *mut u8,
    pub el_data_size: DWORD,
    pub el_nstrings: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub struct AuditEntry {
    pub ae_len: DWORD,
    pub ae_reserved: DWORD,
    pub ae_time: DWORD,
    pub ae_type: DWORD,
    pub ae_data_offset: DWORD,
    pub ae_data_size: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct StdAlert {
    pub alrt_timestamp: DWORD,
    pub alrt_eventname: [u16; EVLEN + 1],
    pub alrt_servicename: [u16; SNLEN + 1],
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct AdminOtherInfo {
    pub alrtad_errcode: DWORD,
    pub alrtad_numstrings: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct ErrlogOtherInfo {
    pub alrter_errcode: DWORD,
    pub alrter_offset: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct PrintOtherInfo {
    pub alrtpr_jobid: DWORD,
    pub alrtpr_status: DWORD,
    pub alrtpr_submitted: DWORD,
    pub alrtpr_size: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
pub struct UserOtherInfo {
    pub alrtus_errcode: DWORD,
    pub alrtus_numstrings: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct ServiceInfo2 {
    svci2_name: LPWSTR,
    svci2_status: DWORD,
    svci2_code: DWORD,
    svci2_pid: DWORD,
    svci2_text: LPWSTR,
    svci2_specific_error: DWORD,
    svci2_display_name: LPWSTR,
}

const _: () = {
    assert!(size_of::<HLog>() == 16);
    assert!(offset_of!(HLog, last_flags) == 4);
    assert!(offset_of!(HLog, offset) == 8);
    assert!(offset_of!(HLog, rec_offset) == 12);

    assert!(size_of::<ErrorLog>() == 48);
    assert!(offset_of!(ErrorLog, el_reserved) == 4);
    assert!(offset_of!(ErrorLog, el_time) == 8);
    assert!(offset_of!(ErrorLog, el_error) == 12);
    assert!(offset_of!(ErrorLog, el_name) == 16);
    assert!(offset_of!(ErrorLog, el_text) == 24);
    assert!(offset_of!(ErrorLog, el_data) == 32);
    assert!(offset_of!(ErrorLog, el_data_size) == 40);
    assert!(offset_of!(ErrorLog, el_nstrings) == 44);

    assert!(size_of::<AuditEntry>() == 24);
    assert!(offset_of!(AuditEntry, ae_reserved) == 4);
    assert!(offset_of!(AuditEntry, ae_time) == 8);
    assert!(offset_of!(AuditEntry, ae_type) == 12);
    assert!(offset_of!(AuditEntry, ae_data_offset) == 16);
    assert!(offset_of!(AuditEntry, ae_data_size) == 20);

    assert!(size_of::<StdAlert>() == 200);
    assert!(offset_of!(StdAlert, alrt_eventname) == 4);
    assert!(offset_of!(StdAlert, alrt_servicename) == 38);

    assert!(size_of::<AdminOtherInfo>() == 8);
    assert!(size_of::<ErrlogOtherInfo>() == 8);
    assert!(size_of::<PrintOtherInfo>() == 16);
    assert!(size_of::<UserOtherInfo>() == 8);

    assert!(size_of::<ServiceInfo2>() == 48);
    assert!(offset_of!(ServiceInfo2, svci2_status) == 8);
    assert!(offset_of!(ServiceInfo2, svci2_code) == 12);
    assert!(offset_of!(ServiceInfo2, svci2_pid) == 16);
    assert!(offset_of!(ServiceInfo2, svci2_text) == 24);
    assert!(offset_of!(ServiceInfo2, svci2_specific_error) == 32);
    assert!(offset_of!(ServiceInfo2, svci2_display_name) == 40);
};

// ---------------------------------------------------------------------------
// Shared RAII guards & helpers
// ---------------------------------------------------------------------------

struct RestoreLastError(u32);

impl RestoreLastError {
    fn capture() -> Self {
        Self(crate::teb::last_error())
    }
}

impl Drop for RestoreLastError {
    fn drop(&mut self) {
        crate::teb::set_last_error(self.0);
    }
}

struct ScmGuard(HANDLE);

impl Drop for ScmGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseServiceHandle(self.0);
            }
        }
    }
}

struct FileGuard(HANDLE);

impl Drop for FileGuard {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

fn now_unix_secs() -> DWORD {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs().min(u64::from(u32::MAX)) as DWORD)
}

fn next_nonzero_epoch(cur: DWORD) -> DWORD {
    let next = cur.wrapping_add(1);
    if next == 0 {
        1
    } else {
        next
    }
}

/// Write a backup file strictly through the guest VFS (`CREATE_NEW` so existing
/// files are never clobbered). Caller must not hold any store lock.
unsafe fn write_guest_backup_file(path: &str, payload: &[u8]) -> Result<(), DWORD> {
    let _teb = RestoreLastError::capture();
    let wide = to_wide_z(path);
    let h = CreateFileW(
        wide.as_ptr(),
        GENERIC_WRITE,
        0,
        null_mut(),
        CREATE_NEW,
        FILE_ATTRIBUTE_NORMAL,
        null_mut(),
    );
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        let err = crate::teb::last_error();
        return Err(if err == ERROR_SUCCESS {
            ERROR_CANT_ACCESS_FILE
        } else {
            err
        });
    }
    let _guard = FileGuard(h);
    let mut written_total = 0usize;
    while written_total < payload.len() {
        let chunk_len = (payload.len() - written_total).min(u32::MAX as usize) as u32;
        let mut written: u32 = 0;
        let ok = WriteFile(
            h,
            payload.as_ptr().add(written_total).cast(),
            chunk_len,
            &mut written,
            null_mut(),
        );
        if ok == FALSE {
            let err = crate::teb::last_error();
            return Err(if err == ERROR_SUCCESS {
                ERROR_GEN_FAILURE
            } else {
                err
            });
        }
        if written == 0 {
            return Err(ERROR_GEN_FAILURE);
        }
        written_total += written as usize;
    }
    Ok(())
}

/// Resolve the traversal cursor and ordered indices for `NetErrorLogRead` /
/// `NetAuditRead` given an `HLOG`, `offset`, `offsetflag`, store `epoch`, and
/// record count `len`.
fn resolve_log_traversal(
    hlog: HLog,
    offset: DWORD,
    offsetflag: DWORD,
    epoch: DWORD,
    len: usize,
) -> Result<(Vec<usize>, bool), DWORD> {
    if offsetflag & !LOGFLAGS_VALID_MASK != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let backward = (offsetflag & LOGFLAGS_BACKWARD) != 0;
    let seek = (offsetflag & LOGFLAGS_SEEK) != 0;
    let fresh = hlog.time == 0
        && ((hlog.offset == u32::MAX && hlog.rec_offset == u32::MAX)
            || (hlog.offset == 0 && hlog.rec_offset == 0));

    let indices: Vec<usize> = if seek {
        let idx = offset as usize;
        if len == 0 {
            if idx == 0 {
                Vec::new()
            } else {
                return Err(NERR_INVALID_LOG_SEEK);
            }
        } else if idx >= len {
            return Err(NERR_INVALID_LOG_SEEK);
        } else if backward {
            (0..=idx).rev().collect()
        } else {
            (idx..len).collect()
        }
    } else if fresh {
        if backward {
            (0..len).rev().collect()
        } else {
            (0..len).collect()
        }
    } else {
        if hlog.time != epoch {
            return Err(NERR_LOG_FILE_CHANGED);
        }
        let pos = hlog.rec_offset as usize;
        if pos > len {
            return Err(NERR_LOG_FILE_CHANGED);
        }
        if backward {
            (0..pos).rev().collect()
        } else {
            (pos..len).collect()
        }
    };

    Ok((indices, backward))
}

fn next_rec_offset_after_read(
    indices: &[usize],
    read_count: usize,
    backward: bool,
    len: usize,
) -> DWORD {
    if read_count == 0 {
        return if backward { 0 } else { len as DWORD };
    }
    let last_idx = indices[read_count - 1];
    if backward {
        last_idx as DWORD
    } else {
        (last_idx + 1) as DWORD
    }
}

// ---------------------------------------------------------------------------
// 1. NetErrorLogWrite / NetErrorLogRead / NetErrorLogClear (lmerrlog.h)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ErrorLogRecord {
    time: DWORD,
    error: DWORD,
    component: String,
    /// `strcount` NUL-terminated UTF-16LE strings stored contiguously (each NUL-terminated).
    strings_utf16: Vec<u16>,
    strcount: DWORD,
    data: Vec<u8>,
}

impl ErrorLogRecord {
    fn packed_size(&self) -> Option<usize> {
        let comp_bytes = wstr_bytes(&self.component);
        // Always include one extra trailing NUL unit after the string table.
        let text_bytes = self.strings_utf16.len().checked_add(1)?.checked_mul(2)?;
        let raw = size_of::<ErrorLog>()
            .checked_add(comp_bytes)?
            .checked_add(text_bytes)?
            .checked_add(self.data.len())?
            .checked_add(size_of::<DWORD>())?;
        raw.checked_next_multiple_of(8)
    }

    /// Pack this record into `dst` at `base_ptr + offset`. `dst` must be zeroed
    /// and have at least `self.packed_size()` bytes available from `offset`.
    unsafe fn write_into(&self, base_ptr: *mut u8, offset: usize) -> Option<usize> {
        let rec_len = self.packed_size()?;
        let rec_len_dw = DWORD::try_from(rec_len).ok()?;
        let rec_base = base_ptr.add(offset);
        let mut cur = size_of::<ErrorLog>();

        let name_ptr = rec_base.add(cur).cast::<u16>();
        for (i, u) in self.component.encode_utf16().chain([0u16]).enumerate() {
            name_ptr.add(i).write_unaligned(u);
        }
        cur += wstr_bytes(&self.component);

        let text_ptr = rec_base.add(cur).cast::<u16>();
        for (i, &u) in self.strings_utf16.iter().enumerate() {
            text_ptr.add(i).write_unaligned(u);
        }
        text_ptr.add(self.strings_utf16.len()).write_unaligned(0u16);
        cur += (self.strings_utf16.len() + 1) * 2;

        let data_ptr = if self.data.is_empty() {
            null_mut()
        } else {
            let p = rec_base.add(cur);
            std::ptr::copy_nonoverlapping(self.data.as_ptr(), p, self.data.len());
            p
        };

        rec_base.cast::<ErrorLog>().write_unaligned(ErrorLog {
            el_len: rec_len_dw,
            el_reserved: 0,
            el_time: self.time,
            el_error: self.error,
            el_name: name_ptr,
            el_text: text_ptr,
            el_data: data_ptr,
            el_data_size: self.data.len() as DWORD,
            el_nstrings: self.strcount,
        });

        // Trailing record length DWORD at end of record.
        rec_base
            .add(rec_len - size_of::<DWORD>())
            .cast::<DWORD>()
            .write_unaligned(rec_len_dw);

        Some(rec_len)
    }

    fn serialize_backup(&self) -> Vec<u8> {
        let comp_units: Vec<u16> = self.component.encode_utf16().chain([0]).collect();
        let mut out = Vec::new();
        out.extend_from_slice(&self.time.to_le_bytes());
        out.extend_from_slice(&self.error.to_le_bytes());
        out.extend_from_slice(&(comp_units.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.strcount.to_le_bytes());
        out.extend_from_slice(&(self.strings_utf16.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.data.len() as u32).to_le_bytes());
        for u in comp_units {
            out.extend_from_slice(&u.to_le_bytes());
        }
        for &u in &self.strings_utf16 {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out.extend_from_slice(&self.data);
        out
    }
}

struct ErrorLogStore {
    epoch: DWORD,
    records: Vec<ErrorLogRecord>,
    total_bytes: usize,
}

fn error_log_store() -> &'static Mutex<ErrorLogStore> {
    static STORE: OnceLock<Mutex<ErrorLogStore>> = OnceLock::new();
    STORE.get_or_init(|| {
        Mutex::new(ErrorLogStore {
            epoch: 1,
            records: Vec::new(),
            total_bytes: 0,
        })
    })
}

unsafe fn read_error_log_strings(msgbuf: *const u8, strcount: DWORD) -> Result<Vec<u16>, DWORD> {
    if strcount == 0 {
        return Ok(Vec::new());
    }
    if strcount > MAX_ERROR_STRINGS || msgbuf.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut out = Vec::new();
    let mut cur = msgbuf;
    for _ in 0..strcount {
        loop {
            if out.len() >= MAX_ERROR_STRING_UNITS {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let unit = read(cur.cast::<u16>()).map_err(|_| ERROR_INVALID_PARAMETER)?;
            cur = cur.add(2);
            out.push(unit);
            if unit == 0 {
                break;
            }
        }
    }
    Ok(out)
}

pub unsafe extern "win64" fn NetErrorLogWrite(
    reserved1: *const u8,
    code: DWORD,
    component: LPCWSTR,
    buffer: *const u8,
    numbytes: DWORD,
    msgbuf: *const u8,
    strcount: DWORD,
    reserved2: *const u8,
) -> DWORD {
    if !reserved1.is_null() || !reserved2.is_null() || component.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if numbytes > MAX_RECORD_DATA_BYTES || (numbytes > 0 && buffer.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(comp) = string(component.cast(), true) else {
        return ERROR_INVALID_PARAMETER;
    };
    if comp.is_empty() || comp.encode_utf16().count() > 256 {
        return ERROR_INVALID_PARAMETER;
    }
    let data = match read_bytes(buffer, numbytes) {
        Ok(d) => d,
        Err(_) => return ERROR_INVALID_PARAMETER,
    };
    let strings_utf16 = match read_error_log_strings(msgbuf, strcount) {
        Ok(s) => s,
        Err(e) => return e,
    };

    let rec = ErrorLogRecord {
        time: now_unix_secs(),
        error: code,
        component: comp,
        strings_utf16,
        strcount,
        data,
    };
    let Some(packed) = rec.packed_size() else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };

    let mut store = error_log_store().lock().unwrap_or_else(|e| e.into_inner());
    if store.records.len() >= MAX_LOG_RECORDS
        || store.total_bytes.saturating_add(packed) > MAX_LOG_BYTES
    {
        return NERR_LOG_OVERFLOW;
    }
    if store.records.try_reserve(1).is_err() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    store.total_bytes += packed;
    store.records.push(rec);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetErrorLogRead(
    server: LPCWSTR,
    reserved1: LPWSTR,
    errloghandle: *mut HLog,
    offset: DWORD,
    reserved2: *mut DWORD,
    reserved3: DWORD,
    offsetflag: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    bytesread: *mut DWORD,
    totalbytes: *mut DWORD,
) -> DWORD {
    if writable(bufptr, 1).is_err()
        || writable(bytesread, 1).is_err()
        || writable(totalbytes, 1).is_err()
        || writable(errloghandle, 1).is_err()
    {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    bytesread.write_unaligned(0);
    totalbytes.write_unaligned(0);

    if !reserved1.is_null() || !reserved2.is_null() || reserved3 != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = local_request(server) {
        return code;
    }

    let hlog = errloghandle.read_unaligned();
    let (epoch, selected, total_avail, more, next_rec_off) = {
        let store = error_log_store().lock().unwrap_or_else(|e| e.into_inner());
        let (indices, backward) =
            match resolve_log_traversal(hlog, offset, offsetflag, store.epoch, store.records.len())
            {
                Ok(v) => v,
                Err(code) => return code,
            };

        let mut total_avail = 0usize;
        for &idx in &indices {
            let Some(sz) = store.records[idx].packed_size() else {
                return ERROR_NOT_ENOUGH_MEMORY;
            };
            let Some(next) = total_avail.checked_add(sz) else {
                return ERROR_NOT_ENOUGH_MEMORY;
            };
            total_avail = next;
        }
        let Ok(total_avail_dw) = DWORD::try_from(total_avail) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };

        if indices.is_empty() {
            let updated = HLog {
                time: store.epoch,
                last_flags: offsetflag & LOGFLAGS_BACKWARD,
                offset: 0,
                rec_offset: if backward {
                    0
                } else {
                    store.records.len() as DWORD
                },
            };
            drop(store);
            errloghandle.write_unaligned(updated);
            return NERR_SUCCESS;
        }

        let mut fit_bytes = 0usize;
        let mut fit_count = 0usize;
        for &idx in &indices {
            let sz = store.records[idx].packed_size().unwrap();
            let next = fit_bytes + sz;
            if prefmaxlen != MAX_PREFERRED_LENGTH && next > prefmaxlen as usize {
                break;
            }
            fit_bytes = next;
            fit_count += 1;
        }

        if fit_count == 0 {
            drop(store);
            totalbytes.write_unaligned(total_avail_dw);
            return NERR_BUF_TOO_SMALL;
        }

        let selected: Vec<ErrorLogRecord> = indices[..fit_count]
            .iter()
            .map(|&idx| store.records[idx].clone())
            .collect();
        let more = fit_count < indices.len();
        let next_rec_off =
            next_rec_offset_after_read(&indices, fit_count, backward, store.records.len());
        (store.epoch, selected, total_avail_dw, more, next_rec_off)
    };

    let mut pack_total = 0usize;
    for rec in &selected {
        let Some(sz) = rec.packed_size() else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        let Some(next) = pack_total.checked_add(sz) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        pack_total = next;
    }
    let Ok(pack_total_dw) = DWORD::try_from(pack_total) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };

    let packer = match NetBufPacker::alloc(pack_total, pack_total) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let mut off = 0usize;
    for rec in &selected {
        let Some(written) = rec.write_into(packer.base(), off) else {
            return NERR_INTERNAL_ERROR;
        };
        off += written;
    }
    let status = packer.publish(bufptr);
    if status != NERR_SUCCESS {
        return status;
    }

    bytesread.write_unaligned(pack_total_dw);
    totalbytes.write_unaligned(total_avail);
    errloghandle.write_unaligned(HLog {
        time: epoch,
        last_flags: offsetflag & LOGFLAGS_BACKWARD,
        offset: pack_total_dw,
        rec_offset: next_rec_off,
    });

    if more {
        ERROR_MORE_DATA
    } else {
        NERR_SUCCESS
    }
}

pub unsafe extern "win64" fn NetErrorLogClear(
    server: LPCWSTR,
    backupfile: LPCWSTR,
    reserved: *const u8,
) -> DWORD {
    if !reserved.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = local_request(server) {
        return code;
    }

    let backup_path = if backupfile.is_null() {
        None
    } else {
        let Ok(p) = string(backupfile.cast(), true) else {
            return ERROR_INVALID_PARAMETER;
        };
        if p.is_empty() {
            None
        } else {
            Some(p)
        }
    };

    let mut store = error_log_store().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(path) = backup_path {
        let version = (store.epoch, store.records.len());
        let snapshot = store.records.clone();
        drop(store);
        let mut blob = Vec::new();
        blob.extend_from_slice(b"LMERRLOG");
        blob.extend_from_slice(&(snapshot.len() as u32).to_le_bytes());
        for rec in &snapshot {
            blob.extend_from_slice(&rec.serialize_backup());
        }
        if let Err(code) = write_guest_backup_file(&path, &blob) {
            return code;
        }
        store = error_log_store().lock().unwrap_or_else(|e| e.into_inner());
        if version != (store.epoch, store.records.len()) {
            return NERR_LOG_FILE_CHANGED;
        }
    }
    store.records.clear();
    store.total_bytes = 0;
    store.epoch = next_nonzero_epoch(store.epoch);
    NERR_SUCCESS
}

// ---------------------------------------------------------------------------
// 2. NetAuditWrite / NetAuditRead / NetAuditClear (lmaudit.h)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct AuditRecord {
    time: DWORD,
    audit_type: DWORD,
    data: Vec<u8>,
}

impl AuditRecord {
    fn packed_size(&self) -> Option<usize> {
        let raw = size_of::<AuditEntry>()
            .checked_add(self.data.len())?
            .checked_add(size_of::<DWORD>())?;
        raw.checked_next_multiple_of(4)
    }

    unsafe fn write_into(&self, base_ptr: *mut u8, offset: usize) -> Option<usize> {
        let rec_len = self.packed_size()?;
        let rec_len_dw = DWORD::try_from(rec_len).ok()?;
        let rec_base = base_ptr.add(offset);

        rec_base.cast::<AuditEntry>().write_unaligned(AuditEntry {
            ae_len: rec_len_dw,
            ae_reserved: 0,
            ae_time: self.time,
            ae_type: self.audit_type,
            ae_data_offset: size_of::<AuditEntry>() as DWORD,
            ae_data_size: self.data.len() as DWORD,
        });

        if !self.data.is_empty() {
            std::ptr::copy_nonoverlapping(
                self.data.as_ptr(),
                rec_base.add(size_of::<AuditEntry>()),
                self.data.len(),
            );
        }

        rec_base
            .add(rec_len - size_of::<DWORD>())
            .cast::<DWORD>()
            .write_unaligned(rec_len_dw);

        Some(rec_len)
    }

    fn serialize_backup(&self) -> Vec<u8> {
        let Some(sz) = self.packed_size() else {
            return Vec::new();
        };
        let mut buf = vec![0u8; sz];
        unsafe {
            let _ = self.write_into(buf.as_mut_ptr(), 0);
        }
        buf
    }
}

struct AuditLogStore {
    epoch: DWORD,
    records: Vec<AuditRecord>,
    total_bytes: usize,
}

fn audit_log_store() -> &'static Mutex<AuditLogStore> {
    static STORE: OnceLock<Mutex<AuditLogStore>> = OnceLock::new();
    STORE.get_or_init(|| {
        Mutex::new(AuditLogStore {
            epoch: 1,
            records: Vec::new(),
            total_bytes: 0,
        })
    })
}

pub unsafe extern "win64" fn NetAuditWrite(
    audit_type: DWORD,
    buf: *const u8,
    numbytes: DWORD,
    service: LPCWSTR,
    reserved: *const u8,
) -> DWORD {
    if !service.is_null() || !reserved.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if numbytes > MAX_RECORD_DATA_BYTES || (numbytes > 0 && buf.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let data = match read_bytes(buf, numbytes) {
        Ok(d) => d,
        Err(_) => return ERROR_INVALID_PARAMETER,
    };

    let rec = AuditRecord {
        time: now_unix_secs(),
        audit_type,
        data,
    };
    let Some(packed) = rec.packed_size() else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };

    let mut store = audit_log_store().lock().unwrap_or_else(|e| e.into_inner());
    if store.records.len() >= MAX_LOG_RECORDS
        || store.total_bytes.saturating_add(packed) > MAX_LOG_BYTES
    {
        return NERR_LOG_OVERFLOW;
    }
    if store.records.try_reserve(1).is_err() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    store.total_bytes += packed;
    store.records.push(rec);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetAuditRead(
    server: LPCWSTR,
    service: LPCWSTR,
    auditloghandle: *mut HLog,
    offset: DWORD,
    reserved1: *mut DWORD,
    reserved2: DWORD,
    offsetflag: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    bytesread: *mut DWORD,
    totalavailable: *mut DWORD,
) -> DWORD {
    if writable(bufptr, 1).is_err()
        || writable(bytesread, 1).is_err()
        || writable(totalavailable, 1).is_err()
        || writable(auditloghandle, 1).is_err()
    {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    bytesread.write_unaligned(0);
    totalavailable.write_unaligned(0);

    if !service.is_null() || !reserved1.is_null() || reserved2 != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = local_request(server) {
        return code;
    }

    let hlog = auditloghandle.read_unaligned();
    let (epoch, selected, total_avail, more, next_rec_off) = {
        let store = audit_log_store().lock().unwrap_or_else(|e| e.into_inner());
        let (indices, backward) =
            match resolve_log_traversal(hlog, offset, offsetflag, store.epoch, store.records.len())
            {
                Ok(v) => v,
                Err(code) => return code,
            };

        let mut total_avail = 0usize;
        for &idx in &indices {
            let Some(sz) = store.records[idx].packed_size() else {
                return ERROR_NOT_ENOUGH_MEMORY;
            };
            let Some(next) = total_avail.checked_add(sz) else {
                return ERROR_NOT_ENOUGH_MEMORY;
            };
            total_avail = next;
        }
        let Ok(total_avail_dw) = DWORD::try_from(total_avail) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };

        if indices.is_empty() {
            let updated = HLog {
                time: store.epoch,
                last_flags: offsetflag & LOGFLAGS_BACKWARD,
                offset: 0,
                rec_offset: if backward {
                    0
                } else {
                    store.records.len() as DWORD
                },
            };
            drop(store);
            auditloghandle.write_unaligned(updated);
            return NERR_SUCCESS;
        }

        let mut fit_bytes = 0usize;
        let mut fit_count = 0usize;
        for &idx in &indices {
            let sz = store.records[idx].packed_size().unwrap();
            let next = fit_bytes + sz;
            if prefmaxlen != MAX_PREFERRED_LENGTH && next > prefmaxlen as usize {
                break;
            }
            fit_bytes = next;
            fit_count += 1;
        }

        if fit_count == 0 {
            drop(store);
            totalavailable.write_unaligned(total_avail_dw);
            return NERR_BUF_TOO_SMALL;
        }

        let selected: Vec<AuditRecord> = indices[..fit_count]
            .iter()
            .map(|&idx| store.records[idx].clone())
            .collect();
        let more = fit_count < indices.len();
        let next_rec_off =
            next_rec_offset_after_read(&indices, fit_count, backward, store.records.len());
        (store.epoch, selected, total_avail_dw, more, next_rec_off)
    };

    let mut pack_total = 0usize;
    for rec in &selected {
        let Some(sz) = rec.packed_size() else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        let Some(next) = pack_total.checked_add(sz) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        pack_total = next;
    }
    let Ok(pack_total_dw) = DWORD::try_from(pack_total) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };

    let packer = match NetBufPacker::alloc(pack_total, pack_total) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let mut off = 0usize;
    for rec in &selected {
        let Some(written) = rec.write_into(packer.base(), off) else {
            return NERR_INTERNAL_ERROR;
        };
        off += written;
    }
    let status = packer.publish(bufptr);
    if status != NERR_SUCCESS {
        return status;
    }

    bytesread.write_unaligned(pack_total_dw);
    totalavailable.write_unaligned(total_avail);
    auditloghandle.write_unaligned(HLog {
        time: epoch,
        last_flags: offsetflag & LOGFLAGS_BACKWARD,
        offset: pack_total_dw,
        rec_offset: next_rec_off,
    });

    if more {
        ERROR_MORE_DATA
    } else {
        NERR_SUCCESS
    }
}

pub unsafe extern "win64" fn NetAuditClear(
    server: LPCWSTR,
    backupfile: LPCWSTR,
    service: LPCWSTR,
) -> DWORD {
    if !service.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = local_request(server) {
        return code;
    }

    let backup_path = if backupfile.is_null() {
        None
    } else {
        let Ok(p) = string(backupfile.cast(), true) else {
            return ERROR_INVALID_PARAMETER;
        };
        if p.is_empty() {
            None
        } else {
            Some(p)
        }
    };

    let mut store = audit_log_store().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(path) = backup_path {
        let version = (store.epoch, store.records.len());
        let snapshot = store.records.clone();
        drop(store);
        let mut blob = Vec::new();
        for rec in &snapshot {
            blob.extend_from_slice(&rec.serialize_backup());
        }
        if let Err(code) = write_guest_backup_file(&path, &blob) {
            return code;
        }
        store = audit_log_store().lock().unwrap_or_else(|e| e.into_inner());
        if version != (store.epoch, store.records.len()) {
            return NERR_LOG_FILE_CHANGED;
        }
    }
    store.records.clear();
    store.total_bytes = 0;
    store.epoch = next_nonzero_epoch(store.epoch);
    NERR_SUCCESS
}

// ---------------------------------------------------------------------------
// 3. NetAlertRaise / NetAlertRaiseEx (lmalert.h — via \\.\MAILSLOT\Alerter)
// ---------------------------------------------------------------------------

fn min_alert_var_size(event_name: &str) -> usize {
    if event_name.eq_ignore_ascii_case("ADMIN")
        || event_name.eq_ignore_ascii_case("ERRORLOG")
        || event_name.eq_ignore_ascii_case("USER")
    {
        size_of::<AdminOtherInfo>()
    } else if event_name.eq_ignore_ascii_case("PRINTING") {
        size_of::<PrintOtherInfo>()
    } else {
        0
    }
}

fn fill_wide_fixed<const N: usize>(dst: &mut [u16; N], text: &str) {
    dst.fill(0);
    for (slot, unit) in dst.iter_mut().take(N - 1).zip(text.encode_utf16()) {
        *slot = unit;
    }
}

unsafe fn deliver_mailslot_packet(slot_path: &str, packet: &[u8]) -> Result<(), DWORD> {
    let _teb = RestoreLastError::capture();
    let wide = to_wide_z(slot_path);
    let h = CreateFileW(
        wide.as_ptr(),
        GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        null_mut(),
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        null_mut(),
    );
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        let err = crate::teb::last_error();
        return Err(if err == ERROR_SUCCESS {
            ERROR_FILE_NOT_FOUND
        } else {
            err
        });
    }
    let _guard = FileGuard(h);
    let Ok(len) = u32::try_from(packet.len()) else {
        return Err(ERROR_INVALID_PARAMETER);
    };
    let mut written: u32 = 0;
    if WriteFile(h, packet.as_ptr().cast(), len, &mut written, null_mut()) == FALSE {
        let err = crate::teb::last_error();
        return Err(if err == ERROR_SUCCESS {
            ERROR_GEN_FAILURE
        } else {
            err
        });
    }
    if written != len {
        return Err(ERROR_GEN_FAILURE);
    }
    Ok(())
}

pub unsafe extern "win64" fn NetAlertRaise(
    alert_event_name: LPCWSTR,
    buffer: *const u8,
    buffer_size: DWORD,
) -> DWORD {
    if alert_event_name.is_null() || buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(event_name) = string(alert_event_name.cast(), true) else {
        return ERROR_INVALID_PARAMETER;
    };
    let ev_units = event_name.encode_utf16().count();
    if ev_units == 0 || ev_units > EVLEN {
        return ERROR_INVALID_PARAMETER;
    }
    let min_size = size_of::<StdAlert>() + min_alert_var_size(&event_name);
    if (buffer_size as usize) < min_size || buffer_size > MAX_ALERT_PAYLOAD {
        return ERROR_INVALID_PARAMETER;
    }
    let mut packet = match read_bytes(buffer, buffer_size) {
        Ok(b) => b,
        Err(_) => return ERROR_INVALID_PARAMETER,
    };

    let mut hdr = packet.as_ptr().cast::<StdAlert>().read_unaligned();
    if hdr.alrt_timestamp == 0 {
        hdr.alrt_timestamp = now_unix_secs();
    }
    if hdr.alrt_eventname[0] == 0 {
        fill_wide_fixed(&mut hdr.alrt_eventname, &event_name);
    } else {
        hdr.alrt_eventname[EVLEN] = 0;
    }
    hdr.alrt_servicename[SNLEN] = 0;
    packet.as_mut_ptr().cast::<StdAlert>().write_unaligned(hdr);

    match deliver_mailslot_packet(ALERTER_MAILSLOT, &packet) {
        Ok(()) => NERR_SUCCESS,
        Err(code) => code,
    }
}

pub unsafe extern "win64" fn NetAlertRaiseEx(
    alert_event_name: LPCWSTR,
    variable_info: *const u8,
    variable_info_size: DWORD,
    service_name: LPCWSTR,
) -> DWORD {
    if alert_event_name.is_null() || service_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(event_name) = string(alert_event_name.cast(), true) else {
        return ERROR_INVALID_PARAMETER;
    };
    let ev_units = event_name.encode_utf16().count();
    if ev_units == 0 || ev_units > EVLEN {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(svc_name) = string(service_name.cast(), true) else {
        return ERROR_INVALID_PARAMETER;
    };
    let svc_units = svc_name.encode_utf16().count();
    if svc_units == 0 || svc_units > SNLEN {
        return ERROR_INVALID_PARAMETER;
    }
    let min_var = min_alert_var_size(&event_name);
    let max_var = MAX_ALERT_PAYLOAD as usize - size_of::<StdAlert>();
    if (variable_info_size as usize) < min_var
        || (variable_info_size as usize) > max_var
        || (variable_info_size > 0 && variable_info.is_null())
    {
        return ERROR_INVALID_PARAMETER;
    }
    let var_bytes = match read_bytes(variable_info, variable_info_size) {
        Ok(b) => b,
        Err(_) => return ERROR_INVALID_PARAMETER,
    };

    let mut hdr = StdAlert {
        alrt_timestamp: now_unix_secs(),
        alrt_eventname: [0; EVLEN + 1],
        alrt_servicename: [0; SNLEN + 1],
    };
    fill_wide_fixed(&mut hdr.alrt_eventname, &event_name);
    fill_wide_fixed(&mut hdr.alrt_servicename, &svc_name);

    let total = size_of::<StdAlert>() + var_bytes.len();
    let mut packet = Vec::new();
    if packet.try_reserve_exact(total).is_err() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    packet.resize(size_of::<StdAlert>(), 0);
    packet.as_mut_ptr().cast::<StdAlert>().write_unaligned(hdr);
    packet.extend_from_slice(&var_bytes);

    match deliver_mailslot_packet(ALERTER_MAILSLOT, &packet) {
        Ok(()) => NERR_SUCCESS,
        Err(code) => code,
    }
}

// ---------------------------------------------------------------------------
// 4. NetMessageBufferSend (lmmsg.h, local alias delivery via Messngr)
// ---------------------------------------------------------------------------

unsafe fn validate_msg_alias(raw: LPCWSTR) -> Result<String, DWORD> {
    if raw.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let text = string(raw.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let wide = to_wide_z(&text);
    let units = checked_name(wide.as_ptr(), NAMETYPE_MESSAGE)?;
    if units.contains(&u16::from(b'*')) {
        return Err(ERROR_INVALID_NAME);
    }
    let upper: Vec<u16> = units.into_iter().map(wupper).collect();
    String::from_utf16(&upper).map_err(|_| ERROR_INVALID_NAME)
}

pub unsafe extern "win64" fn NetMessageBufferSend(
    servername: LPCWSTR,
    msgname: LPCWSTR,
    fromname: LPCWSTR,
    buf: *const u8,
    buflen: DWORD,
) -> DWORD {
    if let Err(code) = local_request(servername) {
        return code;
    }
    let to_alias = match validate_msg_alias(msgname) {
        Ok(name) => name,
        Err(code) => return code,
    };
    let from_alias = if fromname.is_null() {
        let comp = host_computer_name();
        let units: Vec<u16> = comp.encode_utf16().take(15).map(wupper).collect();
        String::from_utf16_lossy(&units)
    } else {
        match validate_msg_alias(fromname) {
            Ok(name) => name,
            Err(code) => return code,
        }
    };
    if buf.is_null() || buflen > MAX_MESSAGE_BYTES {
        return ERROR_INVALID_PARAMETER;
    }
    let payload = match read_bytes(buf, buflen) {
        Ok(b) => b,
        Err(_) => return ERROR_INVALID_PARAMETER,
    };

    // Verify target alias exists in the local NetMessageName* table without
    // holding any local lock.
    let to_wide = to_wide_z(&to_alias);
    let mut info: *mut u8 = null_mut();
    let lookup = NetMessageNameGetInfo(null(), to_wide.as_ptr(), 0, &mut info);
    if !info.is_null() {
        NetApiBufferFree(info.cast());
    }
    if lookup != NERR_SUCCESS {
        return if lookup == NERR_NAME_NOT_FOUND {
            NERR_NAME_NOT_FOUND
        } else {
            lookup
        };
    }

    // Guest Messngr packet: `from\0to\0` UTF-16LE + raw `buf` bytes.
    let mut wire = Vec::new();
    for u in from_alias.encode_utf16().chain([0u16]) {
        wire.extend_from_slice(&u.to_le_bytes());
    }
    for u in to_alias.encode_utf16().chain([0u16]) {
        wire.extend_from_slice(&u.to_le_bytes());
    }
    wire.extend_from_slice(&payload);
    deliver_mailslot_packet(MESSENGER_MAILSLOT, &wire)
        .err()
        .unwrap_or(NERR_SUCCESS)
}

// ---------------------------------------------------------------------------
// 5. NetServiceControl / NetServiceInstall (lmsvc.h — bridged to guest SCM)
// ---------------------------------------------------------------------------

fn canonical_lm_service(raw: &str) -> &str {
    if raw.eq_ignore_ascii_case("WORKSTATION") {
        "LanmanWorkstation"
    } else if raw.eq_ignore_ascii_case("SERVER") {
        "LanmanServer"
    } else {
        raw
    }
}

unsafe fn parse_service_name(service: LPCWSTR) -> Result<String, DWORD> {
    if service.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name = string(service.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)?;
    if name.is_empty()
        || name.encode_utf16().count() > 256
        || name
            .chars()
            .any(|c| c < ' ' || matches!(c, '\\' | '/' | '\0'))
    {
        return Err(NERR_BAD_SERVICE_NAME);
    }
    Ok(name)
}

fn map_ssp_to_lm(ssp: &SERVICE_STATUS_PROCESS) -> (DWORD, DWORD, DWORD) {
    let mut status = match ssp.dwCurrentState {
        SERVICE_STOPPED => LM_SERVICE_UNINSTALLED,
        SERVICE_START_PENDING => LM_SERVICE_INSTALL_PENDING,
        SERVICE_STOP_PENDING => LM_SERVICE_UNINSTALL_PENDING,
        SERVICE_RUNNING => LM_SERVICE_INSTALLED | LM20_SERVICE_ACTIVE,
        SERVICE_CONTINUE_PENDING => LM_SERVICE_INSTALLED | LM20_SERVICE_CONTINUE_PENDING,
        SERVICE_PAUSE_PENDING => LM_SERVICE_INSTALLED | LM20_SERVICE_PAUSE_PENDING,
        SERVICE_PAUSED => LM_SERVICE_INSTALLED | LM20_SERVICE_PAUSED,
        _ => LM_SERVICE_UNINSTALLED,
    };
    if ssp.dwControlsAccepted & SERVICE_ACCEPT_STOP != 0 {
        status |= LM_SERVICE_UNINSTALLABLE;
    }
    if ssp.dwControlsAccepted & SERVICE_ACCEPT_PAUSE_CONTINUE != 0 {
        status |= LM_SERVICE_PAUSABLE;
    }
    let (code, specific) = match ssp.dwCurrentState {
        SERVICE_START_PENDING
        | SERVICE_STOP_PENDING
        | SERVICE_CONTINUE_PENDING
        | SERVICE_PAUSE_PENDING => {
            let wait_tenths = (ssp.dwWaitHint / 100).min(0xFFFF);
            let chkpt = ssp.dwCheckPoint & 0xFF;
            let encoded = SERVICE_CCP_QUERY_HINT
                | chkpt
                | ((wait_tenths & 0x00FF) << 8)
                | ((wait_tenths & 0xFF00) << 12);
            (encoded, 0)
        }
        _ => {
            if ssp.dwWin32ExitCode == ERROR_SERVICE_SPECIFIC_ERROR {
                (SERVICE_UIC_SYSTEM << 16, ssp.dwServiceSpecificExitCode)
            } else if ssp.dwWin32ExitCode != 0 {
                (
                    (SERVICE_UIC_SYSTEM << 16) | (ssp.dwWin32ExitCode & 0xFFFF),
                    ssp.dwWin32ExitCode,
                )
            } else {
                (0, 0)
            }
        }
    };
    (status, code, specific)
}

unsafe fn query_service_display_name(hsvc: HANDLE, fallback: &str) -> String {
    let mut needed: u32 = 0;
    let _ = QueryServiceConfigW(hsvc, null_mut(), 0, &mut needed);
    if needed < 64 || needed > 64 * 1024 {
        return fallback.to_string();
    }
    let mut buf = vec![0u8; needed as usize];
    if QueryServiceConfigW(hsvc, buf.as_mut_ptr(), needed, &mut needed) == FALSE {
        return fallback.to_string();
    }
    // QUERY_SERVICE_CONFIGW::lpDisplayName sits at offset 56 on Win64.
    let disp_ptr = buf.as_ptr().add(56).cast::<LPWSTR>().read_unaligned();
    if disp_ptr.is_null() {
        return fallback.to_string();
    }
    let disp = read_wide_z(disp_ptr, 256);
    if disp.is_empty() {
        fallback.to_string()
    } else {
        disp
    }
}

unsafe fn pack_service_info2(
    name: &str,
    display_name: &str,
    ssp: &SERVICE_STATUS_PROCESS,
    bufptr: *mut *mut u8,
) -> DWORD {
    let (lm_status, lm_code, specific_error) = map_ssp_to_lm(ssp);
    let header_bytes = size_of::<ServiceInfo2>();
    let Some(total_bytes) = header_bytes
        .checked_add(wstr_bytes(name))
        .and_then(|v| v.checked_add(wstr_bytes("")))
        .and_then(|v| v.checked_add(wstr_bytes(display_name)))
    else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    let mut p = match NetBufPacker::alloc(total_bytes, header_bytes) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let name_ptr = p.push_wstr(name);
    let text_ptr = p.push_wstr("");
    let disp_ptr = p.push_wstr(display_name);
    p.base()
        .cast::<ServiceInfo2>()
        .write_unaligned(ServiceInfo2 {
            svci2_name: name_ptr,
            svci2_status: lm_status,
            svci2_code: lm_code,
            svci2_pid: ssp.dwProcessId,
            svci2_text: text_ptr,
            svci2_specific_error: specific_error,
            svci2_display_name: disp_ptr,
        });
    p.publish(bufptr)
}

unsafe fn open_guest_service(
    scm: HANDLE,
    requested: &str,
    access: u32,
) -> Result<(HANDLE, String), DWORD> {
    let req_w = to_wide_z(requested);
    let h = OpenServiceW(scm, req_w.as_ptr(), access);
    if !h.is_null() {
        return Ok((h, requested.to_string()));
    }
    let err = crate::teb::last_error();
    let canonical = canonical_lm_service(requested);
    if err == ERROR_SERVICE_DOES_NOT_EXIST && !canonical.eq_ignore_ascii_case(requested) {
        let can_w = to_wide_z(canonical);
        let h2 = OpenServiceW(scm, can_w.as_ptr(), access);
        if !h2.is_null() {
            return Ok((h2, canonical.to_string()));
        }
        return Err(crate::teb::last_error());
    }
    Err(err)
}

pub unsafe extern "win64" fn NetServiceControl(
    servername: LPCWSTR,
    service: LPCWSTR,
    opcode: DWORD,
    _arg: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if writable(bufptr, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    if let Err(code) = local_request(servername) {
        return code;
    }
    let requested = match parse_service_name(service) {
        Ok(s) => s,
        Err(code) => return code,
    };

    let (sc_ctrl, ctrl_access) = match opcode {
        SERVICE_CTRL_INTERROGATE => (SERVICE_CONTROL_INTERROGATE, SERVICE_INTERROGATE),
        SERVICE_CTRL_PAUSE => (SERVICE_CONTROL_PAUSE, SERVICE_PAUSE_CONTINUE),
        SERVICE_CTRL_CONTINUE => (SERVICE_CONTROL_CONTINUE, SERVICE_PAUSE_CONTINUE),
        SERVICE_CTRL_UNINSTALL => (SERVICE_CONTROL_STOP, SERVICE_STOP),
        128..=255 => (opcode, SERVICE_USER_DEFINED_CONTROL),
        _ => return NERR_SERVICE_CTL_NOT_VALID,
    };

    let _teb = RestoreLastError::capture();
    let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
    if scm.is_null() {
        return crate::teb::last_error();
    }
    let _scm_guard = ScmGuard(scm);

    let (hsvc, resolved_name) = match open_guest_service(
        scm,
        &requested,
        ctrl_access | SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG,
    ) {
        Ok(v) => v,
        Err(ERROR_SERVICE_DOES_NOT_EXIST) => return NERR_SERVICE_NOT_INSTALLED,
        Err(code) => return code,
    };
    let _svc_guard = ScmGuard(hsvc);

    let mut cur_ssp = SERVICE_STATUS_PROCESS::default();
    let mut needed: u32 = 0;
    if QueryServiceStatusEx(
        hsvc,
        SC_STATUS_PROCESS_INFO,
        (&raw mut cur_ssp).cast(),
        size_of::<SERVICE_STATUS_PROCESS>() as u32,
        &mut needed,
    ) == FALSE
    {
        return crate::teb::last_error();
    }
    if cur_ssp.dwCurrentState == SERVICE_STOPPED {
        return NERR_SERVICE_NOT_INSTALLED;
    }

    let mut st = SERVICE_STATUS::default();
    if ControlService(hsvc, sc_ctrl, &mut st) == FALSE {
        return match crate::teb::last_error() {
            ERROR_SERVICE_NOT_ACTIVE => NERR_SERVICE_NOT_INSTALLED,
            ERROR_INVALID_SERVICE_CONTROL => NERR_SERVICE_CTL_NOT_VALID,
            ERROR_SERVICE_CANNOT_ACCEPT_CTRL => NERR_SERVICE_NOT_CTRL,
            ERROR_SERVICE_REQUEST_TIMEOUT => NERR_SERVICE_CTL_TIMEOUT,
            other => other,
        };
    }

    let mut updated = SERVICE_STATUS_PROCESS::default();
    if QueryServiceStatusEx(
        hsvc,
        SC_STATUS_PROCESS_INFO,
        (&raw mut updated).cast(),
        size_of::<SERVICE_STATUS_PROCESS>() as u32,
        &mut needed,
    ) == FALSE
    {
        updated.dwServiceType = st.dwServiceType;
        updated.dwCurrentState = st.dwCurrentState;
        updated.dwControlsAccepted = st.dwControlsAccepted;
        updated.dwWin32ExitCode = st.dwWin32ExitCode;
        updated.dwServiceSpecificExitCode = st.dwServiceSpecificExitCode;
        updated.dwCheckPoint = st.dwCheckPoint;
        updated.dwWaitHint = st.dwWaitHint;
        updated.dwProcessId = cur_ssp.dwProcessId;
    }

    let display_name = query_service_display_name(hsvc, &resolved_name);
    pack_service_info2(&resolved_name, &display_name, &updated, bufptr)
}

pub unsafe extern "win64" fn NetServiceInstall(
    servername: LPCWSTR,
    service: LPCWSTR,
    argc: DWORD,
    argv: *const LPCWSTR,
    bufptr: *mut *mut u8,
) -> DWORD {
    if writable(bufptr, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    if let Err(code) = local_request(servername) {
        return code;
    }
    let requested = match parse_service_name(service) {
        Ok(s) => s,
        Err(code) => return code,
    };
    if argc > 4096 || (argc > 0 && argv.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    if argc > 0 && readable(argv, argc).is_err() {
        return ERROR_INVALID_PARAMETER;
    }

    let mut owned_args: Vec<Vec<u16>> = Vec::new();
    if owned_args.try_reserve_exact(argc as usize).is_err() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    for i in 0..argc as usize {
        let p = argv.add(i).read_unaligned();
        if p.is_null() {
            return ERROR_INVALID_PARAMETER;
        }
        let Ok(s) = string(p.cast(), true) else {
            return ERROR_INVALID_PARAMETER;
        };
        owned_args.push(to_wide_z(&s));
    }
    let arg_ptrs: Vec<LPCWSTR> = owned_args.iter().map(|v| v.as_ptr()).collect();

    let _teb = RestoreLastError::capture();
    let scm = OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT);
    if scm.is_null() {
        return crate::teb::last_error();
    }
    let _scm_guard = ScmGuard(scm);

    let (hsvc, resolved_name) = match open_guest_service(
        scm,
        &requested,
        SERVICE_START | SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG,
    ) {
        Ok(v) => v,
        Err(ERROR_SERVICE_DOES_NOT_EXIST) => return NERR_BAD_SERVICE_NAME,
        Err(code) => return code,
    };
    let _svc_guard = ScmGuard(hsvc);

    let argv_ptr = if arg_ptrs.is_empty() {
        null()
    } else {
        arg_ptrs.as_ptr()
    };
    if StartServiceW(hsvc, argc, argv_ptr) == FALSE {
        return match crate::teb::last_error() {
            ERROR_SERVICE_ALREADY_RUNNING => NERR_SERVICE_INSTALLED,
            other => other,
        };
    }

    let mut ssp = SERVICE_STATUS_PROCESS::default();
    let mut needed: u32 = 0;
    if QueryServiceStatusEx(
        hsvc,
        SC_STATUS_PROCESS_INFO,
        (&raw mut ssp).cast(),
        size_of::<SERVICE_STATUS_PROCESS>() as u32,
        &mut needed,
    ) == FALSE
    {
        return crate::teb::last_error();
    }

    let display_name = query_service_display_name(hsvc, &resolved_name);
    pack_service_info2(&resolved_name, &display_name, &ssp, bufptr)
}

// ---------------------------------------------------------------------------
// 6. I_NetServerSetServiceBits / I_NetServerSetServiceBitsEx ([MS-SRVS])
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ServerServiceBitsState {
    primary: DWORD,
    /// Per-(emulated_server_upper, transport_upper) bitmask entries.
    /// `emulated == ""` represents the primary local server.
    scoped: BTreeMap<(String, String), DWORD>,
}

fn service_bits_state() -> &'static Mutex<ServerServiceBitsState> {
    static STATE: OnceLock<Mutex<ServerServiceBitsState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(ServerServiceBitsState::default()))
}

/// Active local server service bits set via `I_NetServerSetServiceBits` /
/// `I_NetServerSetServiceBitsEx` for the primary local server. Intended to be
/// ORed into `NetServerGetInfo` (levels 101 and 102).
#[allow(dead_code)]
pub(super) fn server_service_bits() -> DWORD {
    let state = service_bits_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut bits = state.primary;
    for ((emulated, _transport), &mask) in &state.scoped {
        if emulated.is_empty() {
            bits |= mask;
        }
    }
    bits
}

fn encode_netbios_16(name: &str) -> Result<[u8; NETBIOS_NAME_LEN], DWORD> {
    let wide = to_wide_z(name);
    let units = unsafe { checked_name(wide.as_ptr(), NAMETYPE_COMPUTER) }?;
    if units.is_empty() || units.len() > NETBIOS_NAME_LEN - 1 {
        return Err(ERROR_INVALID_NAME);
    }
    let mut out = [b' '; NETBIOS_NAME_LEN];
    for (i, &u) in units.iter().enumerate() {
        let up = wupper(u);
        if up > 0x7F {
            return Err(ERROR_INVALID_NAME);
        }
        out[i] = up as u8;
    }
    Ok(out)
}

unsafe fn find_server_transport_match(
    transport_filter: Option<&str>,
    emulated_nb: Option<&[u8; NETBIOS_NAME_LEN]>,
) -> Result<bool, DWORD> {
    let mut buf: *mut u8 = null_mut();
    let mut entries: DWORD = 0;
    let mut total: DWORD = 0;
    let rc = NetServerTransportEnum(
        null(),
        0,
        &mut buf,
        MAX_PREFERRED_LENGTH,
        &mut entries,
        &mut total,
        null_mut(),
    );
    if rc != NERR_SUCCESS {
        if !buf.is_null() {
            NetApiBufferFree(buf.cast());
        }
        return Err(rc);
    }
    let mut matched = false;
    if !buf.is_null() {
        let base = buf.cast::<ServerTransportInfo0>();
        for i in 0..entries as usize {
            let row = base.add(i).read_unaligned();
            let t_ok = match transport_filter {
                None => true,
                Some(want) => {
                    !row.svti0_transportname.is_null()
                        && accounts::compare(&read_wide_z(row.svti0_transportname, 260), want)
                            .is_eq()
                }
            };
            let e_ok = match emulated_nb {
                None => true,
                Some(want_nb) => {
                    !row.svti0_transportaddress.is_null()
                        && row.svti0_transportaddresslength as usize == NETBIOS_NAME_LEN
                        && std::slice::from_raw_parts(row.svti0_transportaddress, NETBIOS_NAME_LEN)
                            == want_nb
                }
            };
            if t_ok && e_ok {
                matched = true;
                break;
            }
        }
        NetApiBufferFree(buf.cast());
    }
    Ok(matched)
}

unsafe fn set_service_bits_impl(
    server_name: LPCWSTR,
    emulated_server_name: LPCWSTR,
    transport_name: LPCWSTR,
    interest: DWORD,
    service_bits: DWORD,
    _update_immediately: DWORD,
) -> DWORD {
    if let Err(code) = local_request(server_name) {
        return code;
    }

    // Never permit query-only NetServerEnum filter bits to be stored as server
    // capabilities.
    if (service_bits & interest & SV_TYPE_QUERY_ONLY_MASK) != 0 {
        return ERROR_INVALID_DATA;
    }

    let transport_key = if transport_name.is_null() {
        String::new()
    } else {
        let Ok(t) = string(transport_name.cast(), true) else {
            return ERROR_INVALID_PARAMETER;
        };
        if t.encode_utf16().count() > 260 || t.chars().any(|c| c < ' ') {
            return ERROR_INVALID_PARAMETER;
        }
        t
    };

    let (emulated_key, emulated_nb) = if emulated_server_name.is_null() {
        (String::new(), None)
    } else {
        let Ok(raw) = string(emulated_server_name.cast(), true) else {
            return ERROR_INVALID_PARAMETER;
        };
        if raw.is_empty() {
            (String::new(), None)
        } else {
            let bare = raw.strip_prefix(r"\\").unwrap_or(&raw);
            let nb = match encode_netbios_16(bare) {
                Ok(nb) => nb,
                Err(code) => return code,
            };
            if accounts::compare(bare, &host_computer_name()).is_eq() {
                (String::new(), None)
            } else {
                (bare.to_ascii_uppercase(), Some(nb))
            }
        }
    };

    // If caller constrained to a specific transport and/or emulated server name,
    // verify the binding exists in NetServerTransportEnum before mutating.
    if !transport_key.is_empty() || emulated_nb.is_some() {
        let filter_t = if transport_key.is_empty() {
            None
        } else {
            Some(transport_key.as_str())
        };
        match find_server_transport_match(filter_t, emulated_nb.as_ref()) {
            Ok(true) => {}
            Ok(false) => return NERR_NET_NAME_NOT_FOUND,
            Err(code) => return code,
        }
    }

    let mut state = service_bits_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let masked_in = service_bits & interest;
    if emulated_key.is_empty() && transport_key.is_empty() {
        state.primary = (state.primary & !interest) | masked_in;
    } else {
        let key = (emulated_key, transport_key.to_ascii_uppercase());
        if !state.scoped.contains_key(&key) && state.scoped.len() >= MAX_SERVICE_BITS_SCOPES {
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        let cur = state.scoped.get(&key).copied().unwrap_or(0);
        let next = (cur & !interest) | masked_in;
        if next == 0 {
            state.scoped.remove(&key);
        } else {
            state.scoped.insert(key, next);
        }
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn I_NetServerSetServiceBits(
    server_name: LPCWSTR,
    transport_name: LPCWSTR,
    service_bits: DWORD,
    update_immediately: DWORD,
) -> DWORD {
    set_service_bits_impl(
        server_name,
        null(),
        transport_name,
        u32::MAX,
        service_bits,
        update_immediately,
    )
}

pub unsafe extern "win64" fn I_NetServerSetServiceBitsEx(
    server_name: LPCWSTR,
    emulated_server_name: LPCWSTR,
    transport_name: LPCWSTR,
    service_bits_of_interest: DWORD,
    service_bits: DWORD,
    update_immediately: DWORD,
) -> DWORD {
    set_service_bits_impl(
        server_name,
        emulated_server_name,
        transport_name,
        service_bits_of_interest,
        service_bits,
        update_immediately,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        CreateServiceW, DeleteService, RegisterServiceCtrlHandlerW, SetServiceStatus,
        StartServiceCtrlDispatcherW, SERVICE_TABLE_ENTRYW,
    };
    use crate::kernel32::file::{CreateMailslotW, DeleteFileW, ReadFile};
    use crate::types::TRUE;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::time::Duration;

    #[test]
    fn error_log_write_read_seek_backward_backup_and_change_detection() {
        unsafe {
            assert_eq!(NetErrorLogClear(null(), null(), null()), NERR_SUCCESS);
            let remote = to_wide_z(r"\\remote.invalid");
            assert_eq!(
                NetErrorLogClear(remote.as_ptr(), null(), null()),
                NERR_INVALID_COMPUTER
            );

            let comp1 = to_wide_z("LanmanServer");
            let comp2 = to_wide_z("Netlogon");
            let mut msgs1: Vec<u8> = Vec::new();
            for s in ["Alpha", "Beta"] {
                for u in s.encode_utf16().chain([0u16]) {
                    msgs1.extend_from_slice(&u.to_le_bytes());
                }
            }
            let raw1 = [0x11u8, 0x22, 0x33, 0x44, 0x55];

            // Negative checks
            assert_eq!(
                NetErrorLogWrite(
                    raw1.as_ptr(),
                    3100,
                    comp1.as_ptr(),
                    null(),
                    0,
                    null(),
                    0,
                    null()
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetErrorLogWrite(null(), 3100, null(), null(), 0, null(), 0, null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetErrorLogWrite(null(), 3100, comp1.as_ptr(), null(), 4, null(), 0, null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetErrorLogWrite(null(), 3100, comp1.as_ptr(), null(), 0, null(), 1, null()),
                ERROR_INVALID_PARAMETER
            );

            // Odd-aligned msgbuf & binary buffer with sentinels
            let mut odd_msg = vec![0x5Au8; msgs1.len() + 2];
            odd_msg[1..1 + msgs1.len()].copy_from_slice(&msgs1);
            assert_eq!(
                NetErrorLogWrite(
                    null(),
                    3101,
                    comp1.as_ptr(),
                    raw1.as_ptr(),
                    raw1.len() as DWORD,
                    odd_msg.as_ptr().add(1),
                    2,
                    null()
                ),
                NERR_SUCCESS
            );
            assert_eq!((odd_msg[0], odd_msg[odd_msg.len() - 1]), (0x5A, 0x5A));
            assert_eq!(
                NetErrorLogWrite(null(), 3102, comp2.as_ptr(), null(), 0, null(), 0, null()),
                NERR_SUCCESS
            );

            // Unaligned HLOG output with guard bytes
            let mut odd_hlog = [0xA5u8; size_of::<HLog>() + 2];
            let hlog_ptr = odd_hlog.as_mut_ptr().add(1).cast::<HLog>();
            hlog_ptr.write_unaligned(HLog {
                time: 0,
                last_flags: 0,
                offset: u32::MAX,
                rec_offset: u32::MAX,
            });
            let mut buf: *mut u8 = std::ptr::dangling_mut();
            let mut read_len: DWORD = 99;
            let mut total_len: DWORD = 99;

            // Too-small prefmaxlen -> NERR_BUF_TOO_SMALL without advancing HLOG
            assert_eq!(
                NetErrorLogRead(
                    null(),
                    null_mut(),
                    hlog_ptr,
                    0,
                    null_mut(),
                    0,
                    LOGFLAGS_FORWARD,
                    &mut buf,
                    16,
                    &mut read_len,
                    &mut total_len
                ),
                NERR_BUF_TOO_SMALL
            );
            assert!(buf.is_null() && read_len == 0 && total_len > 16);

            // Read first record with exact prefmaxlen -> ERROR_MORE_DATA
            let rec0_len = {
                let s = error_log_store().lock().unwrap();
                s.records[0].packed_size().unwrap() as DWORD
            };
            assert_eq!(
                NetErrorLogRead(
                    null(),
                    null_mut(),
                    hlog_ptr,
                    0,
                    null_mut(),
                    0,
                    LOGFLAGS_FORWARD,
                    &mut buf,
                    rec0_len,
                    &mut read_len,
                    &mut total_len
                ),
                ERROR_MORE_DATA
            );
            assert!(!buf.is_null() && read_len == rec0_len && total_len > rec0_len);
            let r0 = buf.cast::<ErrorLog>().read_unaligned();
            assert_eq!(r0.el_error, 3101);
            assert_eq!(r0.el_nstrings, 2);
            assert_eq!(r0.el_data_size, 5);
            assert_eq!(read_wide_z(r0.el_name, 64), "LanmanServer");
            assert_eq!(read_wide_z(r0.el_text, 64), "Alpha");
            assert_eq!(
                std::slice::from_raw_parts(r0.el_data, r0.el_data_size as usize),
                &raw1
            );
            assert_eq!(
                buf.add(r0.el_len as usize - 4)
                    .cast::<DWORD>()
                    .read_unaligned(),
                r0.el_len
            );
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            // Clear log with backup file in an isolated mounted temp dir, then verify
            // stale HLOG returns NERR_LOG_FILE_CHANGED
            let root = std::env::temp_dir().join(format!(
                "legacy-errlog-bak-{}-{}",
                std::process::id(),
                crate::types::now_filetime()
            ));
            std::fs::create_dir(&root).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\LegacyErrLog", &root);
            let backup_w = to_wide_z(r"Q:\LegacyErrLog\errlog_bak.bin");
            assert_eq!(
                NetErrorLogClear(null(), backup_w.as_ptr(), null()),
                NERR_SUCCESS
            );
            assert!(
                std::fs::metadata(root.join("errlog_bak.bin"))
                    .unwrap()
                    .len()
                    > 12
            );
            // Second clear to same backup path must fail with ERROR_FILE_EXISTS
            assert_eq!(
                NetErrorLogClear(null(), backup_w.as_ptr(), null()),
                ERROR_FILE_EXISTS
            );
            let _ = DeleteFileW(backup_w.as_ptr());
            let _ = std::fs::remove_dir(&root);

            assert_eq!(
                NetErrorLogRead(
                    null(),
                    null_mut(),
                    hlog_ptr,
                    0,
                    null_mut(),
                    0,
                    LOGFLAGS_FORWARD,
                    &mut buf,
                    MAX_PREFERRED_LENGTH,
                    &mut read_len,
                    &mut total_len
                ),
                NERR_LOG_FILE_CHANGED
            );
            assert_eq!((odd_hlog[0], odd_hlog[odd_hlog.len() - 1]), (0xA5, 0xA5));
        }
    }

    #[test]
    fn audit_log_write_backward_read_seek_and_clear() {
        unsafe {
            assert_eq!(NetAuditClear(null(), null(), null()), NERR_SUCCESS);
            let bad_svc = to_wide_z("Server");
            assert_eq!(
                NetAuditWrite(1, null(), 0, bad_svc.as_ptr(), null()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetAuditWrite(1, null(), 4, null(), null()),
                ERROR_INVALID_PARAMETER
            );

            let p1 = [1u8, 2, 3];
            let p2 = [9u8, 8, 7, 6, 5];
            assert_eq!(
                NetAuditWrite(10, p1.as_ptr(), 3, null(), null()),
                NERR_SUCCESS
            );
            assert_eq!(
                NetAuditWrite(20, p2.as_ptr(), 5, null(), null()),
                NERR_SUCCESS
            );

            let mut hlog = HLog {
                time: 0,
                last_flags: 0,
                offset: u32::MAX,
                rec_offset: u32::MAX,
            };
            let mut buf: *mut u8 = null_mut();
            let mut read_len: DWORD = 0;
            let mut total_avail: DWORD = 0;

            // Invalid seek
            assert_eq!(
                NetAuditRead(
                    null(),
                    null(),
                    &mut hlog,
                    99,
                    null_mut(),
                    0,
                    LOGFLAGS_SEEK,
                    &mut buf,
                    MAX_PREFERRED_LENGTH,
                    &mut read_len,
                    &mut total_avail
                ),
                NERR_INVALID_LOG_SEEK
            );

            // Backward read returns newest record (type 20) first, then oldest (type 10)
            assert_eq!(
                NetAuditRead(
                    null(),
                    null(),
                    &mut hlog,
                    0,
                    null_mut(),
                    0,
                    LOGFLAGS_BACKWARD,
                    &mut buf,
                    MAX_PREFERRED_LENGTH,
                    &mut read_len,
                    &mut total_avail
                ),
                NERR_SUCCESS
            );
            assert!(!buf.is_null() && read_len == total_avail);
            let first = buf.cast::<AuditEntry>().read_unaligned();
            assert_eq!(first.ae_type, 20);
            assert_eq!(first.ae_data_offset, 24);
            assert_eq!(first.ae_data_size, 5);
            assert_eq!(
                std::slice::from_raw_parts(buf.add(first.ae_data_offset as usize), 5),
                &p2
            );
            let second = buf
                .add(first.ae_len as usize)
                .cast::<AuditEntry>()
                .read_unaligned();
            assert_eq!(second.ae_type, 10);
            assert_eq!(second.ae_data_size, 3);
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            assert_eq!(NetAuditClear(null(), null(), null()), NERR_SUCCESS);
        }
    }

    #[test]
    fn alert_raise_and_raise_ex_deliver_to_alerter_mailslot_and_fail_when_absent() {
        unsafe {
            let ev_admin = to_wide_z("ADMIN");
            let svc_name = to_wide_z("ZeroNetTestSvc");
            let info = AdminOtherInfo {
                alrtad_errcode: 42,
                alrtad_numstrings: 1,
            };

            // Parameter validation
            assert_eq!(
                NetAlertRaise(null(), (&raw const info).cast(), 208),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetAlertRaise(ev_admin.as_ptr(), (&raw const info).cast(), 100),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetAlertRaiseEx(
                    ev_admin.as_ptr(),
                    (&raw const info).cast(),
                    4,
                    svc_name.as_ptr()
                ),
                ERROR_INVALID_PARAMETER
            );

            // Absent \\.\MAILSLOT\Alerter -> ERROR_FILE_NOT_FOUND
            assert_eq!(
                NetAlertRaiseEx(
                    ev_admin.as_ptr(),
                    (&raw const info).cast(),
                    size_of::<AdminOtherInfo>() as DWORD,
                    svc_name.as_ptr()
                ),
                ERROR_FILE_NOT_FOUND
            );

            // Create local Alerter mailslot and verify both NetAlertRaise & NetAlertRaiseEx
            let slot_w = to_wide_z(ALERTER_MAILSLOT);
            let slot = CreateMailslotW(slot_w.as_ptr(), 4096, 1000, null_mut());
            assert!(slot != INVALID_HANDLE_VALUE && !slot.is_null());
            let _slot_guard = FileGuard(slot);

            assert_eq!(
                NetAlertRaiseEx(
                    ev_admin.as_ptr(),
                    (&raw const info).cast(),
                    size_of::<AdminOtherInfo>() as DWORD,
                    svc_name.as_ptr()
                ),
                NERR_SUCCESS
            );

            let mut rx = [0u8; 512];
            let mut got: u32 = 0;
            assert_eq!(
                ReadFile(
                    slot,
                    rx.as_mut_ptr().cast(),
                    rx.len() as u32,
                    &mut got,
                    null_mut()
                ),
                TRUE
            );
            assert_eq!(
                got as usize,
                size_of::<StdAlert>() + size_of::<AdminOtherInfo>()
            );
            let hdr = rx.as_ptr().cast::<StdAlert>().read_unaligned();
            assert_ne!(hdr.alrt_timestamp, 0);
            assert_eq!(read_wide_z(hdr.alrt_eventname.as_ptr(), EVLEN + 1), "ADMIN");
            assert_eq!(
                read_wide_z(hdr.alrt_servicename.as_ptr(), SNLEN + 1),
                "ZeroNetTestSvc"
            );
            let got_info = rx
                .as_ptr()
                .add(size_of::<StdAlert>())
                .cast::<AdminOtherInfo>()
                .read_unaligned();
            assert_eq!(got_info.alrtad_errcode, 42);
            assert_eq!(got_info.alrtad_numstrings, 1);

            // Unaligned NetAlertRaise input buffer with sentinels
            let mut odd_pkt = vec![0x33u8; size_of::<StdAlert>() + size_of::<AdminOtherInfo>() + 2];
            let mut std_hdr = StdAlert {
                alrt_timestamp: 1_700_000_000,
                alrt_eventname: [0; EVLEN + 1],
                alrt_servicename: [0; SNLEN + 1],
            };
            fill_wide_fixed(&mut std_hdr.alrt_servicename, "DirectSvc");
            odd_pkt
                .as_mut_ptr()
                .add(1)
                .cast::<StdAlert>()
                .write_unaligned(std_hdr);
            odd_pkt
                .as_mut_ptr()
                .add(1 + size_of::<StdAlert>())
                .cast::<AdminOtherInfo>()
                .write_unaligned(AdminOtherInfo {
                    alrtad_errcode: 99,
                    alrtad_numstrings: 0,
                });
            assert_eq!(
                NetAlertRaise(
                    ev_admin.as_ptr(),
                    odd_pkt.as_ptr().add(1),
                    (size_of::<StdAlert>() + size_of::<AdminOtherInfo>()) as DWORD
                ),
                NERR_SUCCESS
            );
            assert_eq!((odd_pkt[0], odd_pkt[odd_pkt.len() - 1]), (0x33, 0x33));
            assert_eq!(
                ReadFile(
                    slot,
                    rx.as_mut_ptr().cast(),
                    rx.len() as u32,
                    &mut got,
                    null_mut()
                ),
                TRUE
            );
            let hdr2 = rx.as_ptr().cast::<StdAlert>().read_unaligned();
            assert_eq!(hdr2.alrt_timestamp, 1_700_000_000);
            assert_eq!(
                read_wide_z(hdr2.alrt_eventname.as_ptr(), EVLEN + 1),
                "ADMIN"
            );
            assert_eq!(
                read_wide_z(hdr2.alrt_servicename.as_ptr(), SNLEN + 1),
                "DirectSvc"
            );
        }
    }

    #[test]
    fn message_buffer_send_requires_registered_alias_and_listener() {
        unsafe {
            let alias = to_wide_z("ZEROALIAS1");
            let missing = to_wide_z("NO_SUCH_MSG");
            let from = to_wide_z("SENDER1");
            let msg = to_wide_z("Hello guest");
            let msg_bytes: Vec<u8> = msg.iter().flat_map(|u| u.to_le_bytes()).collect();

            assert_eq!(
                NetMessageBufferSend(
                    to_wide_z(r"\\remote.invalid").as_ptr(),
                    alias.as_ptr(),
                    from.as_ptr(),
                    msg_bytes.as_ptr(),
                    msg_bytes.len() as DWORD
                ),
                NERR_INVALID_COMPUTER
            );
            assert_eq!(
                NetMessageBufferSend(
                    null(),
                    missing.as_ptr(),
                    from.as_ptr(),
                    msg_bytes.as_ptr(),
                    msg_bytes.len() as DWORD
                ),
                NERR_NAME_NOT_FOUND
            );
            assert_eq!(
                NetMessageBufferSend(null(), alias.as_ptr(), null(), null(), 4),
                ERROR_INVALID_PARAMETER
            );

            assert_eq!(NetMessageNameAdd(null(), alias.as_ptr()), NERR_SUCCESS);
            assert_eq!(
                NetMessageBufferSend(
                    null(),
                    alias.as_ptr(),
                    from.as_ptr(),
                    msg_bytes.as_ptr(),
                    msg_bytes.len() as DWORD
                ),
                ERROR_FILE_NOT_FOUND
            );
            assert_eq!(NetMessageNameDel(null(), alias.as_ptr()), NERR_SUCCESS);
        }
    }

    #[test]
    fn service_install_and_control_drive_real_guest_scm_service() {
        static STATUS_HANDLE_BITS: AtomicU32 = AtomicU32::new(0);
        static LAST_CTRL: AtomicU32 = AtomicU32::new(0);
        static GOT_ARG: AtomicBool = AtomicBool::new(false);
        static RUNNING_READY: AtomicBool = AtomicBool::new(false);
        static STOP_REQ: AtomicBool = AtomicBool::new(false);
        static STATUS_PTR: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

        unsafe extern "win64" fn ctrl_handler(ctrl: u32) {
            LAST_CTRL.store(ctrl, Ordering::Release);
            let h = STATUS_PTR.load(Ordering::Acquire) as HANDLE;
            if h.is_null() {
                return;
            }
            let next_state = match ctrl {
                SERVICE_CONTROL_PAUSE => SERVICE_PAUSED,
                SERVICE_CONTROL_CONTINUE => SERVICE_RUNNING,
                SERVICE_CONTROL_STOP => {
                    STOP_REQ.store(true, Ordering::Release);
                    SERVICE_STOPPED
                }
                _ => STATUS_HANDLE_BITS.load(Ordering::Acquire),
            };
            STATUS_HANDLE_BITS.store(next_state, Ordering::Release);
            let st = SERVICE_STATUS {
                dwServiceType: 0x20,
                dwCurrentState: next_state,
                dwControlsAccepted: if next_state == SERVICE_STOPPED {
                    0
                } else {
                    SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_PAUSE_CONTINUE
                },
                ..Default::default()
            };
            let _ = SetServiceStatus(h, &st);
        }

        unsafe extern "win64" fn svc_main(argc: u32, argv: *const LPCWSTR) {
            if argc == 2
                && !argv.is_null()
                && read_wide_z(argv.add(1).read_unaligned(), 64) == "arg-one"
            {
                GOT_ARG.store(true, Ordering::Release);
            }
            let name_w = to_wide_z("ZeroNetLegacySvc");
            let h =
                RegisterServiceCtrlHandlerW(name_w.as_ptr(), ctrl_handler as *const () as *const _);
            STATUS_PTR.store(h as usize, Ordering::Release);
            STATUS_HANDLE_BITS.store(SERVICE_RUNNING, Ordering::Release);
            let st = SERVICE_STATUS {
                dwServiceType: 0x20,
                dwCurrentState: SERVICE_RUNNING,
                dwControlsAccepted: SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_PAUSE_CONTINUE,
                ..Default::default()
            };
            let _ = SetServiceStatus(h, &st);
            RUNNING_READY.store(true, Ordering::Release);
            for _ in 0..300 {
                if STOP_REQ.load(Ordering::Acquire) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        unsafe {
            STATUS_HANDLE_BITS.store(0, Ordering::Release);
            LAST_CTRL.store(0, Ordering::Release);
            GOT_ARG.store(false, Ordering::Release);
            RUNNING_READY.store(false, Ordering::Release);
            STOP_REQ.store(false, Ordering::Release);
            STATUS_PTR.store(0, Ordering::Release);

            // Negative checks before creating service
            let remote = to_wide_z(r"\\remote.invalid");
            let missing = to_wide_z("NoSuchLegacySvc99");
            let mut neg_out: *mut u8 = std::ptr::dangling_mut();
            assert_eq!(
                NetServiceInstall(remote.as_ptr(), missing.as_ptr(), 0, null(), &mut neg_out),
                NERR_INVALID_COMPUTER
            );
            assert!(neg_out.is_null());
            assert_eq!(
                NetServiceInstall(null(), missing.as_ptr(), 0, null(), &mut neg_out),
                NERR_BAD_SERVICE_NAME
            );
            assert_eq!(
                NetServiceControl(
                    remote.as_ptr(),
                    missing.as_ptr(),
                    SERVICE_CTRL_INTERROGATE,
                    0,
                    &mut neg_out
                ),
                NERR_INVALID_COMPUTER
            );
            assert_eq!(
                NetServiceControl(null(), missing.as_ptr(), 99, 0, &mut neg_out),
                NERR_SERVICE_CTL_NOT_VALID
            );
            assert_eq!(
                NetServiceControl(
                    null(),
                    missing.as_ptr(),
                    SERVICE_CTRL_INTERROGATE,
                    0,
                    &mut neg_out
                ),
                NERR_SERVICE_NOT_INSTALLED
            );

            let main_va = svc_main as *const () as usize;
            let ctrl_va = ctrl_handler as *const () as usize;
            crate::register_native_va(main_va as u64, main_va);
            crate::register_native_va(ctrl_va as u64, ctrl_va);

            let scm = OpenSCManagerW(null(), null(), 0xF003F);
            assert!(!scm.is_null());
            let _scm_guard = ScmGuard(scm);

            let svc_name = to_wide_z("ZeroNetLegacySvc");
            let disp_name = to_wide_z("Zero Net Legacy Display");
            let bin_path = to_wide_z(r"C:\Local\zeronet.exe");
            let hsvc = CreateServiceW(
                scm,
                svc_name.as_ptr(),
                disp_name.as_ptr(),
                0xF01FF,
                0x20, // SERVICE_WIN32_SHARE_PROCESS
                3,    // SERVICE_DEMAND_START
                1,
                bin_path.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
            );
            assert!(!hsvc.is_null());

            let worker = std::thread::spawn(move || {
                let mut nm = to_wide_z("ZeroNetLegacySvc");
                let table = [
                    SERVICE_TABLE_ENTRYW {
                        lpServiceName: nm.as_mut_ptr(),
                        lpServiceProc: main_va,
                    },
                    SERVICE_TABLE_ENTRYW {
                        lpServiceName: null_mut(),
                        lpServiceProc: 0,
                    },
                ];
                StartServiceCtrlDispatcherW(table.as_ptr())
            });

            // Wait briefly for dispatcher registration
            let mut out: *mut u8 = null_mut();
            let arg1 = to_wide_z("arg-one");
            let args = [arg1.as_ptr()];
            let mut installed = false;
            for _ in 0..100 {
                let rc = NetServiceInstall(null(), svc_name.as_ptr(), 1, args.as_ptr(), &mut out);
                if rc == NERR_SUCCESS {
                    installed = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(installed && !out.is_null());
            let info = out.cast::<ServiceInfo2>().read_unaligned();
            assert_eq!(read_wide_z(info.svci2_name, 64), "ZeroNetLegacySvc");
            assert_eq!(
                read_wide_z(info.svci2_display_name, 64),
                "Zero Net Legacy Display"
            );
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            for _ in 0..200 {
                if RUNNING_READY.load(Ordering::Acquire) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(RUNNING_READY.load(Ordering::Acquire));
            assert!(GOT_ARG.load(Ordering::Acquire));

            // Already running -> NERR_SERVICE_INSTALLED
            assert_eq!(
                NetServiceInstall(null(), svc_name.as_ptr(), 0, null(), &mut out),
                NERR_SERVICE_INSTALLED
            );

            // Pause -> Continue -> Stop via NetServiceControl
            assert_eq!(
                NetServiceControl(null(), svc_name.as_ptr(), SERVICE_CTRL_PAUSE, 0, &mut out),
                NERR_SUCCESS
            );
            let paused = out.cast::<ServiceInfo2>().read_unaligned();
            assert_eq!(
                paused.svci2_status & 0x0F,
                LM_SERVICE_INSTALLED | LM20_SERVICE_PAUSED
            );
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            assert_eq!(
                NetServiceControl(
                    null(),
                    svc_name.as_ptr(),
                    SERVICE_CTRL_CONTINUE,
                    0,
                    &mut out
                ),
                NERR_SUCCESS
            );
            let resumed = out.cast::<ServiceInfo2>().read_unaligned();
            assert_eq!(
                resumed.svci2_status & 0x0F,
                LM_SERVICE_INSTALLED | LM20_SERVICE_ACTIVE
            );
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            assert_eq!(
                NetServiceControl(
                    null(),
                    svc_name.as_ptr(),
                    SERVICE_CTRL_UNINSTALL,
                    0,
                    &mut out
                ),
                NERR_SUCCESS
            );
            let stopped = out.cast::<ServiceInfo2>().read_unaligned();
            assert_eq!(stopped.svci2_status & 0x03, LM_SERVICE_UNINSTALLED);
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);
            assert_eq!(LAST_CTRL.load(Ordering::Acquire), SERVICE_CONTROL_STOP);

            assert_eq!(worker.join().unwrap(), TRUE);
            assert_eq!(
                NetServiceControl(
                    null(),
                    svc_name.as_ptr(),
                    SERVICE_CTRL_INTERROGATE,
                    0,
                    &mut out
                ),
                NERR_SERVICE_NOT_INSTALLED
            );
            assert_eq!(DeleteService(hsvc), TRUE);
            assert_eq!(CloseServiceHandle(hsvc), TRUE);
        }
    }

    #[test]
    fn server_service_bits_and_ex_validate_masks_transports_and_emulated_names() {
        unsafe {
            let remote = to_wide_z(r"\\remote.invalid");
            let missing_xport = to_wide_z(r"\Device\NetBT_Tcpip_{MISSING}");
            let missing_emu = to_wide_z("NOEMU99");

            assert_eq!(
                I_NetServerSetServiceBits(remote.as_ptr(), null(), 0x4, 1),
                NERR_INVALID_COMPUTER
            );
            assert_eq!(
                I_NetServerSetServiceBits(null(), null(), SV_TYPE_LOCAL_LIST_ONLY, 1),
                ERROR_INVALID_DATA
            );
            assert_eq!(
                I_NetServerSetServiceBits(null(), missing_xport.as_ptr(), 0x4, 1),
                NERR_NET_NAME_NOT_FOUND
            );
            assert_eq!(
                I_NetServerSetServiceBitsEx(null(), missing_emu.as_ptr(), null(), 0x4, 0x4, 1),
                NERR_NET_NAME_NOT_FOUND
            );

            // Set primary bits via I_NetServerSetServiceBits, mask via Ex, then clear
            assert_eq!(
                I_NetServerSetServiceBits(null(), null(), 0x24, 1),
                NERR_SUCCESS
            );
            assert_eq!(server_service_bits() & 0x24, 0x24);
            // Clear 0x04 while setting 0x200 via ServiceBitsOfInterest = 0x204
            assert_eq!(
                I_NetServerSetServiceBitsEx(null(), null(), null(), 0x204, 0x200, 0),
                NERR_SUCCESS
            );
            let cur = server_service_bits();
            assert_eq!(cur & 0x204, 0x200);
            assert_eq!(cur & 0x20, 0x20);
            // Clear primary bits back to 0
            assert_eq!(
                I_NetServerSetServiceBits(null(), null(), 0, 1),
                NERR_SUCCESS
            );
            assert_eq!(server_service_bits() & 0x224, 0);

            // Bind a real guest server transport + emulated server name and verify scoped bits
            let mut xport_name = to_wide_z(r"\Device\NetBT_Tcpip_{LEGACY-BITS-1}");
            let mut net_addr = to_wide_z("020000000901");
            let mut nb_addr = *b"PRIMARYBITS     ";
            let ti0 = ServerTransportInfo0 {
                svti0_numberofvcs: 0,
                svti0_transportname: xport_name.as_mut_ptr(),
                svti0_transportaddress: nb_addr.as_mut_ptr(),
                svti0_transportaddresslength: 16,
                svti0_networkaddress: net_addr.as_mut_ptr(),
            };
            assert_eq!(
                NetServerTransportAdd(null(), 0, (&raw const ti0).cast()),
                NERR_SUCCESS
            );
            let emu_name = to_wide_z("EMUBITS1");
            assert_eq!(
                NetServerComputerNameAdd(null(), null(), emu_name.as_ptr()),
                NERR_SUCCESS
            );
            assert_eq!(
                I_NetServerSetServiceBits(null(), xport_name.as_ptr(), 0x400, 1),
                NERR_SUCCESS
            );
            assert_eq!(server_service_bits() & 0x400, 0x400);
            assert_eq!(
                I_NetServerSetServiceBitsEx(
                    null(),
                    emu_name.as_ptr(),
                    xport_name.as_ptr(),
                    0x800,
                    0x800,
                    1
                ),
                NERR_SUCCESS
            );
            // Clear scoped bits & remove test transport/emulated name
            assert_eq!(
                I_NetServerSetServiceBits(null(), xport_name.as_ptr(), 0, 1),
                NERR_SUCCESS
            );
            assert_eq!(
                I_NetServerSetServiceBitsEx(
                    null(),
                    emu_name.as_ptr(),
                    xport_name.as_ptr(),
                    0x800,
                    0,
                    1
                ),
                NERR_SUCCESS
            );
            assert_eq!(
                NetServerComputerNameDel(null(), emu_name.as_ptr()),
                NERR_SUCCESS
            );
            assert_eq!(
                NetServerTransportDel(null(), 0, (&raw const ti0).cast()),
                NERR_SUCCESS
            );
        }
    }
}
