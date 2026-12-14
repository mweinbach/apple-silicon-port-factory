//! Guest-local LAN Manager configuration (`NetConfigGet`/`GetAll`/`Set`),
//! local message alias table (`NetMessageName*`), and read-only views of
//! active guest SCM services (`NetServiceEnum`/`NetServiceGetInfo`).
//!
//! References:
//! - MinGW-w64 `lmconfig.h`, `lmmsg.h`, `lmsvc.h`, `lmsname.h`, `lmerr.h`
//!   (Public Domain)
//! - Wine 12.0-rc2 `include/lmmsg.h` (Copyright 2006 Robert Reif,
//!   LGPL-2.1-or-later) and `dlls/netapi32/netapi32.spec`
//! - Microsoft Learn Win32 Network Management API contracts for
//!   `NetMessageNameAdd`/`Del`/`Enum`/`GetInfo`, `NetConfigGet`/`GetAll`/`Set`,
//!   and `NetServiceEnum`/`NetServiceGetInfo`
//!
//! All state stays strictly inside the running guest process:
//! - `NetConfig*` shares `advapi32`'s in-memory guest registry under
//!   `HKLM\System\CurrentControlSet\Services\<component>\Parameters`
//!   (matching `NetpAllocConfigName`).
//! - `NetMessageName*` shares the guest computer name (`host_computer_name`)
//!   plus a process-local alias list, with no message sending or NetBIOS I/O.
//! - `NetServiceEnum`/`NetServiceGetInfo` read active guest Win32 services
//!   from `advapi32`'s in-memory SCM only; no host services or service control.
//! Remote `servername` targets always fail with `NERR_INVALID_COMPUTER`.

use super::*;
use crate::advapi32::{
    CloseServiceHandle, EnumServicesStatusExW, OpenSCManagerW, RegCloseKey, RegCreateKeyExW,
    RegDeleteValueW, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    SERVICE_STATUS_PROCESS,
};
use crate::misc::mswsock::storage::{read, string, writable};
use crate::strings::{to_wide_z, wupper};
use crate::types::HANDLE;
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};

pub(super) mod typed;

// Error codes from lmerr.h (verified against MinGW-w64 lmerr.h)
const NERR_CFG_COMP_NOT_FOUND: DWORD = NERR_BASE + 46; // 2146
const NERR_CFG_PARAM_NOT_FOUND: DWORD = NERR_BASE + 47; // 2147
const NERR_SERVICE_NOT_INSTALLED: DWORD = NERR_BASE + 84; // 2184
const NERR_BAD_SERVICE_NAME: DWORD = NERR_BASE + 85; // 2185
const NERR_NAME_NOT_FOUND: DWORD = NERR_BASE + 173; // 2273
const NERR_ALREADY_EXISTS: DWORD = NERR_BASE + 176; // 2276
const NERR_TOO_MANY_NAMES: DWORD = NERR_BASE + 177; // 2277
const NERR_DEL_COMPUTER_NAME: DWORD = NERR_BASE + 178; // 2278
const NERR_NOT_LOCAL_NAME: DWORD = NERR_BASE + 185; // 2285

// Registry constants (winreg.h / winnt.h)
const HKEY_LOCAL_MACHINE: usize = 0x8000_0002;
const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_SET_VALUE: u32 = 0x0002;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;
const REG_MULTI_SZ: u32 = 7;

// Message alias constants (lmmsg.h)
const MSGNAME_NOT_FORWARDED: DWORD = 0x00;
const MAX_MESSAGE_NAMES: usize = 256;

// Service status & LM20 mapping constants (winsvc.h / lmsvc.h)
const SC_MANAGER_ENUMERATE_SERVICE: u32 = 0x0004;
const SC_ENUM_PROCESS_INFO: u32 = 0;
const SERVICE_WIN32: u32 = 0x0000_0030;
const SERVICE_ACTIVE: u32 = 0x0000_0001;

const SERVICE_STOPPED: u32 = 1;
const SERVICE_START_PENDING: u32 = 2;
const SERVICE_STOP_PENDING: u32 = 3;
const SERVICE_RUNNING: u32 = 4;
const SERVICE_CONTINUE_PENDING: u32 = 5;
const SERVICE_PAUSE_PENDING: u32 = 6;
const SERVICE_PAUSED: u32 = 7;
const SERVICE_ACCEPT_STOP: u32 = 0x1;
const SERVICE_ACCEPT_PAUSE_CONTINUE: u32 = 0x2;
const ERROR_SERVICE_SPECIFIC_ERROR: u32 = 1066;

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

