//! Retail Windows x64 `wevtapi.dll` guest-local configuration assertion/retraction
//! and asynchronous event-reporting exports backed by the guest event store,
//! guest `WINEVT` registry configuration, and process-local ETW.
//!
//! # Static factual ABI evidence
//! Verified via read-only `xcrun llvm-objdump -p`, `-d --no-show-raw-insn --print-imm-hex`,
//! NDR stub inspection, and Microsoft Open Specifications `[MS-EVEN6]` against:
//! - Retail x64 `wevtapi.dll`
//!   (SHA-256 `0402119eb900ad1cbbf669b50de73962aa5229023c6ac8ed96f9511ca49ced7f`, 46 exports)
//! - Retail x64 `ntdll.dll` (`EvtIntReportEventAndSourceAsync` / `EvtIntReportAuthzEventAndSourceAsync`)
//! - Retail x64 `cryptnet.dll` caller (`EtwEventRegister` -> `EvtIntReportEventAndSourceAsync` -> `EtwEventUnregister`)
//!
//! Implemented exports:
//! - `EvtIntAssertConfig` (`wevtapi.dll` ordinal `#20`, RVA `0x18e0`, `[MS-EVEN6]` §2.2.10,
//!   §3.1.4.29 Opnum 15, §3.2.7, Appendix B `<59>`/`<70>`):
//!   `BOOL WINAPI EvtIntAssertConfig(EVT_HANDLE Session, LPCWSTR Path, DWORD Flags)`.
//!   Rejects `Flags & ~1 != 0` (`testl $0xfffffffe, %ebx` at `0x1800018fd`) with
//!   `ERROR_INVALID_PARAMETER`; validates `Session` (`NULL` local or valid `EvtOpenSession`
//!   handle) and `[in, range(1, 512), string]` `Path`; `Flags == 0` (`EvtRpcChannelPath`)
//!   loads/asserts channel settings from guest `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\WINEVT\Channels\<Path>`
//!   into the active `wevtapi` channel table; `Flags == 1` (`EvtRpcPublisherName`) locates
//!   the publisher under `WINEVT\Publishers`, verifies any configured `ResourceFileName`
//!   can be opened in the guest VFS (`<70>`), registers publisher metadata, and asserts
//!   channels owned by that publisher. Calls `SetLastError(err)` on every exit (`0x18000196a`)
//!   and returns `BOOL`.
//! - `EvtIntRetractConfig` (`wevtapi.dll` ordinal `#27`, RVA `0x19a0`, `[MS-EVEN6]` §2.2.10,
//!   §3.1.4.30 Opnum 16, Appendix B `<60>`/`<61>`):
//!   `BOOL WINAPI EvtIntRetractConfig(EVT_HANDLE Session, LPCWSTR Path, DWORD Flags)`.
//!   Same validation (`Flags` in `{0, 1}`, valid `Session`, syntactic `Path` length `1..=512`);
//!   retracts the channel (`Flags == 0`) or publisher and its owned channels (`Flags == 1`)
//!   from active guest `wevtapi` tables. Succeeds idempotently for syntactically valid but
//!   nonexistent names (`<60>`). Calls `SetLastError(err)` (`0x180001a2a`) and returns `BOOL`.
//! - `EvtIntReportEventAndSourceAsync` (`wevtapi.dll` ordinal `#26`, forwarded to
//!   `ntdll.dll` ordinal `#100`, RVA `0xfb650`, worker `0xfb6c0`):
//!   `BOOL WINAPI EvtIntReportEventAndSourceAsync(REGHANDLE ThreadContext, LPCWSTR SourceName,
//!   WORD EventType, WORD EventCategory, DWORD EventID, PSID UserSid, WORD NumStrings,
//!   DWORD DataSize, const LPCWSTR *Strings, LPCVOID RawData)`.
//!   Validates `DataSize != 0 => RawData != NULL`, `NumStrings != 0 => Strings != NULL`,
//!   `SourceName != NULL`, and `UserSid != NULL => RtlValidSid(UserSid)`; maps `EventType`
//!   (`0/1/2/4/8/16`) to ETW `EVENT_DESCRIPTOR` `(Level, Task = EventCategory, Keyword)`
//!   (`0x1800fb798..0x1800fb804`); encodes the exact retail `EVENT_DATA_DESCRIPTOR` payload
//!   (`TimeGenerated`, `EventID`, `SourceLen`, `SourceName`, `SidLen`, `[Sid]`, `NumStrings`,
//!   `[Strings...]`, `DataSize`, `[RawData]`); delivers via process-local `EventWriteTransfer`
//!   (requiring a valid registered ETW `REGHANDLE`) and appends an `EvtRecord` into the
//!   matching asserted channel or `"Application"`. Calls `SetLastError(err)` (`0x1800fba49`)
//!   and returns `BOOL`.
//!
//! # Withheld candidates
//! - `EvtIntReportAuthzEventAndSourceAsync` requires `EtwWriteUMSecurityEvent`
//!   and a privileged audit producer. An ordinary ETW handle cannot write
//!   to the Security channel.
//! - `EvtSetObjectArrayProperty` (`wevtapi.dll` ordinal `#2`, RVA `0x2bb60`): retail Windows
//!   unconditionally clears extended status, calls `SetLastError(ERROR_CALL_NOT_IMPLEMENTED)`
//!   (`0x78`), and returns `FALSE` without reading any arguments. Withheld because it is
//!   failure-only on Windows with no producer/consumer contract.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering;
use std::sync::{Mutex, OnceLock};

use super::{
    deterministic_publisher_guid, evt_state, validate_session, ChannelConfig, EvtRecord,
    NEXT_RECORD_ID,
};
use crate::advapi32::{
    registry_key_info, EventWriteTransfer, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW,
    RegQueryValueExW,
};
use crate::kernel32::file::{CreateFileW, GetFileType};
use crate::kernel32::memory;
use crate::kernel32::process::ExpandEnvironmentStringsW;
use crate::kernel32::threads::CloseHandle;
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::err::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_DATA,
    ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NOACCESS, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS,
};
use crate::types::{now_filetime, BOOL, FALSE, HANDLE, INVALID_HANDLE_VALUE, LPCWSTR, TRUE};

// ---------------------------------------------------------------------------
// Constants ([MS-EVEN6] & retail ntdll/wevtapi)
// ---------------------------------------------------------------------------

const EVT_RPC_CHANNEL_PATH: u32 = 0;
const EVT_RPC_PUBLISHER_NAME: u32 = 1;

const MAX_RPC_CHANNEL_NAME_LENGTH: usize = 512;
const MAX_CHANNELS: usize = 4096;
const MAX_ASSERTED_PUBLISHERS: usize = 1024;
const MAX_CHANNEL_EVENTS: usize = 4096;
const MAX_REG_ENUM_KEYS: usize = 2048;
const MAX_CHANNEL_PATH_SEGMENTS: usize = 16;
const MAX_REG_STR_BYTES: u32 = 65_536;
const MAX_SOURCE_CHARS: usize = 512;
const MAX_REPORT_STRING_CHARS: usize = 31_839;
const MAX_ETW_DESCRIPTORS: usize = 128;
const MAX_ETW_PAYLOAD: usize = (u16::MAX as usize) - 80;
const SID_MAX_SUB_AUTHORITIES: u8 = 15;

const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_ARITHMETIC_OVERFLOW: u32 = 534;

const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;
const REG_QWORD: u32 = 11;

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_READ_WRITE: u32 = 0x0000_0003;
const OPEN_EXISTING: u32 = 3;
const FILE_TYPE_DISK: u32 = 1;

const WINEVT_CHANNELS_KEY: &str =
    "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\WINEVT\\Channels";
const WINEVT_PUBLISHERS_KEY: &str =
    "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\WINEVT\\Publishers";

// Classic EVENTLOG_*_TYPE values (winnt.h)
const EVENTLOG_SUCCESS: u16 = 0x0000;
const EVENTLOG_ERROR_TYPE: u16 = 0x0001;
const EVENTLOG_WARNING_TYPE: u16 = 0x0002;
const EVENTLOG_INFORMATION_TYPE: u16 = 0x0004;
const EVENTLOG_AUDIT_SUCCESS: u16 = 0x0008;
const EVENTLOG_AUDIT_FAILURE: u16 = 0x0010;

// ETW keyword flags verified in retail ntdll.dll (0x1800fb798..0x1800fbaf1)
const WINEVENT_KEYWORD_CLASSIC: u64 = 0x8000_0000_0000_0000;
const WINEVENT_KEYWORD_AUDIT_FAILURE: u64 = 0x0010_0000_0000_0000;
const WINEVENT_KEYWORD_AUDIT_SUCCESS: u64 = 0x0020_0000_0000_0000;

// ---------------------------------------------------------------------------
// Private bounded publisher metadata table
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct AssertedPublisher {
    name: String,
    guid: [u8; 16],
    guid_text: Option<String>,
    resource_file: Option<String>,
    message_file: Option<String>,
    parameter_file: Option<String>,
}

fn asserted_publishers() -> &'static Mutex<HashMap<String, AssertedPublisher>> {
    static PUBLISHERS: OnceLock<Mutex<HashMap<String, AssertedPublisher>>> = OnceLock::new();
    PUBLISHERS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn publisher_names() -> Vec<String> {
    let mut names: Vec<_> = asserted_publishers().lock().unwrap_or_else(|e| e.into_inner())
        .values().map(|p| p.name.clone()).collect();
    names.sort();
    names
}

pub(super) fn asserted_publisher_paths(
    pub_id: &str,
) -> Option<(Option<String>, Option<String>, Option<String>)> {
    let key = pub_id.to_ascii_lowercase();
    let table = asserted_publishers()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    table.get(&key).map(|p| {
        (
            p.resource_file.clone(),
            p.parameter_file.clone(),
            p.message_file.clone(),
        )
    })
}

pub(super) fn asserted_publisher_guid(pub_id: &str) -> Option<[u8; 16]> {
    let key = pub_id.to_ascii_lowercase();
    let table = asserted_publishers()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    table.get(&key).map(|p| p.guid)
}

// ---------------------------------------------------------------------------
// RAII guards & checked guest memory helpers
// ---------------------------------------------------------------------------

struct RegKeyGuard(HANDLE);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                RegCloseKey(self.0);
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