// ---------------------------------------------------------------------------
// Exact Win64 (LLP64) structures (lmconfig.h / lmmsg.h / lmsvc.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ConfigInfo0 {
    pub cfgi0_key: LPWSTR,
    pub cfgi0_data: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MsgInfo0 {
    pub msgi0_name: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MsgInfo1 {
    pub msgi1_name: LPWSTR,
    pub msgi1_forward_flag: DWORD,
    pub msgi1_forward: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ServiceInfo0 {
    pub svci0_name: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ServiceInfo1 {
    pub svci1_name: LPWSTR,
    pub svci1_status: DWORD,
    pub svci1_code: DWORD,
    pub svci1_pid: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ServiceInfo2 {
    pub svci2_name: LPWSTR,
    pub svci2_status: DWORD,
    pub svci2_code: DWORD,
    pub svci2_pid: DWORD,
    pub svci2_text: LPWSTR,
    pub svci2_specific_error: DWORD,
    pub svci2_display_name: LPWSTR,
}

const _: () = {
    assert!(size_of::<ConfigInfo0>() == 16);
    assert!(offset_of!(ConfigInfo0, cfgi0_data) == 8);
    assert!(size_of::<MsgInfo0>() == 8);
    assert!(size_of::<MsgInfo1>() == 24);
    assert!(offset_of!(MsgInfo1, msgi1_forward_flag) == 8);
    assert!(offset_of!(MsgInfo1, msgi1_forward) == 16);
    assert!(size_of::<ServiceInfo0>() == 8);
    assert!(size_of::<ServiceInfo1>() == 24);
    assert!(offset_of!(ServiceInfo1, svci1_status) == 8);
    assert!(offset_of!(ServiceInfo1, svci1_code) == 12);
    assert!(offset_of!(ServiceInfo1, svci1_pid) == 16);
    assert!(size_of::<ServiceInfo2>() == 48);
    assert!(offset_of!(ServiceInfo2, svci2_status) == 8);
    assert!(offset_of!(ServiceInfo2, svci2_code) == 12);
    assert!(offset_of!(ServiceInfo2, svci2_pid) == 16);
    assert!(offset_of!(ServiceInfo2, svci2_text) == 24);
    assert!(offset_of!(ServiceInfo2, svci2_specific_error) == 32);
    assert!(offset_of!(ServiceInfo2, svci2_display_name) == 40);
};

// ---------------------------------------------------------------------------
// RAII guards to preserve TEB last error and avoid handle leaks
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

// ---------------------------------------------------------------------------
// NetConfigGet / NetConfigGetAll / NetConfigSet (lmconfig.h)
// ---------------------------------------------------------------------------

fn canonical_lm_component(raw: &str) -> &str {
    if raw.eq_ignore_ascii_case("WORKSTATION") {
        "LanmanWorkstation"
    } else if raw.eq_ignore_ascii_case("SERVER") {
        "LanmanServer"
    } else {
        raw
    }
}

unsafe fn parse_component(component: LPCWSTR) -> Result<String, DWORD> {
    if component.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name = string(component.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)?;
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.encode_utf16().count() > 256
        || name
            .chars()
            .any(|c| c < ' ' || matches!(c, '\\' | '/' | '\0'))
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(canonical_lm_component(&name).to_string())
}

unsafe fn parse_param_key(key: LPCWSTR) -> Result<String, DWORD> {
    if key.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name = string(key.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)?;
    if name.is_empty()
        || name.encode_utf16().count() > 256
        || name.chars().any(|c| c < ' ' || matches!(c, '=' | '\0'))
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(name)
}

fn config_reg_subkey(component: &str) -> Vec<u16> {
    to_wide_z(&format!(
        r"System\CurrentControlSet\Services\{component}\Parameters"
    ))
}

fn decode_utf16_z(bytes: &[u8]) -> Result<String, DWORD> {
    if bytes.len() & 1 != 0 {
        return Err(ERROR_INVALID_DATA);
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16(&units).map_err(|_| ERROR_INVALID_DATA)
}

fn format_reg_value(ty: u32, bytes: &[u8]) -> Result<String, DWORD> {
    match ty {
        REG_SZ | REG_EXPAND_SZ => decode_utf16_z(bytes),
        REG_DWORD => {
            if bytes.len() != 4 {
                return Err(ERROR_INVALID_DATA);
            }
            let val = u32::from_le_bytes(bytes.try_into().unwrap());
            Ok(val.to_string())
        }
        REG_MULTI_SZ => {
            if bytes.len() & 1 != 0 {
                return Err(ERROR_INVALID_DATA);
            }
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect();
            let mut parts = Vec::new();
            let mut start = 0usize;
            while start < units.len() {
                let end = units[start..]
                    .iter()
                    .position(|&u| u == 0)
                    .map_or(units.len(), |p| start + p);
                if end == start {
                    break;
                }
                let s = String::from_utf16(&units[start..end]).map_err(|_| ERROR_INVALID_DATA)?;
                parts.push(s);
                start = end + 1;
            }
            Ok(parts.join(" "))
        }
        _ => Err(ERROR_INVALID_DATA),
    }
}

pub unsafe extern "win64" fn NetConfigGet(
    server: LPCWSTR,
    component: LPCWSTR,
    parameter: LPCWSTR,
    bufptr: *mut *mut u8,
) -> DWORD {
    if writable(bufptr, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    if let Err(code) = local_request(server) {
        return code;
    }
    let comp = match parse_component(component) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let param = match parse_param_key(parameter) {
        Ok(p) => p,
        Err(code) => return code,
    };

    let _teb = RestoreLastError::capture();
    let subkey = config_reg_subkey(&comp);
    let mut hkey: HANDLE = null_mut();
    let rc = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE as HANDLE,
        subkey.as_ptr(),
        0,
        KEY_QUERY_VALUE,
        &mut hkey,
    );
    if rc != ERROR_SUCCESS {
        return if rc == ERROR_FILE_NOT_FOUND {
            NERR_CFG_COMP_NOT_FOUND
        } else {
            rc
        };
    }
    let _key_guard = RegKeyGuard(hkey);

    let (ty, data) = match read_parameter(hkey, &param) {
        Ok(value) => value,
        Err(code) => return code,
    };
    let formatted = match format_reg_value(ty, &data) {
        Ok(v) => v,
        Err(code) => return code,
    };
    allocate_name(&formatted, bufptr.cast())
}

unsafe fn read_parameter(hkey: HANDLE, param: &str) -> Result<(u32, Vec<u8>), DWORD> {
    let param_w = to_wide_z(param);
    let mut ty: u32 = 0;
    let mut len: u32 = 0;
    let rc = RegQueryValueExW(hkey, param_w.as_ptr(), null_mut(), &mut ty, null_mut(), &mut len);
    if rc != ERROR_SUCCESS {
        return Err(if rc == ERROR_FILE_NOT_FOUND {
            NERR_CFG_PARAM_NOT_FOUND
        } else {
            rc
        });
    }
    let mut data = Vec::new();
    if data.try_reserve_exact(len as usize).is_err() {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    data.resize(len as usize, 0);
    if len != 0 {
        let rc = RegQueryValueExW(
            hkey,
            param_w.as_ptr(),
            null_mut(),
            &mut ty,
            data.as_mut_ptr(),
            &mut len,
        );
        if rc != ERROR_SUCCESS {
            return Err(if rc == ERROR_FILE_NOT_FOUND {
                NERR_CFG_PARAM_NOT_FOUND
            } else {
                rc
            });
        }
        data.truncate(len as usize);
    }

    Ok((ty, data))
}

pub unsafe extern "win64" fn NetConfigGetAll(
    server: LPCWSTR,
    component: LPCWSTR,
    bufptr: *mut *mut u8,
) -> DWORD {
    if writable(bufptr, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    if let Err(code) = local_request(server) {
        return code;
    }
    let comp = match parse_component(component) {
        Ok(c) => c,
        Err(code) => return code,
    };

    let _teb = RestoreLastError::capture();
    let subkey = config_reg_subkey(&comp);
    let mut hkey: HANDLE = null_mut();
    let rc = RegOpenKeyExW(
        HKEY_LOCAL_MACHINE as HANDLE,
        subkey.as_ptr(),
        0,
        KEY_QUERY_VALUE,
        &mut hkey,
    );
    if rc != ERROR_SUCCESS {
        return if rc == ERROR_FILE_NOT_FOUND {
            NERR_CFG_COMP_NOT_FOUND
        } else {
            rc
        };
    }
    let _key_guard = RegKeyGuard(hkey);

    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut idx: u32 = 0;
    loop {
        let mut name_cap: usize = 512;
        let mut name_buf: Vec<u16>;
        let mut name_len: u32;
        let mut ty: u32 = 0;
        let mut data_len: u32 = 0;
        loop {
            name_buf = vec![0u16; name_cap];
            name_len = name_cap as u32;
            let rc = RegEnumValueW(
                hkey,
                idx,
                name_buf.as_mut_ptr(),
                &mut name_len,
                null_mut(),
                &mut ty,
                null_mut(),
                &mut data_len,
            );
            if rc == ERROR_NO_MORE_ITEMS {
                name_len = u32::MAX;
                break;
            }
            if rc == ERROR_MORE_DATA && name_cap < 32_768 {
                name_cap *= 2;
                continue;
            }
            if rc != ERROR_SUCCESS {
                return rc;
            }
            break;
        }
        if name_len == u32::MAX {
            break;
        }
        let mut data = Vec::new();
        if data_len != 0 {
            if data.try_reserve_exact(data_len as usize).is_err() {
                return ERROR_NOT_ENOUGH_MEMORY;
            }
            data.resize(data_len as usize, 0);
            let mut reread_name_len = name_buf.len() as u32;
            let rc = RegEnumValueW(
                hkey,
                idx,
                name_buf.as_mut_ptr(),
                &mut reread_name_len,
                null_mut(),
                &mut ty,
                data.as_mut_ptr(),
                &mut data_len,
            );
            if rc != ERROR_SUCCESS {
                return rc;
            }
            data.truncate(data_len as usize);
            name_len = reread_name_len;
        }
        let key_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        if !key_name.is_empty() {
            if let Ok(value) = format_reg_value(ty, &data) {
                pairs.push((key_name, value));
            }
        }
        idx = idx.saturating_add(1);
    }

    // Double-NUL-terminated list of `key=value\0` UTF-16LE entries.
    let mut units: Vec<u16> = Vec::new();
    for (k, v) in &pairs {
        units.extend(k.encode_utf16());
        units.push(u16::from(b'='));
        units.extend(v.encode_utf16());
        units.push(0);
    }
    if units.is_empty() {
        units.push(0);
    }
    units.push(0);

    let Some(byte_len) = units.len().checked_mul(2).and_then(|n| DWORD::try_from(n).ok()) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    let mut raw: LPVOID = null_mut();
    let status = NetApiBufferAllocate(byte_len, &mut raw);
    if status != NERR_SUCCESS {
        return status;
    }
    let dst = raw.cast::<u16>();
    for (i, unit) in units.into_iter().enumerate() {
        dst.add(i).write_unaligned(unit);
    }
    bufptr.write_unaligned(raw.cast());
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetConfigSet(
    server: LPCWSTR,
    reserved1: LPCWSTR,
    component: LPCWSTR,
    level: DWORD,
    reserved2: DWORD,
    buf: *const u8,
    reserved3: DWORD,
) -> DWORD {
    if !reserved1.is_null() || reserved2 != 0 || reserved3 != 0 || buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(server) {
        return code;
    }
    let comp = match parse_component(component) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let Ok(info) = read(buf.cast::<ConfigInfo0>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    let key = match parse_param_key(info.cfgi0_key) {
        Ok(k) => k,
        Err(code) => return code,
    };
    let value = if info.cfgi0_data.is_null() {
        None
    } else {
        match string(info.cfgi0_data.cast(), true) {
            Ok(v) => Some(v),
            Err(_) => return ERROR_INVALID_PARAMETER,
        }
    };

    let _teb = RestoreLastError::capture();
    let subkey = config_reg_subkey(&comp);
    let key_w = to_wide_z(&key);

    match value {
        None => {
            let mut hkey: HANDLE = null_mut();
            let rc = RegOpenKeyExW(
                HKEY_LOCAL_MACHINE as HANDLE,
                subkey.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut hkey,
            );
            if rc != ERROR_SUCCESS {
                return if rc == ERROR_FILE_NOT_FOUND {
                    NERR_CFG_COMP_NOT_FOUND
                } else {
                    rc
                };
            }
            let _key_guard = RegKeyGuard(hkey);
            let rc = RegDeleteValueW(hkey, key_w.as_ptr());
            if rc == ERROR_FILE_NOT_FOUND {
                NERR_CFG_PARAM_NOT_FOUND
            } else {
                rc
            }
        }
        Some(data) => {
            let mut hkey: HANDLE = null_mut();
            let rc = RegCreateKeyExW(
                HKEY_LOCAL_MACHINE as HANDLE,
                subkey.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_SET_VALUE,
                null_mut(),
                &mut hkey,
                null_mut(),
            );
            if rc != ERROR_SUCCESS {
                return rc;
            }
            let _key_guard = RegKeyGuard(hkey);
            let wide_val = to_wide_z(&data);
            let bytes: Vec<u8> = wide_val.iter().flat_map(|u| u.to_le_bytes()).collect();
            let Ok(byte_len) = u32::try_from(bytes.len()) else {
                return ERROR_NOT_ENOUGH_MEMORY;
            };
            RegSetValueExW(hkey, key_w.as_ptr(), 0, REG_SZ, bytes.as_ptr(), byte_len)
        }
    }
}

// ---------------------------------------------------------------------------
// NetMessageNameAdd / Del / Enum / GetInfo (lmmsg.h)
// ---------------------------------------------------------------------------

static MESSAGE_NAMES: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn local_computer_message_name() -> String {
    let comp = host_computer_name();
    let units: Vec<u16> = comp.encode_utf16().take(15).map(wupper).collect();
    String::from_utf16_lossy(&units)
}

unsafe fn validate_message_name(msgname: LPCWSTR) -> Result<String, DWORD> {
    if msgname.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let raw = string(msgname.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let wide = to_wide_z(&raw);
    let units = checked_name(wide.as_ptr(), NAMETYPE_MESSAGE)?;
    if units.contains(&u16::from(b'*')) {
        return Err(ERROR_INVALID_NAME);
    }
    let upper: Vec<u16> = units.into_iter().map(wupper).collect();
    String::from_utf16(&upper).map_err(|_| ERROR_INVALID_NAME)
}

fn snapshot_message_names() -> Vec<String> {
    let comp = local_computer_message_name();
    let added = MESSAGE_NAMES.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = Vec::with_capacity(1 + added.len());
    if !comp.is_empty() {
        all.push(comp);
    }
    all.extend(added.iter().cloned());
    all
}

unsafe fn pack_msg_entries(level: DWORD, names: &[String], bufptr: *mut *mut u8) -> DWORD {
    let width = if level == 0 {
        size_of::<MsgInfo0>()
    } else {
        size_of::<MsgInfo1>()
    };
    let header_bytes = match names.len().checked_mul(width) {
        Some(n) => n,
        None => return ERROR_NOT_ENOUGH_MEMORY,
    };
    let mut total_bytes = header_bytes;
    for name in names {
        total_bytes = match total_bytes.checked_add(wstr_bytes(name)) {
            Some(n) => n,
            None => return ERROR_NOT_ENOUGH_MEMORY,
        };
    }
    let mut p = match NetBufPacker::alloc(total_bytes, header_bytes) {
        Ok(p) => p,
        Err(code) => return code,
    };
    for (i, name) in names.iter().enumerate() {
        let name_ptr = p.push_wstr(name);
        if level == 0 {
            p.base()
                .add(i * width)
                .cast::<MsgInfo0>()
                .write_unaligned(MsgInfo0 {
                    msgi0_name: name_ptr,
                });
        } else {
            p.base()
                .add(i * width)
                .cast::<MsgInfo1>()
                .write_unaligned(MsgInfo1 {
                    msgi1_name: name_ptr,
                    msgi1_forward_flag: MSGNAME_NOT_FORWARDED,
                    msgi1_forward: null_mut(),
                });
        }
    }
    p.publish(bufptr)
}

pub unsafe extern "win64" fn NetMessageNameAdd(servername: LPCWSTR, msgname: LPCWSTR) -> DWORD {
    if let Err(code) = local_request(servername) {
        return code;
    }
    let name = match validate_message_name(msgname) {
        Ok(n) => n,
        Err(code) => return code,
    };
    let comp = local_computer_message_name();
    if accounts::compare(&comp, &name).is_eq() {
        return NERR_ALREADY_EXISTS;
    }
    let mut names = MESSAGE_NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if names.iter().any(|n| accounts::compare(n, &name).is_eq()) {
        return NERR_ALREADY_EXISTS;
    }
    if names.len() >= MAX_MESSAGE_NAMES {
        return NERR_TOO_MANY_NAMES;
    }
    if names.try_reserve(1).is_err() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    names.push(name);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetMessageNameDel(servername: LPCWSTR, msgname: LPCWSTR) -> DWORD {
    if let Err(code) = local_request(servername) {
        return code;
    }
    let name = match validate_message_name(msgname) {
        Ok(n) => n,
        Err(code) => return code,
    };
    let comp = local_computer_message_name();
    if accounts::compare(&comp, &name).is_eq() {
        return NERR_DEL_COMPUTER_NAME;
    }
    let mut names = MESSAGE_NAMES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(pos) = names.iter().position(|n| accounts::compare(n, &name).is_eq()) else {
        return NERR_NOT_LOCAL_NAME;
    };
    names.remove(pos);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetMessageNameGetInfo(
    servername: LPCWSTR,
    msgname: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if writable(bufptr, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    if level > 1 {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let name = match validate_message_name(msgname) {
        Ok(n) => n,
        Err(code) => return code,
    };
    let all = snapshot_message_names();
    let Some(found) = all.into_iter().find(|n| accounts::compare(n, &name).is_eq()) else {
        return NERR_NAME_NOT_FOUND;
    };
    pack_msg_entries(level, &[found], bufptr)
}

pub unsafe extern "win64" fn NetMessageNameEnum(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut DWORD,
) -> DWORD {
    if writable(bufptr, 1).is_err()
        || writable(entriesread, 1).is_err()
        || writable(totalentries, 1).is_err()
        || (!resume_handle.is_null() && writable(resume_handle, 1).is_err())
    {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    entriesread.write_unaligned(0);
    totalentries.write_unaligned(0);
    if level > 1 {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let start = if resume_handle.is_null() {
        0usize
    } else {
        resume_handle.read_unaligned() as usize
    };
    let rows = snapshot_message_names();
    if start >= rows.len() {
        if !resume_handle.is_null() {
            resume_handle.write_unaligned(0);
        }
        return NERR_SUCCESS;
    }
    let slice = &rows[start..];
    let remaining = slice.len() as DWORD;
    let width = if level == 0 {
        size_of::<MsgInfo0>()
    } else {
        size_of::<MsgInfo1>()
    };
    let mut bytes = 0usize;
    let mut count = 0usize;
    for name in slice {
        let Some(next) = bytes
            .checked_add(width)
            .and_then(|v| v.checked_add(wstr_bytes(name)))
        else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        if prefmaxlen != MAX_PREFERRED_LENGTH && next > prefmaxlen as usize {
            break;
        }
        bytes = next;
        count += 1;
    }
    totalentries.write_unaligned(remaining);
    if count == 0 {
        return NERR_BUF_TOO_SMALL;
    }
    let status = pack_msg_entries(level, &slice[..count], bufptr);
    if status != NERR_SUCCESS {
        return status;
    }
    entriesread.write_unaligned(count as DWORD);
    let more = start + count < rows.len();
    if !resume_handle.is_null() {
        resume_handle.write_unaligned(if more { (start + count) as DWORD } else { 0 });
    }
    if more {
        ERROR_MORE_DATA
    } else {
        NERR_SUCCESS
    }
}

// ---------------------------------------------------------------------------
// NetServiceEnum / NetServiceGetInfo (lmsvc.h — read-only over guest SCM)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct GuestService {
    name: String,
    display_name: String,
    lm_status: DWORD,
    lm_code: DWORD,
    pid: DWORD,
    specific_error: DWORD,
}

fn map_service_status(ssp: &SERVICE_STATUS_PROCESS) -> (DWORD, DWORD, DWORD) {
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

unsafe fn snapshot_active_guest_services() -> Result<Vec<GuestService>, DWORD> {
    const ENUM_STRIDE: usize = 56; // sizeof(ENUM_SERVICE_STATUS_PROCESSW) on Win64
    let _teb = RestoreLastError::capture();
    let scm = OpenSCManagerW(null(), null(), SC_MANAGER_ENUMERATE_SERVICE);
    if scm.is_null() {
        return Err(crate::teb::last_error());
    }
    let _scm_guard = ScmGuard(scm);

    let mut out = Vec::new();
    let mut resume: u32 = 0;
    for _ in 0..1024 {
        let mut needed: u32 = 0;
        let mut returned: u32 = 0;
        let ok = EnumServicesStatusExW(
            scm,
            SC_ENUM_PROCESS_INFO,
            SERVICE_WIN32,
            SERVICE_ACTIVE,
            null_mut(),
            0,
            &mut needed,
            &mut returned,
            &mut resume,
            null(),
        );
        if ok != 0 {
            break;
        }
        let err = crate::teb::last_error();
        if err != ERROR_MORE_DATA || needed == 0 {
            return Err(err);
        }
        let cap = (needed as usize).min(256 * 1024);
        let mut buf = Vec::new();
        if buf.try_reserve_exact(cap).is_err() {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        buf.resize(cap, 0u8);
        let ok = EnumServicesStatusExW(
            scm,
            SC_ENUM_PROCESS_INFO,
            SERVICE_WIN32,
            SERVICE_ACTIVE,
            buf.as_mut_ptr(),
            cap as u32,
            &mut needed,
            &mut returned,
            &mut resume,
            null(),
        );
        let err = if ok == 0 {
            crate::teb::last_error()
        } else {
            ERROR_SUCCESS
        };
        if ok == 0 && err != ERROR_MORE_DATA {
            return Err(err);
        }
        for i in 0..returned as usize {
            let rec = buf.as_ptr().add(i * ENUM_STRIDE);
            let name_ptr = rec.cast::<LPWSTR>().read_unaligned();
            let disp_ptr = rec.add(8).cast::<LPWSTR>().read_unaligned();
            let ssp = rec.add(16).cast::<SERVICE_STATUS_PROCESS>().read_unaligned();
            let name = read_wide_z(name_ptr, 256);
            let display_name = if disp_ptr.is_null() {
                name.clone()
            } else {
                let d = read_wide_z(disp_ptr, 256);
                if d.is_empty() {
                    name.clone()
                } else {
                    d
                }
            };
            let (lm_status, lm_code, specific_error) = map_service_status(&ssp);
            out.push(GuestService {
                name,
                display_name,
                lm_status,
                lm_code,
                pid: ssp.dwProcessId,
                specific_error,
            });
        }
        if ok != 0 || resume == 0 || returned == 0 {
            break;
        }
    }
    Ok(out)
}

fn service_entry_bytes(level: DWORD, svc: &GuestService) -> Option<usize> {
    match level {
        0 => size_of::<ServiceInfo0>().checked_add(wstr_bytes(&svc.name)),
        1 => size_of::<ServiceInfo1>().checked_add(wstr_bytes(&svc.name)),
        2 => size_of::<ServiceInfo2>()
            .checked_add(wstr_bytes(&svc.name))
            .and_then(|v| v.checked_add(wstr_bytes("")))
            .and_then(|v| v.checked_add(wstr_bytes(&svc.display_name))),
        _ => None,
    }
}

unsafe fn pack_service_entries(
    level: DWORD,
    services: &[GuestService],
    bufptr: *mut *mut u8,
) -> DWORD {
    let width = match level {
        0 => size_of::<ServiceInfo0>(),
        1 => size_of::<ServiceInfo1>(),
        2 => size_of::<ServiceInfo2>(),
        _ => return ERROR_INVALID_LEVEL,
    };
    let Some(header_bytes) = services.len().checked_mul(width) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    let mut total_bytes = 0usize;
    for svc in services {
        total_bytes = match service_entry_bytes(level, svc).and_then(|n| total_bytes.checked_add(n))
        {
            Some(n) => n,
            None => return ERROR_NOT_ENOUGH_MEMORY,
        };
    }
    let mut p = match NetBufPacker::alloc(total_bytes, header_bytes) {
        Ok(p) => p,
        Err(code) => return code,
    };
    for (i, svc) in services.iter().enumerate() {
        let name_ptr = p.push_wstr(&svc.name);
        match level {
            0 => {
                p.base()
                    .add(i * width)
                    .cast::<ServiceInfo0>()
                    .write_unaligned(ServiceInfo0 {
                        svci0_name: name_ptr,
                    });
            }
            1 => {
                p.base()
                    .add(i * width)
                    .cast::<ServiceInfo1>()
                    .write_unaligned(ServiceInfo1 {
                        svci1_name: name_ptr,
                        svci1_status: svc.lm_status,
                        svci1_code: svc.lm_code,
                        svci1_pid: svc.pid,
                    });
            }
            2 => {
                let text_ptr = p.push_wstr("");
                let disp_ptr = p.push_wstr(&svc.display_name);
                p.base()
                    .add(i * width)
                    .cast::<ServiceInfo2>()
                    .write_unaligned(ServiceInfo2 {
                        svci2_name: name_ptr,
                        svci2_status: svc.lm_status,
                        svci2_code: svc.lm_code,
                        svci2_pid: svc.pid,
                        svci2_text: text_ptr,
                        svci2_specific_error: svc.specific_error,
                        svci2_display_name: disp_ptr,
                    });
            }
            _ => return ERROR_INVALID_LEVEL,
        }
    }
    p.publish(bufptr)
}

pub unsafe extern "win64" fn NetServiceEnum(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut DWORD,
) -> DWORD {
    if writable(bufptr, 1).is_err()
        || writable(entriesread, 1).is_err()
        || writable(totalentries, 1).is_err()
        || (!resume_handle.is_null() && writable(resume_handle, 1).is_err())
    {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    entriesread.write_unaligned(0);
    totalentries.write_unaligned(0);
    if level > 2 {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let start = if resume_handle.is_null() {
        0usize
    } else {
        resume_handle.read_unaligned() as usize
    };
    let rows = match snapshot_active_guest_services() {
        Ok(rows) => rows,
        Err(code) => return code,
    };
    if start >= rows.len() {
        if !resume_handle.is_null() {
            resume_handle.write_unaligned(0);
        }
        return NERR_SUCCESS;
    }
    let slice = &rows[start..];
    let remaining = slice.len() as DWORD;
    let mut bytes = 0usize;
    let mut count = 0usize;
    for svc in slice {
        let Some(next) = service_entry_bytes(level, svc).and_then(|n| bytes.checked_add(n)) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        if prefmaxlen != MAX_PREFERRED_LENGTH && next > prefmaxlen as usize {
            break;
        }
        bytes = next;
        count += 1;
    }
    totalentries.write_unaligned(remaining);
    if count == 0 {
        return NERR_BUF_TOO_SMALL;
    }
    let status = pack_service_entries(level, &slice[..count], bufptr);
    if status != NERR_SUCCESS {
        return status;
    }
    entriesread.write_unaligned(count as DWORD);
    let more = start + count < rows.len();
    if !resume_handle.is_null() {
        resume_handle.write_unaligned(if more { (start + count) as DWORD } else { 0 });
    }
    if more {
        ERROR_MORE_DATA
    } else {
        NERR_SUCCESS
    }
}

pub unsafe extern "win64" fn NetServiceGetInfo(
    servername: LPCWSTR,
    service: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if writable(bufptr, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    if level > 2 {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    if service.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(requested) = string(service.cast(), true) else {
        return ERROR_INVALID_PARAMETER;
    };
    if requested.is_empty()
        || requested.encode_utf16().count() > 256
        || requested
            .chars()
            .any(|c| c < ' ' || matches!(c, '\\' | '/' | '\0'))
    {
        return NERR_BAD_SERVICE_NAME;
    }
    let rows = match snapshot_active_guest_services() {
        Ok(rows) => rows,
        Err(code) => return code,
    };
    let canonical = canonical_lm_component(&requested);
    let found = rows
        .iter()
        .find(|s| accounts::compare(&s.name, &requested).is_eq())
        .or_else(|| {
            rows.iter()
                .find(|s| accounts::compare(&s.name, canonical).is_eq())
        })
        .or_else(|| {
            rows.iter()
                .find(|s| accounts::compare(&s.display_name, &requested).is_eq())
        });
    let Some(svc) = found else {
        return NERR_SERVICE_NOT_INSTALLED;
    };
    pack_service_entries(level, std::slice::from_ref(svc), bufptr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        CreateServiceW, DeleteService, RegDeleteTreeW, RegisterServiceCtrlHandlerW,
        SetServiceStatus, SERVICE_STATUS,
    };

    unsafe fn parse_multi_sz(buf: *const u8) -> Vec<String> {
        let mut out = Vec::new();
        let mut p = buf.cast::<u16>();
        loop {
            let mut units = Vec::new();
            loop {
                let u = p.read_unaligned();
                p = p.add(1);
                if u == 0 {
                    break;
                }
                units.push(u);
            }
            if units.is_empty() {
                break;
            }
            out.push(String::from_utf16_lossy(&units));
        }
        out
    }

    #[test]
    fn netconfig_shares_guest_registry_and_rejects_remote_or_invalid_inputs() {
        unsafe {
            let comp = to_wide_z("SynthNetCfgComp");
            let key_a = to_wide_z("AlphaKey");
            let key_b = to_wide_z("BetaKey");
            let val_a = to_wide_z("AlphaValue");
            let val_b = to_wide_z("BetaValue");
            let remote = to_wide_z(r"\\remote.invalid");

            let mut out: *mut u8 = std::ptr::dangling_mut();
            assert_eq!(
                NetConfigGet(remote.as_ptr(), comp.as_ptr(), key_a.as_ptr(), &mut out),
                NERR_INVALID_COMPUTER
            );
            assert!(out.is_null());
            assert_eq!(
                NetConfigGet(null(), comp.as_ptr(), key_a.as_ptr(), &mut out),
                NERR_CFG_COMP_NOT_FOUND
            );
            assert_eq!(
                NetConfigGetAll(null(), comp.as_ptr(), &mut out),
                NERR_CFG_COMP_NOT_FOUND
            );

            // Unaligned CONFIG_INFO_0 input with guard sentinels
            let mut odd_cfg = [0x66u8; 18];
            let mut k_a = key_a.clone();
            let mut v_a = val_a.clone();
            odd_cfg.as_mut_ptr().add(1).cast::<ConfigInfo0>().write_unaligned(ConfigInfo0 {
                cfgi0_key: k_a.as_mut_ptr(),
                cfgi0_data: v_a.as_mut_ptr(),
            });
            assert_eq!(
                NetConfigSet(null(), null(), comp.as_ptr(), 1, 0, odd_cfg.as_ptr().add(1), 0),
                ERROR_INVALID_LEVEL
            );
            assert_eq!(
                NetConfigSet(
                    remote.as_ptr(),
                    null(),
                    comp.as_ptr(),
                    0,
                    0,
                    odd_cfg.as_ptr().add(1),
                    0
                ),
                NERR_INVALID_COMPUTER
            );
            assert_eq!(
                NetConfigSet(null(), null(), comp.as_ptr(), 0, 1, odd_cfg.as_ptr().add(1), 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetConfigSet(null(), null(), comp.as_ptr(), 0, 0, odd_cfg.as_ptr().add(1), 0),
                NERR_SUCCESS
            );
            assert_eq!((odd_cfg[0], odd_cfg[17]), (0x66, 0x66));

            // Write a REG_DWORD directly through advapi32 to verify shared guest registry
            let subkey = config_reg_subkey("SynthNetCfgComp");
            let mut hkey: HANDLE = null_mut();
            assert_eq!(
                RegOpenKeyExW(
                    HKEY_LOCAL_MACHINE as HANDLE,
                    subkey.as_ptr(),
                    0,
                    KEY_SET_VALUE | KEY_QUERY_VALUE,
                    &mut hkey
                ),
                ERROR_SUCCESS
            );
            let dw_name = to_wide_z("TimeoutSec");
            let dw_val: u32 = 42;
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    dw_name.as_ptr(),
                    0,
                    REG_DWORD,
                    (&raw const dw_val).cast(),
                    4
                ),
                ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(hkey), ERROR_SUCCESS);

            // Second string entry via NetConfigSet
            let mut k_b = key_b.clone();
            let mut v_b = val_b.clone();
            let cfg_b = ConfigInfo0 {
                cfgi0_key: k_b.as_mut_ptr(),
                cfgi0_data: v_b.as_mut_ptr(),
            };
            assert_eq!(
                NetConfigSet(null(), null(), comp.as_ptr(), 0, 0, (&raw const cfg_b).cast(), 0),
                NERR_SUCCESS
            );

            // NetConfigGet reads both NetConfigSet and direct guest registry values
            assert_eq!(
                NetConfigGet(null(), comp.as_ptr(), key_a.as_ptr(), &mut out),
                NERR_SUCCESS
            );
            assert_eq!(read_wide_z(out.cast(), 64), "AlphaValue");
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            assert_eq!(
                NetConfigGet(null(), comp.as_ptr(), dw_name.as_ptr(), &mut out),
                NERR_SUCCESS
            );
            assert_eq!(read_wide_z(out.cast(), 64), "42");
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            let missing = to_wide_z("MissingParam");
            assert_eq!(
                NetConfigGet(null(), comp.as_ptr(), missing.as_ptr(), &mut out),
                NERR_CFG_PARAM_NOT_FOUND
            );
            assert!(out.is_null());

            // NetConfigGetAll returns double-NUL-terminated key=value list
            assert_eq!(NetConfigGetAll(null(), comp.as_ptr(), &mut out), NERR_SUCCESS);
            let entries = parse_multi_sz(out);
            assert!(entries.iter().any(|e| e == "AlphaKey=AlphaValue"));
            assert!(entries.iter().any(|e| e == "BetaKey=BetaValue"));
            assert!(entries.iter().any(|e| e == "TimeoutSec=42"));
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // Delete via cfgi0_data == NULL and clean up
            for del_k in [&key_a, &key_b, &dw_name] {
                let mut k_mut = del_k.clone();
                let del_cfg = ConfigInfo0 {
                    cfgi0_key: k_mut.as_mut_ptr(),
                    cfgi0_data: null_mut(),
                };
                assert_eq!(
                    NetConfigSet(
                        null(),
                        null(),
                        comp.as_ptr(),
                        0,
                        0,
                        (&raw const del_cfg).cast(),
                        0
                    ),
                    NERR_SUCCESS
                );
            }
            let mut k_mut = key_a.clone();
            let del_again = ConfigInfo0 {
                cfgi0_key: k_mut.as_mut_ptr(),
                cfgi0_data: null_mut(),
            };
            assert_eq!(
                NetConfigSet(
                    null(),
                    null(),
                    comp.as_ptr(),
                    0,
                    0,
                    (&raw const del_again).cast(),
                    0
                ),
                NERR_CFG_PARAM_NOT_FOUND
            );

            // Clean up synthetic test key
            let tree = to_wide_z(r"System\CurrentControlSet\Services\SynthNetCfgComp");
            assert_eq!(
                RegDeleteTreeW(HKEY_LOCAL_MACHINE as HANDLE, tree.as_ptr()),
                ERROR_SUCCESS
            );
        }
    }

    #[test]
    fn service_status_mapping_covers_pending_paused_and_exit_codes() {
        let pending = SERVICE_STATUS_PROCESS {
            dwServiceType: 0x10,
            dwCurrentState: SERVICE_START_PENDING,
            dwControlsAccepted: 0,
            dwWin32ExitCode: 0,
            dwServiceSpecificExitCode: 0,
            dwCheckPoint: 7,
            dwWaitHint: 2500, // 25 tenths
            dwProcessId: 1234,
            dwServiceFlags: 0,
        };
        let (st, code, spec) = map_service_status(&pending);
        assert_eq!(st, LM_SERVICE_INSTALL_PENDING);
        assert_eq!(code, SERVICE_CCP_QUERY_HINT | 7 | (25 << 8));
        assert_eq!(spec, 0);

        let paused_err = SERVICE_STATUS_PROCESS {
            dwServiceType: 0x10,
            dwCurrentState: SERVICE_PAUSED,
            dwControlsAccepted: SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_PAUSE_CONTINUE,
            dwWin32ExitCode: ERROR_SERVICE_SPECIFIC_ERROR,
            dwServiceSpecificExitCode: 77,
            dwCheckPoint: 0,
            dwWaitHint: 0,
            dwProcessId: 1234,
            dwServiceFlags: 0,
        };
        let (st, code, spec) = map_service_status(&paused_err);
        assert_eq!(
            st,
            LM_SERVICE_INSTALLED
                | LM20_SERVICE_PAUSED
                | LM_SERVICE_UNINSTALLABLE
                | LM_SERVICE_PAUSABLE
        );
        assert_eq!(code, SERVICE_UIC_SYSTEM << 16);
        assert_eq!(spec, 77);
    }

    #[test]
    fn message_names_manage_local_aliases_with_paging_and_computer_name_protection() {
        unsafe {
            let alias1 = to_wide_z("msg_alpha");
            let alias1_upper = to_wide_z("MSG_ALPHA");
            let alias2 = to_wide_z("msg_beta");
            let too_long = to_wide_z("NAME_EXCEEDS_15_CHARS");
            let wildcard = to_wide_z("BAD*ALIAS");
            let remote = to_wide_z(r"\\remote.invalid");
            let comp = to_wide_z(&local_computer_message_name());

            assert_eq!(
                NetMessageNameAdd(remote.as_ptr(), alias1.as_ptr()),
                NERR_INVALID_COMPUTER
            );
            assert_eq!(
                NetMessageNameAdd(null(), too_long.as_ptr()),
                ERROR_INVALID_NAME
            );
            assert_eq!(
                NetMessageNameAdd(null(), wildcard.as_ptr()),
                ERROR_INVALID_NAME
            );
            assert_eq!(
                NetMessageNameAdd(null(), comp.as_ptr()),
                NERR_ALREADY_EXISTS
            );
            assert_eq!(
                NetMessageNameDel(null(), comp.as_ptr()),
                NERR_DEL_COMPUTER_NAME
            );

            assert_eq!(NetMessageNameAdd(null(), alias1.as_ptr()), NERR_SUCCESS);
            assert_eq!(
                NetMessageNameAdd(null(), alias1_upper.as_ptr()),
                NERR_ALREADY_EXISTS
            );
            assert_eq!(NetMessageNameAdd(null(), alias2.as_ptr()), NERR_SUCCESS);

            // GetInfo levels 0, 1, and invalid level
            let mut out: *mut u8 = null_mut();
            assert_eq!(
                NetMessageNameGetInfo(null(), alias1.as_ptr(), 2, &mut out),
                ERROR_INVALID_LEVEL
            );
            assert_eq!(
                NetMessageNameGetInfo(null(), alias1.as_ptr(), 1, &mut out),
                NERR_SUCCESS
            );
            let info1 = out.cast::<MsgInfo1>().read_unaligned();
            assert_eq!(read_wide_z(info1.msgi1_name, 32), "MSG_ALPHA");
            assert_eq!(info1.msgi1_forward_flag, MSGNAME_NOT_FORWARDED);
            assert!(info1.msgi1_forward.is_null());
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // Enum paging with unaligned output slots
            let mut odd_resume = [0x99u8; 6];
            let resume_ptr = odd_resume.as_mut_ptr().add(1).cast::<DWORD>();
            resume_ptr.write_unaligned(0);
            let mut read_cnt = 0;
            let mut total = 0;
            assert_eq!(
                NetMessageNameEnum(
                    null(),
                    1,
                    &mut out,
                    8,
                    &mut read_cnt,
                    &mut total,
                    resume_ptr
                ),
                NERR_BUF_TOO_SMALL
            );
            assert!(out.is_null() && read_cnt == 0 && total >= 3);

            // Multi-page enumeration via ERROR_MORE_DATA + resume_handle
            let first_page_cap = (size_of::<MsgInfo0>() + wstr_bytes(&local_computer_message_name())) as DWORD;
            assert_eq!(
                NetMessageNameEnum(
                    null(),
                    0,
                    &mut out,
                    first_page_cap,
                    &mut read_cnt,
                    &mut total,
                    resume_ptr
                ),
                ERROR_MORE_DATA
            );
            assert!(read_cnt == 1 && total >= 3 && resume_ptr.read_unaligned() == 1);
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);
            assert_eq!(
                NetMessageNameEnum(
                    null(),
                    0,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_cnt,
                    &mut total,
                    resume_ptr
                ),
                NERR_SUCCESS
            );
            assert!(read_cnt >= 2 && read_cnt == total && resume_ptr.read_unaligned() == 0);
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            assert_eq!(
                NetMessageNameEnum(
                    null(),
                    0,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_cnt,
                    &mut total,
                    resume_ptr
                ),
                NERR_SUCCESS
            );
            assert_eq!(read_cnt, total);
            assert!(read_cnt >= 3 && resume_ptr.read_unaligned() == 0);
            let found_alpha = (0..read_cnt as usize).any(|i| {
                let row = out.cast::<MsgInfo0>().add(i).read_unaligned();
                read_wide_z(row.msgi0_name, 32) == "MSG_ALPHA"
            });
            assert!(found_alpha);
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);
            assert_eq!((odd_resume[0], odd_resume[5]), (0x99, 0x99));

            assert_eq!(NetMessageNameDel(null(), alias1.as_ptr()), NERR_SUCCESS);
            assert_eq!(
                NetMessageNameDel(null(), alias1.as_ptr()),
                NERR_NOT_LOCAL_NAME
            );
            assert_eq!(
                NetMessageNameGetInfo(null(), alias1.as_ptr(), 0, &mut out),
                NERR_NAME_NOT_FOUND
            );
            assert_eq!(NetMessageNameDel(null(), alias2.as_ptr()), NERR_SUCCESS);
        }
    }

    #[test]
    fn netservice_enum_and_getinfo_reflect_active_guest_scm_services_only() {
        unsafe {
            let scm = OpenSCManagerW(null(), null(), 0x000F_003F);
            assert!(!scm.is_null());
            let svc_name = to_wide_z("SynthNetSvcQuery");
            let svc_disp = to_wide_z("Synthetic Net Service");
            let bin_path = to_wide_z(r"C:\Local\synthsvc.exe");
            let svc = CreateServiceW(
                scm,
                svc_name.as_ptr(),
                svc_disp.as_ptr(),
                0x000F_01FF,
                0x10,
                3,
                1,
                bin_path.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
            );
            assert!(!svc.is_null());

            // Stopped guest service is not reported as installed/active
            let mut out: *mut u8 = null_mut();
            let remote = to_wide_z(r"\\remote.invalid");
            assert_eq!(
                NetServiceGetInfo(remote.as_ptr(), svc_name.as_ptr(), 2, &mut out),
                NERR_INVALID_COMPUTER
            );
            assert_eq!(
                NetServiceGetInfo(null(), svc_name.as_ptr(), 2, &mut out),
                NERR_SERVICE_NOT_INSTALLED
            );

            // Transition existing guest service to RUNNING with stop + pause controls
            let sh = RegisterServiceCtrlHandlerW(svc_name.as_ptr(), 0x1000 as *const _);
            assert!(!sh.is_null());
            let status = SERVICE_STATUS {
                dwServiceType: 0x10,
                dwCurrentState: SERVICE_RUNNING,
                dwControlsAccepted: SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_PAUSE_CONTINUE,
                dwWin32ExitCode: 0,
                dwServiceSpecificExitCode: 0,
                dwCheckPoint: 0,
                dwWaitHint: 0,
            };
            assert_ne!(SetServiceStatus(sh, &status), 0);

            // Preserve caller last error across NetServiceGetInfo / Enum
            crate::teb::set_last_error(0x1234);
            assert_eq!(
                NetServiceGetInfo(null(), svc_name.as_ptr(), 2, &mut out),
                NERR_SUCCESS
            );
            assert_eq!(crate::teb::last_error(), 0x1234);
            let info2 = out.cast::<ServiceInfo2>().read_unaligned();
            assert_eq!(read_wide_z(info2.svci2_name, 64), "SynthNetSvcQuery");
            assert_eq!(
                info2.svci2_status,
                LM_SERVICE_INSTALLED
                    | LM20_SERVICE_ACTIVE
                    | LM_SERVICE_UNINSTALLABLE
                    | LM_SERVICE_PAUSABLE
            );
            assert_eq!(info2.svci2_code, 0);
            assert_eq!(info2.svci2_pid, std::process::id());
            assert_eq!(read_wide_z(info2.svci2_text, 16), "");
            assert_eq!(info2.svci2_specific_error, 0);
            assert_eq!(
                read_wide_z(info2.svci2_display_name, 64),
                "Synthetic Net Service"
            );
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // NetServiceEnum level 1 enumerates the active service
            let mut entries = 0;
            let mut total = 0;
            let mut resume = 0;
            assert_eq!(
                NetServiceEnum(
                    null(),
                    1,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut entries,
                    &mut total,
                    &mut resume
                ),
                NERR_SUCCESS
            );
            assert_eq!(entries, total);
            assert!(entries >= 1 && resume == 0);
            let found = (0..entries as usize).any(|i| {
                let row = out.cast::<ServiceInfo1>().add(i).read_unaligned();
                read_wide_z(row.svci1_name, 64) == "SynthNetSvcQuery"
                    && row.svci1_pid == std::process::id()
            });
            assert!(found);
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // Invalid level and bad service name checks
            assert_eq!(
                NetServiceGetInfo(null(), svc_name.as_ptr(), 3, &mut out),
                ERROR_INVALID_LEVEL
            );
            let bad = to_wide_z(r"bad\name");
            assert_eq!(
                NetServiceGetInfo(null(), bad.as_ptr(), 0, &mut out),
                NERR_BAD_SERVICE_NAME
            );

            assert_ne!(DeleteService(svc), 0);
            assert_ne!(CloseServiceHandle(svc), 0);
            assert_ne!(CloseServiceHandle(scm), 0);
        }
    }
}