#[repr(C)]
#[derive(Clone, Copy)]
struct EventDescriptor {
    id: u16,
    version: u8,
    channel: u8,
    level: u8,
    opcode: u8,
    task: u16,
    keyword: u64,
}
const _: () = assert!(std::mem::size_of::<EventDescriptor>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
struct EventDataDescriptor {
    ptr: u64,
    size: u32,
    reserved: u32,
}
const _: () = assert!(std::mem::size_of::<EventDataDescriptor>() == 16);

fn read_guest_wide_units(ptr: LPCWSTR, max_units: usize) -> Result<Vec<u16>, u32> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let raw = match memory::read_terminated_bytes::<2>(ptr as usize, max_units + 1) {
        Ok(bytes) => bytes,
        Err(ERROR_INSUFFICIENT_BUFFER) => return Err(ERROR_INVALID_PARAMETER),
        Err(e) => return Err(e),
    };
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    if units.len() > max_units {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(units)
}

fn read_config_path(ptr: LPCWSTR) -> Result<String, u32> {
    let units = read_guest_wide_units(ptr, MAX_RPC_CHANNEL_NAME_LENGTH)?;
    if units.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let s = String::from_utf16(&units).map_err(|_| ERROR_INVALID_PARAMETER)?;
    if s.trim().is_empty()
        || s.contains('\\')
        || s.contains("..")
        || s.starts_with('/')
        || s.ends_with('/')
        || s.contains("//")
        || s.chars().any(|c| (c as u32) < 0x20)
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(s)
}

unsafe fn read_guest_sid(ptr: *const c_void) -> Result<Vec<u8>, u32> {
    if ptr.is_null() {
        return Ok(Vec::new());
    }
    let mut header = [0u8; 8];
    memory::read_guest_io_bytes(ptr.cast(), &mut header).map_err(|_| ERROR_NOACCESS)?;
    let revision = header[0];
    let sub_auth_count = header[1];
    // Retail ntdll!RtlValidSid contract (verified at 0x1800fb814..0x1800fb82e).
    if revision != 1 || sub_auth_count > SID_MAX_SUB_AUTHORITIES {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let total_len = 8usize + 4usize * (sub_auth_count as usize);
    let mut bytes = vec![0u8; total_len];
    memory::read_guest_io_bytes(ptr.cast(), &mut bytes).map_err(|_| ERROR_NOACCESS)?;
    Ok(bytes)
}

unsafe fn read_guest_string_array(
    count: u16,
    strings_ptr: *const LPCWSTR,
) -> Result<Vec<Vec<u16>>, u32> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if strings_ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let n = count as usize;
    let mut ptr_bytes = vec![0u8; n * 8];
    memory::read_guest_io_bytes(strings_ptr.cast(), &mut ptr_bytes).map_err(|_| ERROR_NOACCESS)?;
    let mut out = Vec::with_capacity(n);
    for chunk in ptr_bytes.chunks_exact(8) {
        let addr = u64::from_le_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]);
        if addr == 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mut units = read_guest_wide_units(addr as LPCWSTR, MAX_REPORT_STRING_CHARS)?;
        units.push(0);
        out.push(units);
    }
    Ok(out)
}

unsafe fn read_guest_raw_data(size: u32, ptr: *const c_void) -> Result<Vec<u8>, u32> {
    if size == 0 {
        return Ok(Vec::new());
    }
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let len = size as usize;
    if len > MAX_ETW_PAYLOAD {
        return Err(ERROR_ARITHMETIC_OVERFLOW);
    }
    let mut out = vec![0u8; len];
    memory::read_guest_io_bytes(ptr.cast(), &mut out).map_err(|_| ERROR_NOACCESS)?;
    Ok(out)
}

fn parse_guid_braced(s: &str) -> Option<[u8; 16]> {
    let inner = s.trim().strip_prefix('{')?.strip_suffix('}')?;
    let parts: Vec<&str> = inner.split('-').collect();
    if parts.len() != 5
        || parts[0].len() != 8
        || parts[1].len() != 4
        || parts[2].len() != 4
        || parts[3].len() != 4
        || parts[4].len() != 12
    {
        return None;
    }
    let d1 = u32::from_str_radix(parts[0], 16).ok()?;
    let d2 = u16::from_str_radix(parts[1], 16).ok()?;
    let d3 = u16::from_str_radix(parts[2], 16).ok()?;
    let d4_hi = u16::from_str_radix(parts[3], 16).ok()?;
    let d4_lo = u64::from_str_radix(parts[4], 16).ok()?;
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&d1.to_le_bytes());
    out[4..6].copy_from_slice(&d2.to_le_bytes());
    out[6..8].copy_from_slice(&d3.to_le_bytes());
    out[8..10].copy_from_slice(&d4_hi.to_be_bytes());
    out[10..16].copy_from_slice(&d4_lo.to_be_bytes()[2..8]);
    Some(out)
}

fn is_valid_guest_windows_path(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.contains('\0') {
        return false;
    }
    // Reject parent-traversal segments.
    for seg in trimmed.split(['\\', '/']) {
        if seg == ".." {
            return false;
        }
    }
    true
}

// ---------------------------------------------------------------------------
// Guest registry helpers (HKLM\...\WINEVT)
// ---------------------------------------------------------------------------

unsafe fn open_subkey(parent: HANDLE, subkey: &str) -> Option<RegKeyGuard> {
    let sub_w = to_wide_z(subkey);
    let mut h: HANDLE = null_mut();
    let rc = RegOpenKeyExW(parent, sub_w.as_ptr(), 0, KEY_READ, &mut h);
    if rc == ERROR_SUCCESS && !h.is_null() {
        Some(RegKeyGuard(h))
    } else {
        None
    }
}

unsafe fn open_hklm_subkey(subkey: &str) -> Option<RegKeyGuard> {
    open_subkey(HKLM, subkey)
}

/// Recover the exact registry-preserved spelling of `sub_key` relative to
/// `root_key`, restoring `'/'` separators for channel paths that `advapi32`
/// stored across nested subkey segments.
fn canonical_registry_subpath(root_key: HANDLE, sub_key: HANDLE) -> Option<String> {
    let root_info = registry_key_info(root_key, None, 0).ok()?;
    let key_info = registry_key_info(sub_key, None, 0).ok()?;
    let rel = key_info.path.strip_prefix(&root_info.path)?;
    let rel = rel.strip_prefix('\\')?;
    if rel.is_empty() {
        return None;
    }
    Some(rel.replace('\\', "/"))
}

unsafe fn query_reg_string_opt(
    key: HANDLE,
    value_name: Option<&str>,
) -> Result<Option<(String, u32)>, u32> {
    let name_w = value_name.map(to_wide_z);
    let name_ptr = name_w.as_ref().map_or(null(), |w| w.as_ptr());
    let mut ty = 0u32;
    let mut byte_len = 0u32;
    let rc = RegQueryValueExW(key, name_ptr, null_mut(), &mut ty, null_mut(), &mut byte_len);
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != ERROR_SUCCESS && rc != ERROR_MORE_DATA {
        return Err(ERROR_INVALID_DATA);
    }
    if (ty != REG_SZ && ty != REG_EXPAND_SZ)
        || byte_len == 0
        || byte_len > MAX_REG_STR_BYTES
        || byte_len % 2 != 0
    {
        return Err(ERROR_INVALID_DATA);
    }
    let mut buf = vec![0u8; byte_len as usize];
    let mut actual_len = byte_len;
    let rc = RegQueryValueExW(
        key,
        name_ptr,
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut actual_len,
    );
    if rc != ERROR_SUCCESS || actual_len as usize > buf.len() || actual_len % 2 != 0 {
        return Err(ERROR_INVALID_DATA);
    }
    let mut units: Vec<u16> = buf[..actual_len as usize]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    while units.last() == Some(&0) {
        units.pop();
    }
    let text = String::from_utf16(&units).map_err(|_| ERROR_INVALID_DATA)?;
    Ok(Some((text, ty)))
}

unsafe fn query_reg_u32_opt(key: HANDLE, value_name: &str) -> Result<Option<u32>, u32> {
    let name_w = to_wide_z(value_name);
    let mut ty = 0u32;
    let mut buf = [0u8; 4];
    let mut len = 4u32;
    let rc = RegQueryValueExW(
        key,
        name_w.as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut len,
    );
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != ERROR_SUCCESS || ty != REG_DWORD || len != 4 {
        return Err(ERROR_INVALID_DATA);
    }
    Ok(Some(u32::from_le_bytes(buf)))
}

unsafe fn query_reg_u64_opt(key: HANDLE, value_name: &str) -> Result<Option<u64>, u32> {
    let name_w = to_wide_z(value_name);
    let mut ty = 0u32;
    let mut buf = [0u8; 8];
    let mut len = 8u32;
    let rc = RegQueryValueExW(
        key,
        name_w.as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut len,
    );
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != ERROR_SUCCESS {
        return Err(ERROR_INVALID_DATA);
    }
    match (ty, len) {
        (REG_QWORD, 8) => Ok(Some(u64::from_le_bytes(buf))),
        (REG_DWORD, 4) => Ok(Some(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as u64)),
        _ => Err(ERROR_INVALID_DATA),
    }
}

unsafe fn expand_env_if_needed(text: String, reg_type: u32) -> Result<String, u32> {
    if reg_type != REG_EXPAND_SZ || !text.contains('%') {
        return Ok(text);
    }
    let src_w = to_wide_z(&text);
    let needed = ExpandEnvironmentStringsW(src_w.as_ptr(), null_mut(), 0);
    if needed == 0 || needed > 32_767 {
        return Err(ERROR_INVALID_DATA);
    }
    let mut out = vec![0u16; needed as usize];
    let written = ExpandEnvironmentStringsW(src_w.as_ptr(), out.as_mut_ptr(), needed);
    if written == 0 || written > needed {
        return Err(ERROR_INVALID_DATA);
    }
    while out.last() == Some(&0) {
        out.pop();
    }
    String::from_utf16(&out).map_err(|_| ERROR_INVALID_DATA)
}

unsafe fn enum_subkeys(parent: HANDLE) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = vec![0u16; MAX_RPC_CHANNEL_NAME_LENGTH + 2];
    for idx in 0..(MAX_REG_ENUM_KEYS as u32) {
        let mut cch = (buf.len() - 1) as u32;
        let rc = RegEnumKeyExW(
            parent,
            idx,
            buf.as_mut_ptr(),
            &mut cch,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc != ERROR_SUCCESS {
            continue;
        }
        let len = (cch as usize).min(buf.len());
        if let Ok(name) = String::from_utf16(&buf[..len]) {
            if !name.is_empty() {
                out.push(name);
            }
        }
    }
    out
}

unsafe fn resolve_publisher_name_from_guid(guid_str: &str) -> Option<String> {
    let sub = format!("{WINEVT_PUBLISHERS_KEY}\\{guid_str}");
    let key = open_hklm_subkey(&sub)?;
    match query_reg_string_opt(key.0, None) {
        Ok(Some((name, _))) if !name.trim().is_empty() => Some(name),
        _ => None,
    }
}

unsafe fn load_channel_from_open_key(
    key: HANDLE,
    mut cfg: ChannelConfig,
) -> Result<ChannelConfig, u32> {
    if let Some(enabled) = query_reg_u32_opt(key, "Enabled")? {
        cfg.enabled = enabled != 0;
    }
    if let Some(iso) = query_reg_u32_opt(key, "Isolation")? {
        if iso > 2 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        cfg.isolation = iso;
    }
    if let Some(ch_type) = query_reg_u32_opt(key, "Type")? {
        // [MS-EVEN6] §3.1.4.22: 0=Admin, 1=Operational, 2=Analytic, 3=Debug.
        if ch_type > 3 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        cfg.channel_type = ch_type;
    }
    if let Some((owner, _)) = query_reg_string_opt(key, Some("OwningPublisher"))? {
        if !owner.trim().is_empty() {
            cfg.owning_publisher = if owner.starts_with('{') && owner.ends_with('}') {
                resolve_publisher_name_from_guid(&owner).unwrap_or(owner)
            } else {
                owner
            };
        }
    }
    if let Some((sddl, _)) = query_reg_string_opt(key, Some("ChannelAccess"))? {
        if !sddl.is_empty() {
            cfg.access_sddl = sddl;
        }
    }
    if let Some(ret) = query_reg_u32_opt(key, "Retention")? {
        cfg.retention = ret != 0;
    }
    if let Some(ab) = query_reg_u32_opt(key, "AutoBackup")? {
        cfg.auto_backup = ab != 0;
    }
    if let Some(max_sz) = query_reg_u64_opt(key, "MaxSize")? {
        cfg.max_size = max_sz;
    }
    if let Some((path, ty)) = query_reg_string_opt(key, Some("FileName"))? {
        let expanded = expand_env_if_needed(path, ty)?;
        if !expanded.is_empty() {
            if !is_valid_guest_windows_path(&expanded) {
                return Err(ERROR_INVALID_PARAMETER);
            }
            cfg.log_file_path = expanded;
        }
    }
    if let Some(level) = query_reg_u32_opt(key, "Level")? {
        cfg.level = level;
    }
    if let Some(kw) = query_reg_u64_opt(key, "Keywords")? {
        cfg.keywords = kw;
    }
    if let Some((guid_s, _)) = query_reg_string_opt(key, Some("ControlGuid"))? {
        if let Some(g) = parse_guid_braced(&guid_s) {
            cfg.control_guid = g;
        }
    }
    if let Some(v) = query_reg_u32_opt(key, "BufferSize")? {
        cfg.buffer_size = v;
    }
    if let Some(v) = query_reg_u32_opt(key, "MinBuffers")? {
        cfg.min_buffers = v;
    }
    if let Some(v) = query_reg_u32_opt(key, "MaxBuffers")? {
        cfg.max_buffers = v;
    }
    if let Some(v) = query_reg_u32_opt(key, "Latency")? {
        cfg.latency = v;
    }
    if let Some(v) = query_reg_u32_opt(key, "ClockType")? {
        cfg.clock_type = v;
    }
    if let Some(v) = query_reg_u32_opt(key, "SidType")? {
        cfg.sid_type = v;
    }
    if let Some(v) = query_reg_u32_opt(key, "FileMax")? {
        cfg.file_max = v;
    }
    Ok(cfg)
}

unsafe fn load_channel_from_registry(
    channel_name: &str,
    existing: Option<ChannelConfig>,
) -> Result<ChannelConfig, u32> {
    let Some(ch_root) = open_hklm_subkey(WINEVT_CHANNELS_KEY) else {
        return Ok(existing.unwrap_or_else(|| ChannelConfig::default_for(channel_name, false, 0)));
    };
    let Some(key) = open_subkey(ch_root.0, channel_name) else {
        return Ok(existing.unwrap_or_else(|| ChannelConfig::default_for(channel_name, false, 0)));
    };
    let canonical = canonical_registry_subpath(ch_root.0, key.0)
        .unwrap_or_else(|| channel_name.to_string());
    let mut base = existing.unwrap_or_else(|| ChannelConfig::default_for(&canonical, false, 0));
    base.name = canonical;
    load_channel_from_open_key(key.0, base)
}

unsafe fn verify_guest_resource_file(path: &str) -> Result<(), u32> {
    if !is_valid_guest_windows_path(path) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let path_w = to_wide_z(path);
    set_last_error(ERROR_SUCCESS);
    let hf = CreateFileW(
        path_w.as_ptr(),
        GENERIC_READ,
        FILE_SHARE_READ_WRITE,
        null_mut(),
        OPEN_EXISTING,
        0,
        null_mut(),
    );
    if hf == INVALID_HANDLE_VALUE || hf.is_null() {
        let err = last_error();
        return Err(if err != 0 { err } else { ERROR_FILE_NOT_FOUND });
    }
    let _guard = FileGuard(hf);
    if GetFileType(hf) != FILE_TYPE_DISK {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

unsafe fn load_publisher_from_registry(path: &str) -> Result<AssertedPublisher, u32> {
    let mut matched_subkey: Option<String> = None;
    let mut matched_key: Option<RegKeyGuard> = None;
    let mut resolved_name = path.to_string();

    if let Some(pub_root) = open_hklm_subkey(WINEVT_PUBLISHERS_KEY) {
        // Direct lookup when `path` is a `{GUID}` or direct subkey under WINEVT\Publishers.
        if let Some(direct_key) = open_subkey(pub_root.0, path) {
            let canonical = canonical_registry_subpath(pub_root.0, direct_key.0)
                .unwrap_or_else(|| path.to_string());
            if let Some((def_name, _)) = query_reg_string_opt(direct_key.0, None)? {
                if !def_name.trim().is_empty() {
                    resolved_name = def_name;
                } else {
                    resolved_name = canonical.clone();
                }
            } else {
                resolved_name = canonical.clone();
            }
            matched_subkey = Some(canonical);
            matched_key = Some(direct_key);
        } else {
            for subkey in enum_subkeys(pub_root.0) {
                let Some(k) = open_subkey(pub_root.0, &subkey) else {
                    continue;
                };
                if subkey.eq_ignore_ascii_case(path) {
                    if let Ok(Some((def_name, _))) = query_reg_string_opt(k.0, None) {
                        if !def_name.trim().is_empty() {
                            resolved_name = def_name;
                        } else {
                            resolved_name = subkey.clone();
                        }
                    } else {
                        resolved_name = subkey.clone();
                    }
                    matched_subkey = Some(subkey);
                    matched_key = Some(k);
                    break;
                }
                if let Ok(Some((def_name, _))) = query_reg_string_opt(k.0, None) {
                    if def_name.eq_ignore_ascii_case(path) {
                        matched_subkey = Some(subkey);
                        resolved_name = def_name;
                        matched_key = Some(k);
                        break;
                    }
                }
            }
        }
    }

    let mut resource_file = None;
    let mut message_file = None;
    let mut parameter_file = None;
    let mut guid_text = None;
    let mut guid = deterministic_publisher_guid(&resolved_name);

    if let Some(ref subkey) = matched_subkey {
        if let Some(parsed) = parse_guid_braced(subkey) {
            guid = parsed;
            guid_text = Some(subkey.clone());
        }
        if let Some(ref k) = matched_key {
            if let Some((raw, ty)) = query_reg_string_opt(k.0, Some("ResourceFileName"))? {
                let expanded = expand_env_if_needed(raw, ty)?;
                if !expanded.is_empty() {
                    // [MS-EVEN6] Appendix B <70>: ResourceFileName must open cleanly
                    // before the publisher configuration change is accepted.
                    verify_guest_resource_file(&expanded)?;
                    resource_file = Some(expanded);
                }
            }
            if let Some((raw, ty)) = query_reg_string_opt(k.0, Some("MessageFileName"))? {
                let expanded = expand_env_if_needed(raw, ty)?;
                if !expanded.is_empty() {
                    if !is_valid_guest_windows_path(&expanded) {
                        return Err(ERROR_INVALID_PARAMETER);
                    }
                    message_file = Some(expanded);
                }
            }
            if let Some((raw, ty)) = query_reg_string_opt(k.0, Some("ParameterFileName"))? {
                let expanded = expand_env_if_needed(raw, ty)?;
                if !expanded.is_empty() {
                    if !is_valid_guest_windows_path(&expanded) {
                        return Err(ERROR_INVALID_PARAMETER);
                    }
                    parameter_file = Some(expanded);
                }
            }
        }
    }

    Ok(AssertedPublisher {
        name: resolved_name,
        guid,
        guid_text,
        resource_file,
        message_file,
        parameter_file,
    })
}

unsafe fn walk_registry_channels_for_publisher(
    parent: HANDLE,
    prefix: &str,
    depth: usize,
    visited: &mut usize,
    pub_cfg: &AssertedPublisher,
    owned: &mut Vec<ChannelConfig>,
) -> Result<(), u32> {
    if depth >= MAX_CHANNEL_PATH_SEGMENTS || *visited >= MAX_REG_ENUM_KEYS {
        return Ok(());
    }
    for seg in enum_subkeys(parent) {
        if *visited >= MAX_REG_ENUM_KEYS {
            break;
        }
        *visited += 1;
        if seg.is_empty()
            || seg.contains('\\')
            || seg.contains("..")
            || seg.chars().any(|c| (c as u32) < 0x20)
        {
            continue;
        }
        let ch_name = if prefix.is_empty() {
            seg.clone()
        } else {
            format!("{prefix}/{seg}")
        };
        if ch_name.encode_utf16().count() > MAX_RPC_CHANNEL_NAME_LENGTH {
            continue;
        }
        let Some(k) = open_subkey(parent, &seg) else {
            continue;
        };
        if let Ok(Some((owner_raw, _))) = query_reg_string_opt(k.0, Some("OwningPublisher")) {
            let matches_name = owner_raw.eq_ignore_ascii_case(&pub_cfg.name);
            let matches_guid = pub_cfg
                .guid_text
                .as_deref()
                .is_some_and(|g| owner_raw.eq_ignore_ascii_case(g));
            if matches_name || matches_guid {
                let mut cfg = load_channel_from_open_key(
                    k.0,
                    ChannelConfig::default_for(&ch_name, false, 0),
                )?;
                cfg.owning_publisher = pub_cfg.name.clone();
                owned.push(cfg);
            }
        }
        walk_registry_channels_for_publisher(k.0, &ch_name, depth + 1, visited, pub_cfg, owned)?;
    }
    Ok(())
}

unsafe fn collect_registry_channels_for_publisher(
    pub_cfg: &AssertedPublisher,
) -> Result<Vec<ChannelConfig>, u32> {
    let Some(ch_root) = open_hklm_subkey(WINEVT_CHANNELS_KEY) else {
        return Ok(Vec::new());
    };
    let mut owned = Vec::new();
    let mut visited = 0usize;
    walk_registry_channels_for_publisher(ch_root.0, "", 0, &mut visited, pub_cfg, &mut owned)?;
    Ok(owned)
}

// ---------------------------------------------------------------------------
// Config assertion & retraction implementations
// ---------------------------------------------------------------------------

unsafe fn assert_config_impl(session: HANDLE, path: LPCWSTR, flags: u32) -> Result<(), u32> {
    // Retail wevtapi.dll 0x1800018fd: `testl $0xfffffffe, %ebx`.
    if (flags & !1u32) != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    {
        let st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
        validate_session(&st, session)?;
    }
    let name = read_config_path(path)?;

    if flags == EVT_RPC_CHANNEL_PATH {
        let key = name.to_ascii_lowercase();
        let existing = {
            let st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(channel) = st.channels.get(&key) {
                if !channel.asserted {
                    return Err(ERROR_ACCESS_DENIED);
                }
                Some(channel.clone())
            } else {
                None
            }
        };
        let mut updated = load_channel_from_registry(&name, existing)?;
        updated.asserted = true;

        let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
        validate_session(&st, session)?;
        if st.channels.get(&key).is_some_and(|channel| !channel.asserted) {
            return Err(ERROR_ACCESS_DENIED);
        }
        if !st.channels.contains_key(&key) && st.channels.len() >= MAX_CHANNELS {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        st.channels.insert(key, updated);
        Ok(())
    } else {
        debug_assert_eq!(flags, EVT_RPC_PUBLISHER_NAME);
        let pub_cfg = load_publisher_from_registry(&name)?;
        let owned_channels = collect_registry_channels_for_publisher(&pub_cfg)?;

        // Metadata handles snapshot GUID and paths under the event-state
        // lock. Publish the publisher and all of its channels together.
        let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
        validate_session(&st, session)?;
        if owned_channels.iter().any(|cfg| {
            st.channels.get(&cfg.name.to_ascii_lowercase()).is_some_and(|channel| !channel.asserted)
        }) {
            return Err(ERROR_ACCESS_DENIED);
        }
        let added = owned_channels.iter()
            .filter(|cfg| !st.channels.contains_key(&cfg.name.to_ascii_lowercase())).count();
        if st.channels.len() + added > MAX_CHANNELS {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        {
            let mut pubs = asserted_publishers()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let pub_key = pub_cfg.name.to_ascii_lowercase();
            if !pubs.contains_key(&pub_key) && pubs.len() >= MAX_ASSERTED_PUBLISHERS {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            pubs.insert(pub_key, pub_cfg);
        }

        for mut cfg in owned_channels {
            cfg.asserted = true;
            st.channels.insert(cfg.name.to_ascii_lowercase(), cfg);
        }
        Ok(())
    }
}

unsafe fn retract_config_impl(session: HANDLE, path: LPCWSTR, flags: u32) -> Result<(), u32> {
    // Retail wevtapi.dll 0x1800019bd: `testl $0xfffffffe, %ebx`.
    if (flags & !1u32) != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    {
        let st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
        validate_session(&st, session)?;
    }
    let name = read_config_path(path)?;

    if flags == EVT_RPC_CHANNEL_PATH {
        let key = name.to_ascii_lowercase();
        let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
        validate_session(&st, session)?;
        if st.channels.get(&key).is_some_and(|channel| !channel.asserted) {
            return Err(ERROR_ACCESS_DENIED);
        }
        st.channels.remove(&key);
        st.events.remove(&key);
        Ok(())
    } else {
        debug_assert_eq!(flags, EVT_RPC_PUBLISHER_NAME);
        let mut targets = vec![name.clone()];
        if name.starts_with('{') && name.ends_with('}') {
            if let Some(resolved) = resolve_publisher_name_from_guid(&name) {
                targets.push(resolved);
            }
        }
        let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
        validate_session(&st, session)?;
        {
            let mut pubs = asserted_publishers()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let matched_keys: Vec<String> = pubs
                .iter()
                .filter_map(|(k, p)| {
                    let hit = targets.iter().any(|t| p.name.eq_ignore_ascii_case(t))
                        || p.guid_text
                            .as_deref()
                            .is_some_and(|g| targets.iter().any(|t| g.eq_ignore_ascii_case(t)));
                    hit.then(|| k.clone())
                })
                .collect();
            for k in matched_keys {
                if let Some(removed) = pubs.remove(&k) {
                    if !targets.iter().any(|t| t.eq_ignore_ascii_case(&removed.name)) {
                        targets.push(removed.name);
                    }
                    if let Some(guid_s) = removed.guid_text {
                        if !targets.iter().any(|t| t.eq_ignore_ascii_case(&guid_s)) {
                            targets.push(guid_s);
                        }
                    }
                }
            }
        }

        let drop_keys: Vec<String> = st
            .channels
            .iter()
            .filter(|(_, cfg)| cfg.asserted)
            .filter_map(|(k, cfg)| {
                targets
                    .iter()
                    .any(|t| cfg.owning_publisher.eq_ignore_ascii_case(t))
                    .then(|| k.clone())
            })
            .collect();
        for ch_key in drop_keys {
            st.channels.remove(&ch_key);
            st.events.remove(&ch_key);
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Async event reporting (EvtIntReportEventAndSourceAsync)
// ---------------------------------------------------------------------------

/// Retail `ntdll.dll` `0x1800fb798..0x1800fb7e5` mapping from classic
/// `EVENTLOG_*_TYPE` to ETW `(Level, Keyword)`.
fn map_classic_type_to_etw(event_type: u16) -> (u8, u64) {
    match event_type {
        EVENTLOG_SUCCESS => (0, WINEVENT_KEYWORD_CLASSIC),
        EVENTLOG_ERROR_TYPE => (2, WINEVENT_KEYWORD_CLASSIC),
        EVENTLOG_WARNING_TYPE => (3, WINEVENT_KEYWORD_CLASSIC),
        EVENTLOG_INFORMATION_TYPE => (4, WINEVENT_KEYWORD_CLASSIC),
        EVENTLOG_AUDIT_SUCCESS => (0, WINEVENT_KEYWORD_CLASSIC | WINEVENT_KEYWORD_AUDIT_SUCCESS),
        EVENTLOG_AUDIT_FAILURE => (0, WINEVENT_KEYWORD_CLASSIC | WINEVENT_KEYWORD_AUDIT_FAILURE),
        _ => (0, WINEVENT_KEYWORD_CLASSIC),
    }
}

unsafe fn report_event_and_source_impl(
    thread_context: u64,
    source_name_ptr: LPCWSTR,
    event_type: u16,
    event_category: u16,
    event_id: u32,
    user_sid_ptr: *const c_void,
    num_strings: u16,
    data_size: u32,
    strings_ptr: *const LPCWSTR,
    raw_data_ptr: *const c_void,
) -> Result<(), u32> {
    // Parameter checks matching retail ntdll.dll (0x1800fb73a..0x1800fb75f).
    if data_size != 0 && raw_data_ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if num_strings != 0 && strings_ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if source_name_ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }

    let mut source_units = read_guest_wide_units(source_name_ptr, MAX_SOURCE_CHARS)?;
    let source_text = String::from_utf16_lossy(&source_units);
    source_units.push(0);
    let source_cch_with_nul = u16::try_from(source_units.len()).map_err(|_| ERROR_INVALID_PARAMETER)?;

    let sid_bytes = read_guest_sid(user_sid_ptr)?;
    let sid_len = u16::try_from(sid_bytes.len()).map_err(|_| ERROR_INVALID_PARAMETER)?;

    let desc_count = 7usize
        + usize::from(!sid_bytes.is_empty())
        + (num_strings as usize)
        + usize::from(data_size != 0);
    if desc_count > MAX_ETW_DESCRIPTORS {
        return Err(ERROR_INVALID_PARAMETER);
    }

    let strings_units = read_guest_string_array(num_strings, strings_ptr)?;
    let raw_data = read_guest_raw_data(data_size, raw_data_ptr)?;

    // Validate exact ETW serialized payload byte length against MAX_ETW_PAYLOAD.
    let mut payload_bytes = 8usize + 4 + 2 + source_units.len() * 2 + 2 + sid_bytes.len() + 2 + 4;
    for s in &strings_units {
        payload_bytes = payload_bytes
            .checked_add(s.len() * 2)
            .ok_or(ERROR_ARITHMETIC_OVERFLOW)?;
    }
    payload_bytes = payload_bytes
        .checked_add(raw_data.len())
        .ok_or(ERROR_ARITHMETIC_OVERFLOW)?;
    if payload_bytes > MAX_ETW_PAYLOAD {
        return Err(ERROR_ARITHMETIC_OVERFLOW);
    }

    let (level, keywords) = map_classic_type_to_etw(event_type);
    let time_created = now_filetime();

    let event_desc = EventDescriptor {
        id: 0,
        version: 0,
        channel: 0,
        level,
        opcode: 0,
        task: event_category,
        keyword: keywords,
    };

    // Build exact retail ntdll.dll EVENT_DATA_DESCRIPTOR list (0x1800fb83f..0x1800fb9b8).
    let mut descriptors = Vec::with_capacity(desc_count);
    descriptors.push(EventDataDescriptor {
        ptr: (&time_created as *const u64) as u64,
        size: 8,
        reserved: 0,
    });
    descriptors.push(EventDataDescriptor {
        ptr: (&event_id as *const u32) as u64,
        size: 4,
        reserved: 0,
    });
    descriptors.push(EventDataDescriptor {
        ptr: (&source_cch_with_nul as *const u16) as u64,
        size: 2,
        reserved: 0,
    });
    descriptors.push(EventDataDescriptor {
        ptr: source_units.as_ptr() as u64,
        size: (source_units.len() * 2) as u32,
        reserved: 0,
    });
    descriptors.push(EventDataDescriptor {
        ptr: (&sid_len as *const u16) as u64,
        size: 2,
        reserved: 0,
    });
    if !sid_bytes.is_empty() {
        descriptors.push(EventDataDescriptor {
            ptr: sid_bytes.as_ptr() as u64,
            size: sid_bytes.len() as u32,
            reserved: 0,
        });
    }
    descriptors.push(EventDataDescriptor {
        ptr: (&num_strings as *const u16) as u64,
        size: 2,
        reserved: 0,
    });
    for s in &strings_units {
        descriptors.push(EventDataDescriptor {
            ptr: s.as_ptr() as u64,
            size: (s.len() * 2) as u32,
            reserved: 0,
        });
    }
    descriptors.push(EventDataDescriptor {
        ptr: (&data_size as *const u32) as u64,
        size: 4,
        reserved: 0,
    });
    if !raw_data.is_empty() {
        descriptors.push(EventDataDescriptor {
            ptr: raw_data.as_ptr() as u64,
            size: raw_data.len() as u32,
            reserved: 0,
        });
    }
    debug_assert_eq!(descriptors.len(), desc_count);

    // Non-authz path dispatches directly through real process-local ETW (validating REGHANDLE).
    {
        let rc = EventWriteTransfer(
            thread_context,
            (&event_desc as *const EventDescriptor).cast(),
            null(),
            null(),
            descriptors.len() as u32,
            descriptors.as_ptr().cast(),
        );
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
    }

    // Build message string from UTF-16 insert strings (without trailing NULs).
    let message = if strings_units.is_empty() {
        String::new()
    } else {
        let parts: Vec<String> = strings_units
            .iter()
            .map(|u| {
                let slice = u.strip_suffix(&[0]).unwrap_or(u.as_slice());
                String::from_utf16_lossy(slice)
            })
            .collect();
        parts.join("\n")
    };

    let process_id = crate::kernel32::process::GetCurrentProcessId();
    let thread_id = crate::kernel32::threads::GetCurrentThreadId();
    let mut st = evt_state().lock().unwrap_or_else(|e| e.into_inner());
    let provider_guid = asserted_publisher_guid(&source_text)
        .unwrap_or_else(|| deterministic_publisher_guid(&source_text));
    let target_channel = st.channels.values()
        .find(|cfg| cfg.asserted && cfg.owning_publisher.eq_ignore_ascii_case(&source_text))
        .map_or_else(|| "Application".to_owned(), |cfg| cfg.name.clone());
    if !st.channels.get(&target_channel.to_ascii_lowercase()).is_some_and(|cfg| cfg.enabled) {
        // ETW accepted the event, but the log is disabled.
        return Ok(());
    }

    let ch_key = target_channel.to_ascii_lowercase();
    let record = EvtRecord {
        record_id: NEXT_RECORD_ID.fetch_add(1, Ordering::Relaxed),
        channel: target_channel,
        provider_name: source_text,
        provider_guid,
        event_id: (event_id & 0xFFFF) as u16,
        qualifiers: ((event_id >> 16) & 0xFFFF) as u16,
        level,
        task: event_category,
        opcode: 0,
        keywords,
        time_created,
        process_id,
        thread_id,
        computer: "APPLE-SILICON".to_string(),
        version: 0,
        message,
    };

    let bucket = st.events.entry(ch_key).or_default();
    if bucket.len() >= MAX_CHANNEL_EVENTS {
        let drop_n = bucket.len() - MAX_CHANNEL_EVENTS + 1;
        bucket.drain(0..drop_n);
    }
    bucket.push(record);
    Ok(())
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn EvtIntAssertConfig(
    Session: HANDLE,
    Path: LPCWSTR,
    Flags: u32,
) -> BOOL {
    match assert_config_impl(Session, Path, Flags) {
        Ok(()) => {
            set_last_error(ERROR_SUCCESS);
            TRUE
        }
        Err(err) => {
            set_last_error(err);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn EvtIntRetractConfig(
    Session: HANDLE,
    Path: LPCWSTR,
    Flags: u32,
) -> BOOL {
    match retract_config_impl(Session, Path, Flags) {
        Ok(()) => {
            set_last_error(ERROR_SUCCESS);
            TRUE
        }
        Err(err) => {
            set_last_error(err);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn EvtIntReportEventAndSourceAsync(
    ThreadContext: u64,
    SourceName: LPCWSTR,
    EventType: u16,
    EventCategory: u16,
    EventID: u32,
    UserSid: *const c_void,
    NumStrings: u16,
    DataSize: u32,
    Strings: *const LPCWSTR,
    RawData: *const c_void,
) -> BOOL {
    match report_event_and_source_impl(
        ThreadContext,
        SourceName,
        EventType,
        EventCategory,
        EventID,
        UserSid,
        NumStrings,
        DataSize,
        Strings,
        RawData,
    ) {
        Ok(()) => {
            set_last_error(ERROR_SUCCESS);
            TRUE
        }
        Err(err) => {
            set_last_error(err);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        CloseTrace, EnableTraceEx, EventRegister, EventUnregister, OpenTraceW, ProcessTrace,
        RegCreateKeyExW, RegDeleteTreeW, RegOverridePredefKey, RegSetValueExW, StartTraceW,
        StopTraceW,
    };
    use crate::kernel32::file::{DeleteFileW, WriteFile};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::wevtapi::{
        EvtClose, EvtCreateRenderContext, EvtFormatMessage, EvtGetChannelConfigProperty,
        EvtGetLogInfo, EvtGetObjectArrayProperty, EvtGetObjectArraySize,
        EvtGetPublisherMetadataProperty, EvtNext, EvtNextChannelPath, EvtNextPublisherId,
        EvtOpenChannelConfig, EvtOpenChannelEnum, EvtOpenLog, EvtOpenPublisherEnum,
        EvtOpenPublisherMetadata, EvtOpenSession, EvtQuery, EvtRender,
        EVT_CHANNEL_CONFIG_ACCESS, EVT_CHANNEL_CONFIG_ENABLED, EVT_CHANNEL_CONFIG_ISOLATION,
        EVT_CHANNEL_CONFIG_OWNING_PUBLISHER, EVT_CHANNEL_CONFIG_TYPE,
        EVT_CHANNEL_LOGGING_CONFIG_AUTO_BACKUP, EVT_CHANNEL_LOGGING_CONFIG_LOG_FILE_PATH,
        EVT_CHANNEL_LOGGING_CONFIG_MAX_SIZE, EVT_CHANNEL_LOGGING_CONFIG_RETENTION,
        EVT_CHANNEL_PUBLISHING_CONFIG_KEYWORDS, EVT_CHANNEL_PUBLISHING_CONFIG_LEVEL,
        EVT_FORMAT_MESSAGE_CHANNEL, EVT_FORMAT_MESSAGE_EVENT,
        EVT_FORMAT_MESSAGE_LEVEL, EVT_FORMAT_MESSAGE_PROVIDER, EVT_LOG_NUMBER_OF_LOG_RECORDS,
        EVT_PUBLISHER_METADATA_CHANNEL_REFERENCES, EVT_PUBLISHER_METADATA_CHANNEL_REFERENCE_PATH,
        EVT_QUERY_CHANNEL_PATH, EVT_RENDER_CONTEXT_SYSTEM, EVT_RENDER_EVENT_VALUES,
        EVT_RPC_LOGIN, EVT_VARIANT, EVT_VAR_TYPE_BOOLEAN,
        EVT_VAR_TYPE_EVT_HANDLE, EVT_VAR_TYPE_STRING, EVT_VAR_TYPE_UINT16, EVT_VAR_TYPE_UINT32,
        EVT_VAR_TYPE_UINT64,
    };
    use crate::strings::from_wide;
    use crate::types::err::ERROR_INVALID_HANDLE;
    use crate::types::LPWSTR;

    const HKEY_USERS: HANDLE = 0x8000_0003usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const CREATE_ALWAYS: u32 = 2;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const MEM_COMMIT_RESERVE: u32 = 0x0000_3000;
    const MEM_RELEASE: u32 = 0x0000_8000;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_STRIDE: usize = 0x4000;
    const ERROR_EVT_CHANNEL_NOT_FOUND: u32 = 15007;

    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    struct HklmSandbox {
        hive_name: Vec<u16>,
    }

    impl HklmSandbox {
        unsafe fn new(tag: &str) -> Self {
            let pid = crate::kernel32::process::GetCurrentProcessId();
            let hive_name = to_wide_z(&format!("Evt137UnitHKLM_{tag}_{pid}"));
            let mut hroot: HANDLE = null_mut();
            let mut disp = 0u32;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_USERS,
                    hive_name.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut hroot,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            assert!(!hroot.is_null());
            assert_eq!(RegOverridePredefKey(HKLM, hroot), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(hroot), ERROR_SUCCESS);
            Self { hive_name }
        }
    }

    impl Drop for HklmSandbox {
        fn drop(&mut self) {
            unsafe {
                let _ = RegOverridePredefKey(HKLM, null_mut());
                let _ = RegDeleteTreeW(HKEY_USERS, self.hive_name.as_ptr());
            }
        }
    }

    unsafe fn set_reg_sz(subkey: &str, name: Option<&str>, val: &str) {
        let sub_w = to_wide_z(subkey);
        let mut h: HANDLE = null_mut();
        let mut disp = 0u32;
        assert_eq!(
            RegCreateKeyExW(
                HKLM,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut h,
                &mut disp,
            ),
            ERROR_SUCCESS
        );
        let name_w = name.map(to_wide_z);
        let name_ptr = name_w.as_ref().map_or(null(), |w| w.as_ptr());
        let val_w = to_wide_z(val);
        assert_eq!(
            RegSetValueExW(
                h,
                name_ptr,
                0,
                REG_SZ,
                val_w.as_ptr().cast(),
                (val_w.len() * 2) as u32,
            ),
            ERROR_SUCCESS
        );
        assert_eq!(RegCloseKey(h), ERROR_SUCCESS);
    }

    unsafe fn set_reg_dword(subkey: &str, name: &str, val: u32) {
        let sub_w = to_wide_z(subkey);
        let mut h: HANDLE = null_mut();
        let mut disp = 0u32;
        assert_eq!(
            RegCreateKeyExW(
                HKLM,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut h,
                &mut disp,
            ),
            ERROR_SUCCESS
        );
        let name_w = to_wide_z(name);
        let bytes = val.to_le_bytes();
        assert_eq!(
            RegSetValueExW(h, name_w.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4),
            ERROR_SUCCESS
        );
        assert_eq!(RegCloseKey(h), ERROR_SUCCESS);
    }

    unsafe fn set_reg_qword(subkey: &str, name: &str, val: u64) {
        let sub_w = to_wide_z(subkey);
        let mut h: HANDLE = null_mut();
        let mut disp = 0u32;
        assert_eq!(
            RegCreateKeyExW(
                HKLM,
                sub_w.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut h,
                &mut disp,
            ),
            ERROR_SUCCESS
        );
        let name_w = to_wide_z(name);
        let bytes = val.to_le_bytes();
        assert_eq!(
            RegSetValueExW(h, name_w.as_ptr(), 0, REG_QWORD, bytes.as_ptr(), 8),
            ERROR_SUCCESS
        );
        assert_eq!(RegCloseKey(h), ERROR_SUCCESS);
    }

    unsafe fn enum_channels() -> Vec<String> {
        let h = EvtOpenChannelEnum(null_mut(), 0);
        assert!(!h.is_null());
        let mut out = Vec::new();
        let mut buf = [0u16; 512];
        let mut used = 0u32;
        while EvtNextChannelPath(h, buf.len() as u32, buf.as_mut_ptr(), &mut used) == TRUE {
            out.push(from_wide(buf.as_ptr()));
        }
        assert_eq!(EvtClose(h), TRUE);
        out
    }

    unsafe fn enum_publishers() -> Vec<String> {
        let h = EvtOpenPublisherEnum(null_mut(), 0);
        assert!(!h.is_null());
        let mut out = Vec::new();
        let mut buf = [0u16; 512];
        let mut used = 0u32;
        while EvtNextPublisherId(h, buf.len() as u32, buf.as_mut_ptr(), &mut used) == TRUE {
            out.push(from_wide(buf.as_ptr()));
        }
        assert_eq!(EvtClose(h), TRUE);
        out
    }

    fn odd_wide_buf(s: &str) -> Vec<u8> {
        let w = to_wide_z(s);
        let mut raw = vec![0xA5u8; w.len() * 2 + 2];
        unsafe {
            std::ptr::copy_nonoverlapping(w.as_ptr().cast::<u8>(), raw.as_mut_ptr().add(1), w.len() * 2);
        }
        raw
    }

    #[derive(Default)]
    struct EtwCapture {
        levels: Vec<u8>,
        tasks: Vec<u16>,
        keywords: Vec<u64>,
        payloads: Vec<Vec<u8>>,
    }

    unsafe extern "win64" fn etw_capture_cb(
        record: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let p = record as *const u8;
        let cap = &mut *(p.add(104).cast::<*mut EtwCapture>().read_unaligned());
        let level = p.add(44).read_unaligned();
        let task = p.add(46).cast::<u16>().read_unaligned();
        let keyword = p.add(48).cast::<u64>().read_unaligned();
        let data_len = p.add(86).cast::<u16>().read_unaligned() as usize;
        let data_ptr = p.add(96).cast::<*const u8>().read_unaligned();
        let bytes = if data_len == 0 || data_ptr.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(data_ptr, data_len).to_vec()
        };
        cap.levels.push(level);
        cap.tasks.push(task);
        cap.keywords.push(keyword);
        cap.payloads.push(bytes);
        0
    }

    #[test]
    fn evt_int_assert_and_retract_channel_config_round_trip() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _sandbox = HklmSandbox::new("chan");
            let sess = EvtOpenSession(EVT_RPC_LOGIN, null_mut(), 0, 0);
            assert!(!sess.is_null());

            // Negative parameter & session checks.
            let probe = to_wide_z("Evt137UnitProbe");
            assert_eq!(EvtIntAssertConfig(null_mut(), probe.as_ptr(), 2), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(EvtIntRetractConfig(null_mut(), probe.as_ptr(), 2), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(EvtIntAssertConfig(null_mut(), null(), 0), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(EvtIntRetractConfig(null_mut(), null(), 0), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            let empty = to_wide_z("");
            assert_eq!(EvtIntAssertConfig(null_mut(), empty.as_ptr(), 0), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            let bad_slash = to_wide_z("Bad\\Chan");
            assert_eq!(EvtIntAssertConfig(null_mut(), bad_slash.as_ptr(), 0), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            let too_long = to_wide_z(&"A".repeat(513));
            assert_eq!(EvtIntAssertConfig(null_mut(), too_long.as_ptr(), 0), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(EvtIntAssertConfig(0x1234usize as HANDLE, probe.as_ptr(), 0), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            // Guard-page inaccessible path checks.
            let region = VirtualAlloc(null_mut(), PAGE_STRIDE * 2, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!region.is_null());
            let guard = (region as *mut u8).add(PAGE_STRIDE);
            let mut old_prot = 0u32;
            assert_eq!(VirtualProtect(guard.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot), TRUE);
            let unterm = guard.sub(4) as LPWSTR;
            unterm.write_unaligned(b'E' as u16);
            unterm.add(1).write_unaligned(b'V' as u16);
            assert_eq!(EvtIntAssertConfig(sess, guard.cast(), 0), FALSE);
            assert_eq!(last_error(), ERROR_NOACCESS);
            assert_eq!(EvtIntAssertConfig(sess, unterm, 0), FALSE);
            assert_eq!(last_error(), ERROR_NOACCESS);
            assert_eq!(EvtIntRetractConfig(sess, guard.cast(), 0), FALSE);
            assert_eq!(last_error(), ERROR_NOACCESS);
            assert_eq!(VirtualFree(region, 0, MEM_RELEASE), TRUE);

            // Reject out-of-range registry channel Type (> 3).
            let bad_chan = "Evt137Unit/BadType";
            set_reg_dword(&format!("{WINEVT_CHANNELS_KEY}\\{bad_chan}"), "Type", 9);
            let bad_w = to_wide_z(bad_chan);
            assert_eq!(EvtIntAssertConfig(sess, bad_w.as_ptr(), 0), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // Populate real guest WINEVT\Channels registry entry and assert via odd-aligned path.
            let ch = "Evt137Unit/Operational";
            let ch_key = format!("{WINEVT_CHANNELS_KEY}\\{ch}");
            set_reg_dword(&ch_key, "Enabled", 0);
            set_reg_dword(&ch_key, "Isolation", 1);
            set_reg_dword(&ch_key, "Type", 1);
            set_reg_sz(&ch_key, Some("OwningPublisher"), "Evt137UnitChannelOwner");
            set_reg_sz(&ch_key, Some("ChannelAccess"), "O:BAG:SYD:(A;;0x1;;;WD)");
            set_reg_dword(&ch_key, "Retention", 1);
            set_reg_dword(&ch_key, "AutoBackup", 1);
            set_reg_qword(&ch_key, "MaxSize", 0x40_0000);
            set_reg_sz(&ch_key, Some("FileName"), "C:\\Temp\\evt137_unit.evtx");
            set_reg_dword(&ch_key, "Level", 3);
            set_reg_qword(&ch_key, "Keywords", 0x1234_5678);

            let odd_ch = odd_wide_buf(ch);
            assert_eq!(EvtIntAssertConfig(sess, odd_ch.as_ptr().add(1).cast(), 0), TRUE);
            assert_eq!(last_error(), ERROR_SUCCESS);

            // Consumers immediately see the asserted channel and all properties.
            assert!(enum_channels().iter().any(|c| c == ch));
            assert!(enum_publishers().iter().any(|p| p == "Evt137UnitChannelOwner"));

            let cfg = EvtOpenChannelConfig(sess, odd_ch.as_ptr().add(1).cast(), 0);
            assert!(!cfg.is_null());
            let mut v = EVT_VARIANT { val: 0, Count: 0, Type: 0 };
            let mut used = 0u32;
            assert_eq!(EvtGetChannelConfigProperty(cfg, EVT_CHANNEL_CONFIG_ENABLED, 0, 16, &mut v, &mut used), TRUE);
            assert_eq!((v.Type, v.val), (EVT_VAR_TYPE_BOOLEAN, 0));
            assert_eq!(EvtGetChannelConfigProperty(cfg, EVT_CHANNEL_CONFIG_ISOLATION, 0, 16, &mut v, &mut used), TRUE);
            assert_eq!((v.Type, v.val), (EVT_VAR_TYPE_UINT32, 1));
            assert_eq!(EvtGetChannelConfigProperty(cfg, EVT_CHANNEL_CONFIG_TYPE, 0, 16, &mut v, &mut used), TRUE);
            assert_eq!((v.Type, v.val), (EVT_VAR_TYPE_UINT32, 1));
            assert_eq!(EvtGetChannelConfigProperty(cfg, EVT_CHANNEL_LOGGING_CONFIG_RETENTION, 0, 16, &mut v, &mut used), TRUE);
            assert_eq!(v.val, 1);
            assert_eq!(EvtGetChannelConfigProperty(cfg, EVT_CHANNEL_LOGGING_CONFIG_AUTO_BACKUP, 0, 16, &mut v, &mut used), TRUE);
            assert_eq!(v.val, 1);
            assert_eq!(EvtGetChannelConfigProperty(cfg, EVT_CHANNEL_LOGGING_CONFIG_MAX_SIZE, 0, 16, &mut v, &mut used), TRUE);
            assert_eq!((v.Type, v.val), (EVT_VAR_TYPE_UINT64, 0x40_0000));
            assert_eq!(EvtGetChannelConfigProperty(cfg, EVT_CHANNEL_PUBLISHING_CONFIG_LEVEL, 0, 16, &mut v, &mut used), TRUE);
            assert_eq!(v.val, 3);
            assert_eq!(EvtGetChannelConfigProperty(cfg, EVT_CHANNEL_PUBLISHING_CONFIG_KEYWORDS, 0, 16, &mut v, &mut used), TRUE);
            assert_eq!(v.val, 0x1234_5678);

            let mut str_buf = [0u8; 256];
            assert_eq!(
                EvtGetChannelConfigProperty(
                    cfg,
                    EVT_CHANNEL_CONFIG_OWNING_PUBLISHER,
                    0,
                    str_buf.len() as u32,
                    str_buf.as_mut_ptr().cast(),
                    &mut used,
                ),
                TRUE
            );
            let sv = str_buf.as_ptr().cast::<EVT_VARIANT>().read_unaligned();
            assert_eq!(sv.Type, EVT_VAR_TYPE_STRING);
            assert_eq!(from_wide(sv.val as LPCWSTR), "Evt137UnitChannelOwner");

            assert_eq!(
                EvtGetChannelConfigProperty(
                    cfg,
                    EVT_CHANNEL_CONFIG_ACCESS,
                    0,
                    str_buf.len() as u32,
                    str_buf.as_mut_ptr().cast(),
                    &mut used,
                ),
                TRUE
            );
            let sv2 = str_buf.as_ptr().cast::<EVT_VARIANT>().read_unaligned();
            assert_eq!(from_wide(sv2.val as LPCWSTR), "O:BAG:SYD:(A;;0x1;;;WD)");

            assert_eq!(
                EvtGetChannelConfigProperty(
                    cfg,
                    EVT_CHANNEL_LOGGING_CONFIG_LOG_FILE_PATH,
                    0,
                    str_buf.len() as u32,
                    str_buf.as_mut_ptr().cast(),
                    &mut used,
                ),
                TRUE
            );
            let sv3 = str_buf.as_ptr().cast::<EVT_VARIANT>().read_unaligned();
            assert_eq!(from_wide(sv3.val as LPCWSTR), "C:\\Temp\\evt137_unit.evtx");
            assert_eq!(EvtClose(cfg), TRUE);

            // Publisher metadata channel references reflect asserted channel.
            let pub_w = to_wide_z("Evt137UnitChannelOwner");
            let pm = EvtOpenPublisherMetadata(sess, pub_w.as_ptr(), null(), 0, 0);
            assert!(!pm.is_null());
            assert_eq!(
                EvtGetPublisherMetadataProperty(pm, EVT_PUBLISHER_METADATA_CHANNEL_REFERENCES, 0, 16, &mut v, &mut used),
                TRUE
            );
            assert_eq!(v.Type, EVT_VAR_TYPE_EVT_HANDLE);
            let arr_h = v.val as HANDLE;
            let mut cnt = 0u32;
            assert_eq!(EvtGetObjectArraySize(arr_h, &mut cnt), TRUE);
            assert_eq!(cnt, 1);
            assert_eq!(
                EvtGetObjectArrayProperty(
                    arr_h,
                    EVT_PUBLISHER_METADATA_CHANNEL_REFERENCE_PATH,
                    0,
                    0,
                    str_buf.len() as u32,
                    str_buf.as_mut_ptr().cast(),
                    &mut used,
                ),
                TRUE
            );
            let rv = str_buf.as_ptr().cast::<EVT_VARIANT>().read_unaligned();
            assert_eq!(from_wide(rv.val as LPCWSTR), ch);
            assert_eq!(EvtClose(arr_h), TRUE);

            // Retract channel config -> removed from enum, query, and publisher refs.
            assert_eq!(EvtIntRetractConfig(sess, odd_ch.as_ptr().add(1).cast(), 0), TRUE);
            assert_eq!(last_error(), ERROR_SUCCESS);
            assert!(!enum_channels().iter().any(|c| c == ch));
            assert!(EvtQuery(sess, odd_ch.as_ptr().add(1).cast(), null(), EVT_QUERY_CHANNEL_PATH).is_null());
            assert_eq!(last_error(), ERROR_EVT_CHANNEL_NOT_FOUND);

            // Idempotent retract on syntactically valid nonexistent channel succeeds (<60>).
            assert_eq!(EvtIntRetractConfig(sess, odd_ch.as_ptr().add(1).cast(), 0), TRUE);
            assert_eq!(last_error(), ERROR_SUCCESS);

            assert_eq!(
                EvtGetPublisherMetadataProperty(pm, EVT_PUBLISHER_METADATA_CHANNEL_REFERENCES, 0, 16, &mut v, &mut used),
                TRUE
            );
            let arr_h2 = v.val as HANDLE;
            assert_eq!(EvtGetObjectArraySize(arr_h2, &mut cnt), TRUE);
            assert_eq!(cnt, 0);
            assert_eq!(EvtClose(arr_h2), TRUE);
            assert_eq!(EvtClose(pm), TRUE);
            assert_eq!(EvtClose(sess), TRUE);
        }
    }

    #[test]
    fn evt_int_assert_and_retract_publisher_config_with_resource_file() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _sandbox = HklmSandbox::new("pub");

            let _mount = crate::path::tests::temp_mount(r"E:\");
            let tmp_dir = r"E:\";
            let pid = crate::kernel32::process::GetCurrentProcessId();
            let res_file = format!("{tmp_dir}evt137_pub_res_{pid}.dll");
            let missing_file = format!("{tmp_dir}evt137_pub_missing_{pid}.dll");
            let res_w = to_wide_z(&res_file);
            let missing_w = to_wide_z(&missing_file);
            let _ = DeleteFileW(res_w.as_ptr());
            let _ = DeleteFileW(missing_w.as_ptr());

            let guid_s = "{13701370-1111-2222-3333-444455556666}";
            let pub_name = "Evt137UnitPublisher";
            let ch_name = "Evt137UnitPublisher/Admin";
            let pub_reg = format!("{WINEVT_PUBLISHERS_KEY}\\{guid_s}");
            let ch_reg = format!("{WINEVT_CHANNELS_KEY}\\{ch_name}");

            set_reg_sz(&pub_reg, None, pub_name);
            set_reg_sz(&pub_reg, Some("ResourceFileName"), &missing_file);
            set_reg_sz(&ch_reg, Some("OwningPublisher"), guid_s);
            set_reg_dword(&ch_reg, "Type", 0);

            let odd_pub = odd_wide_buf(pub_name);

            // Missing ResourceFileName fails per [MS-EVEN6] Appendix B <70>.
            assert_eq!(EvtIntAssertConfig(null_mut(), odd_pub.as_ptr().add(1).cast(), 1), FALSE);
            assert_eq!(last_error(), ERROR_FILE_NOT_FOUND);
            assert!(!enum_channels().iter().any(|c| c == ch_name));

            // Host POSIX path in ResourceFileName is rejected with ERROR_INVALID_PARAMETER.
            set_reg_sz(&pub_reg, Some("ResourceFileName"), "/tmp/forbidden_host.dll");
            assert_eq!(EvtIntAssertConfig(null_mut(), odd_pub.as_ptr().add(1).cast(), 1), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // Create real guest resource file -> AssertConfig succeeds and registers owned channel.
            let hf = CreateFileW(res_w.as_ptr(), GENERIC_WRITE, 0, null_mut(), CREATE_ALWAYS, 0, null_mut());
            assert_ne!(hf, INVALID_HANDLE_VALUE);
            let mut bw = 0u32;
            assert_eq!(WriteFile(hf, b"MZ\0\0".as_ptr().cast(), 4, &mut bw, null_mut()), TRUE);
            assert_eq!(CloseHandle(hf), TRUE);

            set_reg_sz(&pub_reg, Some("ResourceFileName"), &res_file);
            assert_eq!(EvtIntAssertConfig(null_mut(), odd_pub.as_ptr().add(1).cast(), 1), TRUE);
            assert_eq!(last_error(), ERROR_SUCCESS);

            assert!(enum_publishers().iter().any(|p| p == pub_name));
            assert!(enum_channels().iter().any(|c| c == ch_name));
            assert!(asserted_publisher_guid(pub_name).is_some());
            assert_eq!(
                asserted_publisher_paths(pub_name).and_then(|t| t.0),
                Some(res_file.clone())
            );

            // Retracting publisher removes it and its owned channels.
            assert_eq!(EvtIntRetractConfig(null_mut(), odd_pub.as_ptr().add(1).cast(), 1), TRUE);
            assert_eq!(last_error(), ERROR_SUCCESS);
            assert!(!enum_channels().iter().any(|c| c == ch_name));
            assert!(!enum_publishers().iter().any(|p| p == pub_name));
            assert!(asserted_publisher_guid(pub_name).is_none());

            let _ = DeleteFileW(res_w.as_ptr());
        }
    }

    #[test]
    fn evt_int_report_event_and_source_async_etw_and_wevtapi_round_trip() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _sandbox = HklmSandbox::new("report");

            // Assert a custom channel owned by our test source so wevtapi routes to it.
            let ch = "Evt137ReportChan";
            let src = "Evt137ReportSource";
            let ch_reg = format!("{WINEVT_CHANNELS_KEY}\\{ch}");
            set_reg_sz(&ch_reg, Some("OwningPublisher"), src);
            let ch_w = to_wide_z(ch);
            assert_eq!(EvtIntAssertConfig(null_mut(), ch_w.as_ptr(), 0), TRUE);

            // Negative parameter & handle checks.
            let src_w = to_wide_z(src);
            assert_eq!(
                EvtIntReportEventAndSourceAsync(0, null(), EVENTLOG_ERROR_TYPE, 0, 1, null(), 0, 0, null(), null()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                EvtIntReportEventAndSourceAsync(0, src_w.as_ptr(), EVENTLOG_ERROR_TYPE, 0, 1, null(), 1, 0, null(), null()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                EvtIntReportEventAndSourceAsync(0, src_w.as_ptr(), EVENTLOG_ERROR_TYPE, 0, 1, null(), 0, 4, null(), null()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            // Invalid SID (Revision != 1 and SubAuthorityCount > 15).
            let bad_sid_rev = [2u8, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
            assert_eq!(
                EvtIntReportEventAndSourceAsync(0, src_w.as_ptr(), EVENTLOG_ERROR_TYPE, 0, 1, bad_sid_rev.as_ptr().cast(), 0, 0, null(), null()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            let bad_sid_cnt = [1u8, 16, 0, 0, 0, 0, 0, 5];
            assert_eq!(
                EvtIntReportEventAndSourceAsync(0, src_w.as_ptr(), EVENTLOG_ERROR_TYPE, 0, 1, bad_sid_cnt.as_ptr().cast(), 0, 0, null(), null()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            // Zero / unregistered ETW REGHANDLE fails with ERROR_INVALID_HANDLE.
            assert_eq!(
                EvtIntReportEventAndSourceAsync(0, src_w.as_ptr(), EVENTLOG_INFORMATION_TYPE, 0, 1, null(), 0, 0, null(), null()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(
                EvtIntReportEventAndSourceAsync(0xDEAD_BEEF, src_w.as_ptr(), EVENTLOG_INFORMATION_TYPE, 0, 1, null(), 0, 0, null(), null()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            // Guard-page memory protection checks.
            let region = VirtualAlloc(null_mut(), PAGE_STRIDE * 2, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!region.is_null());
            let guard = (region as *mut u8).add(PAGE_STRIDE);
            let mut old_prot = 0u32;
            assert_eq!(VirtualProtect(guard.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot), TRUE);
            assert_eq!(
                EvtIntReportEventAndSourceAsync(0, guard.cast(), EVENTLOG_ERROR_TYPE, 0, 1, null(), 0, 0, null(), null()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_NOACCESS);
            // SID header valid (1 subauth => 12 bytes) but tail crosses into guard page.
            let tail_sid = guard.sub(8);
            std::ptr::copy_nonoverlapping([1u8, 1, 0, 0, 0, 0, 0, 5].as_ptr(), tail_sid, 8);
            assert_eq!(
                EvtIntReportEventAndSourceAsync(0, src_w.as_ptr(), EVENTLOG_ERROR_TYPE, 0, 1, tail_sid.cast(), 0, 0, null(), null()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_NOACCESS);
            // RawData crossing guard page.
            assert_eq!(
                EvtIntReportEventAndSourceAsync(0, src_w.as_ptr(), EVENTLOG_ERROR_TYPE, 0, 1, null(), 0, 8, null(), guard.sub(4).cast()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_NOACCESS);
            assert_eq!(VirtualFree(region, 0, MEM_RELEASE), TRUE);

            // Set up real process-local ETW session + consumer + registered provider.
            let provider_guid: [u8; 16] = [
                0x37, 0x13, 0x70, 0x01, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa,
                0xbb, 0xcc,
            ];
            let mut reg_handle = 0u64;
            assert_eq!(EventRegister(provider_guid.as_ptr(), null(), null_mut(), &mut reg_handle), ERROR_SUCCESS);
            assert_ne!(reg_handle, 0);

            let sess_name = to_wide_z("Evt137UnitEtwSession");
            let mut props_raw = [0u8; 258];
            let props = props_raw.as_mut_ptr().add(1);
            props.cast::<u32>().write_unaligned(256);
            props.add(44).cast::<u32>().write_unaligned(0x0002_0000);
            props.add(48).cast::<u32>().write_unaligned(64);
            props.add(64).cast::<u32>().write_unaligned(0x100);
            props.add(116).cast::<u32>().write_unaligned(120);
            let mut trace_sess = 0u64;
            assert_eq!(StartTraceW(&mut trace_sess, sess_name.as_ptr(), props), ERROR_SUCCESS);
            assert_eq!(
                EnableTraceEx(provider_guid.as_ptr(), null(), trace_sess, 1, 5, 0, 0, 0, null()),
                ERROR_SUCCESS
            );

            let mut cap = EtwCapture::default();
            let mut log_raw = [0u8; 450];
            let log = log_raw.as_mut_ptr().add(1);
            log.add(8).cast::<LPCWSTR>().write_unaligned(sess_name.as_ptr());
            log.add(28).cast::<u32>().write_unaligned(0x100 | 0x1000_0000);
            log.add(424).cast::<*const ()>().write_unaligned(etw_capture_cb as *const ());
            log.add(440).cast::<*mut EtwCapture>().write_unaligned(&mut cap);
            let reader = OpenTraceW(log);
            assert_ne!(reader, u64::MAX);

            // Odd-aligned inputs: SourceName, valid SID (S-1-5-18), 2 Strings, 5-byte RawData.
            let odd_src = odd_wide_buf(src);
            let valid_sid: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
            let mut odd_sid = [0x55u8; 14];
            odd_sid[1..13].copy_from_slice(&valid_sid);

            let odd_s1 = odd_wide_buf("alpha");
            let odd_s2 = odd_wide_buf("beta");
            let ptrs: [u64; 2] = [
                odd_s1.as_ptr().add(1) as u64,
                odd_s2.as_ptr().add(1) as u64,
            ];
            let mut odd_ptrs = [0x33u8; 18];
            std::ptr::copy_nonoverlapping(ptrs.as_ptr().cast::<u8>(), odd_ptrs.as_mut_ptr().add(1), 16);

            let mut odd_raw = [0x77u8; 7];
            odd_raw[1..6].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF, 0x42]);

            let full_event_id = 0x0002_1371u32;
            assert_eq!(
                EvtIntReportEventAndSourceAsync(
                    reg_handle,
                    odd_src.as_ptr().add(1).cast(),
                    EVENTLOG_WARNING_TYPE,
                    7,
                    full_event_id,
                    odd_sid.as_ptr().add(1).cast(),
                    2,
                    5,
                    odd_ptrs.as_ptr().add(1).cast(),
                    odd_raw.as_ptr().add(1).cast(),
                ),
                TRUE
            );
            assert_eq!(last_error(), ERROR_SUCCESS);

            // Drain ETW session and verify exact retail descriptor + binary payload.
            assert_eq!(EventUnregister(reg_handle), ERROR_SUCCESS);
            assert_eq!(StopTraceW(trace_sess, null(), props), ERROR_SUCCESS);
            assert_eq!(ProcessTrace(&reader, 1, null(), null()), ERROR_SUCCESS);
            assert_eq!(CloseTrace(reader), ERROR_SUCCESS);

            assert_eq!(cap.levels, vec![3]);
            assert_eq!(cap.tasks, vec![7]);
            assert_eq!(cap.keywords, vec![WINEVENT_KEYWORD_CLASSIC]);
            assert_eq!(cap.payloads.len(), 1);
            let p = &cap.payloads[0];
            let time_val = u64::from_le_bytes(p[0..8].try_into().unwrap());
            assert!(time_val > 0);
            assert_eq!(u32::from_le_bytes(p[8..12].try_into().unwrap()), full_event_id);
            let src_len = u16::from_le_bytes(p[12..14].try_into().unwrap()) as usize;
            assert_eq!(src_len, src.len() + 1);
            let mut off = 14 + src_len * 2;
            let got_sid_len = u16::from_le_bytes(p[off..off + 2].try_into().unwrap()) as usize;
            assert_eq!(got_sid_len, 12);
            off += 2;
            assert_eq!(&p[off..off + 12], &valid_sid);
            off += 12;
            let got_num_str = u16::from_le_bytes(p[off..off + 2].try_into().unwrap());
            assert_eq!(got_num_str, 2);
            off += 2;
            let a_bytes: Vec<u8> = to_wide_z("alpha").into_iter().flat_map(u16::to_le_bytes).collect();
            let b_bytes: Vec<u8> = to_wide_z("beta").into_iter().flat_map(u16::to_le_bytes).collect();
            assert_eq!(&p[off..off + a_bytes.len()], a_bytes.as_slice());
            off += a_bytes.len();
            assert_eq!(&p[off..off + b_bytes.len()], b_bytes.as_slice());
            off += b_bytes.len();
            assert_eq!(u32::from_le_bytes(p[off..off + 4].try_into().unwrap()), 5);
            off += 4;
            assert_eq!(&p[off..off + 5], &[0xDE, 0xAD, 0xBE, 0xEF, 0x42]);
            assert_eq!(off + 5, p.len());

            // Verify wevtapi consumers read the exact same event back from the asserted channel.
            let log_h = EvtOpenLog(null_mut(), ch_w.as_ptr(), 1);
            assert!(!log_h.is_null());
            let mut cnt_v = EVT_VARIANT { val: 0, Count: 0, Type: 0 };
            let mut used = 0u32;
            assert_eq!(EvtGetLogInfo(log_h, EVT_LOG_NUMBER_OF_LOG_RECORDS, 16, &mut cnt_v, &mut used), TRUE);
            assert_eq!(cnt_v.val, 1);
            assert_eq!(EvtClose(log_h), TRUE);

            let q = EvtQuery(null_mut(), ch_w.as_ptr(), null(), EVT_QUERY_CHANNEL_PATH);
            assert!(!q.is_null());
            let mut ev: HANDLE = null_mut();
            let mut ret = 0u32;
            assert_eq!(EvtNext(q, 1, &mut ev, 0, 0, &mut ret), TRUE);
            assert_eq!(ret, 1);

            let sys_ctx = EvtCreateRenderContext(0, null(), EVT_RENDER_CONTEXT_SYSTEM);
            assert!(!sys_ctx.is_null());
            let mut rbuf = [0u8; 1024];
            let mut pcount = 0u32;
            assert_eq!(
                EvtRender(sys_ctx, ev, EVT_RENDER_EVENT_VALUES, rbuf.len() as u32, rbuf.as_mut_ptr().cast(), &mut used, &mut pcount),
                TRUE
            );
            assert_eq!(pcount, 18);
            let vars = rbuf.as_ptr().cast::<EVT_VARIANT>();
            assert_eq!(from_wide(vars.add(0).read_unaligned().val as LPCWSTR), src);
            assert_eq!((vars.add(2).read_unaligned().Type, vars.add(2).read_unaligned().val), (EVT_VAR_TYPE_UINT16, 0x1371));
            assert_eq!((vars.add(3).read_unaligned().Type, vars.add(3).read_unaligned().val), (EVT_VAR_TYPE_UINT16, 2));
            assert_eq!(vars.add(4).read_unaligned().val, 3);
            assert_eq!(vars.add(5).read_unaligned().val, 7);
            assert_eq!(from_wide(vars.add(14).read_unaligned().val as LPCWSTR), ch);

            let mut wbuf = [0u16; 256];
            assert_eq!(EvtFormatMessage(null_mut(), ev, 0, 0, null(), EVT_FORMAT_MESSAGE_LEVEL, 256, wbuf.as_mut_ptr(), &mut used), TRUE);
            assert_eq!(from_wide(wbuf.as_ptr()), "Warning");
            assert_eq!(EvtFormatMessage(null_mut(), ev, 0, 0, null(), EVT_FORMAT_MESSAGE_PROVIDER, 256, wbuf.as_mut_ptr(), &mut used), TRUE);
            assert_eq!(from_wide(wbuf.as_ptr()), src);
            assert_eq!(EvtFormatMessage(null_mut(), ev, 0, 0, null(), EVT_FORMAT_MESSAGE_CHANNEL, 256, wbuf.as_mut_ptr(), &mut used), TRUE);
            assert_eq!(from_wide(wbuf.as_ptr()), ch);
            assert_eq!(EvtFormatMessage(null_mut(), ev, 0, 0, null(), EVT_FORMAT_MESSAGE_EVENT, 256, wbuf.as_mut_ptr(), &mut used), TRUE);
            assert_eq!(from_wide(wbuf.as_ptr()), "alpha\nbeta");

            assert_eq!(EvtClose(sys_ctx), TRUE);
            assert_eq!(EvtClose(ev), TRUE);
            assert_eq!(EvtClose(q), TRUE);
            assert_eq!(EvtIntRetractConfig(null_mut(), ch_w.as_ptr(), 0), TRUE);
        }
    }

    #[test]
    fn evt_int_preserves_registry_channel_spelling_and_builtin_protections() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _sandbox = HklmSandbox::new("case_prot");

            // Invalid slash path shapes are rejected.
            for bad in ["/", "/Lead", "Trail/", "Dup//Slash"] {
                let w = to_wide_z(bad);
                assert_eq!(EvtIntAssertConfig(null_mut(), w.as_ptr(), 0), FALSE);
                assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            }

            // Lowercase HKLM path with mixed-case multi-segment channel preserves exact registry spelling.
            let ch_reg = "software\\microsoft\\windows\\currentversion\\winevt\\channels\\Evt137Case/Operational";
            set_reg_sz(ch_reg, Some("OwningPublisher"), "Evt137CaseOwner");
            set_reg_dword(ch_reg, "Type", 1);

            let lower_w = to_wide_z("evt137case/operational");
            assert_eq!(EvtIntAssertConfig(null_mut(), lower_w.as_ptr(), 0), TRUE);
            assert_eq!(last_error(), ERROR_SUCCESS);
            assert!(enum_channels().iter().any(|c| c == "Evt137Case/Operational"));

            let upper_w = to_wide_z("EVT137CASE/OPERATIONAL");
            assert_eq!(EvtIntRetractConfig(null_mut(), upper_w.as_ptr(), 0), TRUE);
            assert!(!enum_channels().iter().any(|c| c.eq_ignore_ascii_case("Evt137Case/Operational")));

            // Built-in channels cannot be overwritten or retracted.
            let sec_w = to_wide_z("Security");
            assert_eq!(EvtIntAssertConfig(null_mut(), sec_w.as_ptr(), 0), FALSE);
            assert_eq!(last_error(), ERROR_ACCESS_DENIED);
            assert_eq!(EvtIntRetractConfig(null_mut(), sec_w.as_ptr(), 0), FALSE);
            assert_eq!(last_error(), ERROR_ACCESS_DENIED);
            assert!(enum_channels().iter().any(|c| c == "Security"));

            // Publisher assertion attempting to claim a built-in channel fails atomically.
            let hijack_guid = "{13701370-dead-beef-0000-111122223333}";
            let hijack_pub = "Evt137HijackPub";
            set_reg_sz(
                &format!("software\\microsoft\\windows\\currentversion\\winevt\\publishers\\{hijack_guid}"),
                None,
                hijack_pub,
            );
            set_reg_sz(
                "software\\microsoft\\windows\\currentversion\\winevt\\channels\\Security",
                Some("OwningPublisher"),
                hijack_guid,
            );
            let hijack_w = to_wide_z(hijack_pub);
            assert_eq!(EvtIntAssertConfig(null_mut(), hijack_w.as_ptr(), 1), FALSE);
            assert_eq!(last_error(), ERROR_ACCESS_DENIED);
            assert!(!enum_publishers().iter().any(|p| p == hijack_pub));
            assert!(enum_channels().iter().any(|c| c == "Security"));
        }
    }

}
