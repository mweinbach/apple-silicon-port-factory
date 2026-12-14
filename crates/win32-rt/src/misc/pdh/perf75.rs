//! Verified historical `pdh.dll` legacy log operations and Performance Logs and
//! Alerts (PLA) exports replacing Wine 12 stub rows in `db/wine12_exports.tsv`.
//!
//! # Primary static ABI & behavioral evidence (historical Microsoft retail MSDL)
//! Verified via read-only PE/CodeView inspection, `llvm-pdbutil`, and
//! `xcrun llvm-objdump -d --no-show-raw-insn --print-imm-hex` against:
//!
//! 1. **Microsoft Windows Server 2003 SP2 x64 `pdh.dll` `5.2.3790.4471`**
//!    (`srv03_sp2_gdr.090305-1205`, Machine `0x8664`, MSDL key `49B0C91891000`,
//!    SHA-256 `fe10d02e44ab03cc7db0911123ad73a14ad3618e5096ebbc04ecb4851fa15180`)
//!    with matching **`pdh.pdb`** (GUID `{E153C1BC-AA19-434D-8672-A65794AB5B97}`,
//!    Age `2`, SHA-256
//!    `c657986eafcc601a59280e10a4f99a4e23605aa5e5122885047a645bab9f10ae`):
//!    - `PdhListLogFileHeaderW` (`0x1b4b0`) / `PdhListLogFileHeaderA` (`0x1b6d0`)
//!    - `PdhRelogW` (`0x2cbe0`) / `PdhRelogA` (`0x2d060`)
//!    - `PlaTimeInfoToMilliSeconds` (`0x64220`)
//!    - `PdhiPlaFormatBlanksW` (`0x642b0`), `PdhiPla2003SP1Installed` (`0x64800`),
//!      `PdhiPlaGetVersion` (`0x6f5d0`)
//!    - `PdhPlaCreateW` (`0x6e560`), `PdhPlaDeleteW` (`0x6b1d0`),
//!      `PdhPlaDeleteA` (`0x6d1c0`), `PdhPlaEnumCollectionsW` (`0x68ee0`)
//!    - `PdhPlaGetInfoW` (`0x67040`), `PdhPlaSetInfoW` (`0x6ec90`),
//!      `PdhPlaValidateInfoW` (`0x6d3c0`)
//!    - `PdhPlaAddItemW` (`0x66650`), `PdhPlaSetItemListW` (`0x66410`),
//!      `PdhPlaRemoveAllItemsW` (`0x66890`), `PdhPlaRemoveAllItemsA` (`0x6b720`)
//!    - `PdhPlaScheduleW` (`0x6aab0`), `PdhPlaScheduleA` (`0x6cfa0`),
//!      `PdhPlaGetScheduleW` (`0x65100`)
//!    - `PdhPlaGetLogFileNameW` (`0x6c590`)
//!    - `PdhPlaStartW` (`0x654c0`), `PdhPlaStartA` (`0x6add0`),
//!      `PdhPlaStopW` (`0x65910`), `PdhPlaStopA` (`0x6afd0`)
//!    - `PdhPlaSetRunAsW` (`0x68cb0`), `PdhiPlaSetRunAs` (`0x689e0`),
//!      `PdhiPlaRunAs` (`0x68210`)
//!
//! 2. **Microsoft Windows XP SP3 x86 `pdh.dll` `5.1.2600.5512`**
//!    (`xpsp.080413-2105`, Machine `0x014c`, MSDL key `4802A10156000`,
//!    SHA-256 `625e84969cacc77c2f6269a91fb2c1636d58365b1315d1a866a7dd67a0bcda7e`)
//!    with matching **`pdh.pdb`** (GUID `{6A8F10AA-F8CC-468D-AD4E-ED7C4E13E3AC}`,
//!    Age `2`, SHA-256
//!    `8d21c08431e853a8f6e1a731161198fc6e06a44efc3a96b273869421100767c7`),
//!    corroborated by Windows SDK `pdh.h` (`PDH_LOG_SERVICE_QUERY_INFO_A/W`):
//!    - `PdhLogServiceCommandW` (`0x1a8e0`, `@16`) / `PdhLogServiceCommandA` (`0x1ae01`, `@16`)
//!    - `PdhLogServiceControlW` (`0x1acb9`, `@20`) / `PdhLogServiceControlA` (`0x1aab9`, `@20`)
//!
//! # Withheld failure-only retail stubs (left unwired)
//! In both Windows Server 2003 SP2 x64 (ICF-folded at RVA `0x64210`:
//! `movl $0xc0000bd3, %eax; retq`) and Windows XP SP3 x86, the following 11 ANSI
//! PLA exports unconditionally return `PDH_NOT_IMPLEMENTED` (`0xC0000BD3`) with
//! no positive path and are intentionally withheld as preserved Wine 12 stubs:
//! `PdhPlaAddItemA`, `PdhPlaCreateA`, `PdhPlaEnumCollectionsA`,
//! `PdhPlaGetInfoA`, `PdhPlaGetLogFileNameA` (ordinal `#1`),
//! `PdhPlaGetScheduleA`, `PdhPlaSetInfoA`, `PdhPlaSetItemListA`,
//! `PdhPlaSetRunAsA`, `PdhPlaValidateInfoA`, `PdhiPlaFormatBlanksA`.

use super::*;
use crate::advapi32::{
    CloseServiceHandle, ControlService, OpenSCManagerW,
    OpenServiceW, QueryServiceStatus, RegCloseKey, RegCreateKeyExW, RegDeleteKeyW,
    RegDeleteValueW, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    StartServiceW, SERVICE_STATUS,
};
use crate::kernel32::memory;
use crate::kernel32::process::{ExpandEnvironmentStringsW, GetLastError};
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::kernel32::time::{GetLocalTime, SystemTimeToFileTime};
use crate::strings::to_wide_z;
use std::ptr::{null, null_mut};
use std::sync::Arc;

#[path = "collect102.rs"]
mod collect102;
pub use collect102::{PdhPlaStartA, PdhPlaStartW, PdhPlaStopA, PdhPlaStopW};

fn is_default_runas_user(user: Option<&str>) -> bool {
    user.is_none_or(|s| s.is_empty() || s.eq_ignore_ascii_case("<Default>"))
}

const PDH_MEMORY_ALLOCATION_FAILURE: i32 = 0xC000_0BBBu32 as i32;
const PDH_INSUFFICIENT_BUFFER: i32 = 0xC000_0BC2u32 as i32;
const PDH_UNABLE_READ_NAME_STRINGS: i32 = 0xC000_0BC3u32 as i32;
const PDH_NO_MORE_DATA: i32 = 0xC000_0BCCu32 as i32;
const PDH_UNKNOWN_LOG_FORMAT: i32 = 0xC000_0BD6u32 as i32;
const PDH_UNKNOWN_LOGSVC_COMMAND: i32 = 0xC000_0BD7u32 as i32;
const PDH_LOGSVC_QUERY_NOT_FOUND: i32 = 0xC000_0BD8u32 as i32;
const PDH_LOGSVC_NOT_OPENED: i32 = 0xC000_0BD9u32 as i32;
const PDH_ACCESS_DENIED: i32 = 0xC000_0BDBu32 as i32;
const PDH_PLA_ERROR_SCHEDULE_OVERLAP: i32 = 0xC000_0BE9u32 as i32;
const PDH_PLA_ERROR_SCHEDULE_ELAPSED: i32 = 0xC000_0BEAu32 as i32;
const PDH_PLA_ERROR_NOSTART: i32 = 0xC000_0BEBu32 as i32;
const PDH_PLA_ERROR_TYPE_MISMATCH: i32 = 0xC000_0BEFu32 as i32;
const PDH_PLA_COLLECTION_ALREADY_EXISTS: i32 = 0xC000_0BEEu32 as i32;
const PDH_PLA_VALIDATION_WARNING: i32 = 0x8000_0BF3u32 as i32;
const PDH_PLA_VALIDATION_ERROR: i32 = 0xC000_0BF4u32 as i32;

const PDH_LOG_READ_ACCESS: u32 = 0x0001_0000;
const PDH_LOG_OPEN_EXISTING: u32 = 0x0000_0004;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const KEY_ALL_ACCESS: u32 = 0x000F_003F;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const REG_MULTI_SZ: u32 = 7;

const SYSMONLOG_ROOT: &str = r"System\CurrentControlSet\Services\SysmonLog";
const SYSMONLOG_QUERIES: &str = r"System\CurrentControlSet\Services\SysmonLog\Log Queries";
const PERFDATALOG_QUERIES: &str = r"SYSTEM\CurrentControlSet\Services\PerfDataLog\Log Queries";
const CURRENT_VERSION_KEY: &str = r"Software\Microsoft\Windows NT\CurrentVersion";

const PDH_LOGSVC_QUERY_INFO_SIZE_X64: usize = 0x60;
const PDH_RELOG_INFO_SIZE_X64: usize = 0x40;
const PDH_PLA_INFO_SIZE_X64: usize = 0x118;
const PLA_TIME_INFO_SIZE: usize = 0x10;
const PDH_TIME_INFO_SIZE: usize = 0x18;
const PDH_PLA_VERSION_SIZE: usize = 0x10;
const PDH_PLA_ITEM_SIZE_X64: usize = 0x20;

const PLA_COUNTER_LOG: u32 = 0;
const PLA_TRACE_LOG: u32 = 1;
const PLA_ALERT: u32 = 2;

const PLA_TT_DTYPE_DATETIME: u16 = 1;
const PLA_TT_DTYPE_UNITS: u16 = 2;
const PLA_TT_TTYPE_START: u16 = 1;
const PLA_TT_TTYPE_STOP: u16 = 2;
const PLA_TT_TTYPE_LAST_MODIFIED: u16 = 5;

const PLA_AUTO_MODE_NONE: u32 = 0;
const PLA_AUTO_MODE_AT: u32 = 2;
const PLA_AUTO_MODE_AFTER: u32 = 3;
const PLA_AUTO_MODE_CALENDAR: u32 = 4;

const MAX_TIME_VALUE: i64 = i64::MAX;

const PLA_INFO_FLAG_USER: u32 = 0x0000_0001;
const PLA_INFO_FLAG_FORMAT: u32 = 0x0000_0002;
const PLA_INFO_FLAG_MAXSIZE: u32 = 0x0000_0004;
const PLA_INFO_FLAG_EOFCMD: u32 = 0x0000_0008;
const PLA_INFO_FLAG_FILENAME: u32 = 0x0000_0010;
const PLA_INFO_FLAG_AUTOFORMAT: u32 = 0x0000_0020;
const PLA_INFO_FLAG_DATASTORE: u32 = 0x0000_0040;
const PLA_INFO_FLAG_REPEAT: u32 = 0x0000_0080;
const PLA_INFO_FLAG_STATUS: u32 = 0x0000_0100;
const PLA_INFO_FLAG_TYPE: u32 = 0x0000_0200;
const PLA_INFO_FLAG_START: u32 = 0x0000_0400;
const PLA_INFO_FLAG_STOP: u32 = 0x0000_0800;
const PLA_INFO_FLAG_CREATENEWFILE: u32 = 0x0000_1000;
const PLA_INFO_FLAG_DEFAULTDIR: u32 = 0x0000_2000;
const PLA_INFO_FLAG_SERIAL: u32 = 0x0000_4000;
const PLA_INFO_FLAG_SQLNAME: u32 = 0x0000_8000;
const PLA_INFO_FLAG_BUFFERSIZE: u32 = 0x0001_0000;
const PLA_INFO_FLAG_LOGGERNAME: u32 = 0x0002_0000;
const PLA_INFO_FLAG_MODE: u32 = 0x0004_0000;
const PLA_INFO_FLAG_MINBUFFERS: u32 = 0x0008_0000;
const PLA_INFO_FLAG_MAXBUFFERS: u32 = 0x0010_0000;
const PLA_INFO_FLAG_FLUSHTIMER: u32 = 0x0020_0000;
const PLA_INFO_FLAG_PROVIDERS: u32 = 0x0040_0000;
const PLA_INFO_FLAG_INTERVAL: u32 = 0x0100_0000;
const PLA_INFO_FLAG_COUNTERS: u32 = 0x0200_0000;

const PLA_FILENAME_CURRENTLOG: u32 = 0x0000_0010;
const PLA_FILENAME_CREATEONLY: u32 = 0x0000_0008;

const SERVICE_CONTROL_STOP: u32 = 0x0000_0001;
const SERVICE_CONTROL_PARAMCHANGE: u32 = 0x0000_0006;
const SERVICE_STOPPED: u32 = 1;
const SERVICE_START_PENDING: u32 = 2;
const SERVICE_STOP_PENDING: u32 = 3;
const SERVICE_RUNNING: u32 = 4;
const SERVICE_CONTINUE_PENDING: u32 = 5;
const SERVICE_PAUSE_PENDING: u32 = 6;
const SERVICE_PAUSED: u32 = 7;

struct RegKeyGuard(HANDLE);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

struct ScHandleGuard(HANDLE);

impl Drop for ScHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = CloseServiceHandle(self.0);
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct PlaTimeInfo {
    w_data_type: u16,
    w_time_type: u16,
    dw_auto_mode: u32,
    raw_lo: u32,
    raw_hi: u32,
}

impl PlaTimeInfo {
    fn from_bytes(b: &[u8; PLA_TIME_INFO_SIZE]) -> Self {
        Self {
            w_data_type: u16::from_le_bytes([b[0], b[1]]),
            w_time_type: u16::from_le_bytes([b[2], b[3]]),
            dw_auto_mode: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            raw_lo: u32::from_le_bytes([b[8], b[9], b[10], b[11]]),
            raw_hi: u32::from_le_bytes([b[12], b[13], b[14], b[15]]),
        }
    }

    fn to_bytes(self) -> [u8; PLA_TIME_INFO_SIZE] {
        let mut out = [0u8; PLA_TIME_INFO_SIZE];
        out[0..2].copy_from_slice(&self.w_data_type.to_le_bytes());
        out[2..4].copy_from_slice(&self.w_time_type.to_le_bytes());
        out[4..8].copy_from_slice(&self.dw_auto_mode.to_le_bytes());
        out[8..12].copy_from_slice(&self.raw_lo.to_le_bytes());
        out[12..16].copy_from_slice(&self.raw_hi.to_le_bytes());
        out
    }

    fn datetime(self) -> i64 {
        ((self.raw_hi as u64) << 32 | self.raw_lo as u64) as i64
    }

    fn from_datetime(time_type: u16, auto_mode: u32, dt: i64) -> Self {
        let u = dt as u64;
        Self {
            w_data_type: PLA_TT_DTYPE_DATETIME,
            w_time_type: time_type,
            dw_auto_mode: auto_mode,
            raw_lo: u as u32,
            raw_hi: (u >> 32) as u32,
        }
    }

    fn from_units(time_type: u16, auto_mode: u32, value: u32, unit: u32) -> Self {
        Self {
            w_data_type: PLA_TT_DTYPE_UNITS,
            w_time_type: time_type,
            dw_auto_mode: auto_mode,
            raw_lo: value,
            raw_hi: unit,
        }
    }
}

fn readable(ptr: usize, size: usize) -> bool {
    ptr != 0 && memory::inaccessible(ptr, size, false).is_none()
}

fn writable(ptr: usize, size: usize) -> bool {
    ptr != 0 && memory::inaccessible(ptr, size, true).is_none()
}

unsafe fn read_wide_opt(ptr: LPCWSTR) -> Result<Option<String>, i32> {
    if ptr.is_null() {
        return Ok(None);
    }
    let raw = memory::read_terminated_bytes::<2>(ptr as usize, 32768)
        .map_err(|_| PDH_INVALID_ARGUMENT)?;
    if raw.len() % 2 != 0 {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16(&units)
        .map(Some)
        .map_err(|_| PDH_INVALID_ARGUMENT)
}

unsafe fn read_ansi_opt(ptr: LPCSTR) -> Result<Option<String>, i32> {
    if ptr.is_null() {
        return Ok(None);
    }
    let raw = memory::read_terminated_bytes::<1>(ptr as usize, 32768)
        .map_err(|_| PDH_INVALID_ARGUMENT)?;
    let units = mb_to_wide(0, 8, &raw).map_err(|_| PDH_INVALID_ARGUMENT)?;
    String::from_utf16(&units)
        .map(Some)
        .map_err(|_| PDH_INVALID_ARGUMENT)
}

unsafe fn read_multisz_wide(ptr: LPCWSTR) -> Result<Vec<String>, i32> {
    if ptr.is_null() {
        return Ok(Vec::new());
    }
    let mut items = Vec::new();
    let mut addr = ptr as usize;
    let mut total_units = 0usize;
    loop {
        if total_units >= 65536 || !readable(addr, 2) {
            return Err(PDH_INVALID_ARGUMENT);
        }
        let first = (addr as *const u16).read_unaligned();
        if first == 0 {
            break;
        }
        let raw = memory::read_terminated_bytes::<2>(addr, 32768)
            .map_err(|_| PDH_INVALID_ARGUMENT)?;
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let s = String::from_utf16(&units).map_err(|_| PDH_INVALID_ARGUMENT)?;
        let step_units = units.len() + 1;
        total_units += step_units;
        addr = addr.checked_add(step_units * 2).ok_or(PDH_INVALID_ARGUMENT)?;
        items.push(s);
    }
    Ok(items)
}

fn check_local_server(server: Option<&str>) -> Result<(), i32> {
    let Some(raw) = server else {
        return Ok(());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let stripped = trimmed.strip_prefix(r"\\").unwrap_or(trimmed);
    if stripped.is_empty() {
        return Err(PDH_INVALID_ARGUMENT);
    }
    if is_local_machine(stripped) {
        Ok(())
    } else {
        Err(PDH_CSTATUS_NO_MACHINE)
    }
}

fn map_win32_to_pla_status(err: u32) -> i32 {
    match err {
        0 => ERROR_SUCCESS,
        2 | 3 => PDH_PLA_ERROR_NOSTART,
        5 => PDH_ACCESS_DENIED,
        8 | 14 => PDH_MEMORY_ALLOCATION_FAILURE,
        87 => PDH_INVALID_ARGUMENT,
        122 => PDH_INSUFFICIENT_BUFFER,
        183 => PDH_PLA_COLLECTION_ALREADY_EXISTS,
        1056 => PDH_PLA_ERROR_SCHEDULE_OVERLAP,
        1326 => PDH_ACCESS_DENIED,
        _ => PDH_ACCESS_DENIED,
    }
}

unsafe fn local_now_filetime() -> i64 {
    let mut st = SYSTEMTIME::default();
    GetLocalTime(&mut st);
    let mut ft = FILETIME::default();
    if SystemTimeToFileTime(&st, &mut ft) != 0 {
        ft.to_u64() as i64
    } else {
        0
    }
}

unsafe fn reg_open(path: &str, sam: u32) -> Result<RegKeyGuard, u32> {
    let w = to_wide_z(path);
    let mut h: HANDLE = null_mut();
    let rc = RegOpenKeyExW(HKEY_LOCAL_MACHINE, w.as_ptr(), 0, sam, &mut h);
    if rc != 0 || h.is_null() {
        Err(if rc == 0 { 2 } else { rc })
    } else {
        Ok(RegKeyGuard(h))
    }
}

unsafe fn reg_create(path: &str, sam: u32) -> Result<(RegKeyGuard, u32), u32> {
    let w = to_wide_z(path);
    let mut h: HANDLE = null_mut();
    let mut disp: u32 = 0;
    let rc = RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        w.as_ptr(),
        0,
        null_mut(),
        0,
        sam,
        null_mut(),
        &mut h,
        &mut disp,
    );
    if rc != 0 || h.is_null() {
        Err(if rc == 0 { 5 } else { rc })
    } else {
        Ok((RegKeyGuard(h), disp))
    }
}

unsafe fn reg_query_dword(hkey: HANDLE, name: &str) -> Option<u32> {
    let w = to_wide_z(name);
    let mut ty: u32 = 0;
    let mut val = [0u8; 4];
    let mut len: u32 = 4;
    let rc = RegQueryValueExW(
        hkey,
        w.as_ptr(),
        null_mut(),
        &mut ty,
        val.as_mut_ptr(),
        &mut len,
    );
    if rc == 0 && (ty == REG_DWORD || ty == REG_BINARY) && len == 4 {
        Some(u32::from_le_bytes(val))
    } else {
        None
    }
}

unsafe fn reg_set_dword(hkey: HANDLE, name: &str, value: u32) -> Result<(), u32> {
    let w = to_wide_z(name);
    let bytes = value.to_le_bytes();
    let rc = RegSetValueExW(hkey, w.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4);
    if rc == 0 { Ok(()) } else { Err(rc) }
}

unsafe fn reg_query_time(hkey: HANDLE, name: &str) -> Option<PlaTimeInfo> {
    let w = to_wide_z(name);
    let mut ty: u32 = 0;
    let mut buf = [0u8; PLA_TIME_INFO_SIZE];
    let mut len: u32 = PLA_TIME_INFO_SIZE as u32;
    let rc = RegQueryValueExW(
        hkey,
        w.as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut len,
    );
    if rc == 0 && ty == REG_BINARY && len as usize == PLA_TIME_INFO_SIZE {
        Some(PlaTimeInfo::from_bytes(&buf))
    } else {
        None
    }
}

unsafe fn reg_set_time(hkey: HANDLE, name: &str, info: PlaTimeInfo) -> Result<(), u32> {
    let w = to_wide_z(name);
    let bytes = info.to_bytes();
    let rc = RegSetValueExW(
        hkey,
        w.as_ptr(),
        0,
        REG_BINARY,
        bytes.as_ptr(),
        PLA_TIME_INFO_SIZE as u32,
    );
    if rc == 0 { Ok(()) } else { Err(rc) }
}

unsafe fn reg_query_string(hkey: HANDLE, name: &str) -> Option<String> {
    let w = to_wide_z(name);
    let mut ty: u32 = 0;
    let mut len: u32 = 0;
    let rc = RegQueryValueExW(hkey, w.as_ptr(), null_mut(), &mut ty, null_mut(), &mut len);
    if rc != 0 || (ty != REG_SZ && ty != REG_EXPAND_SZ) || len > 1024 * 1024 {
        return None;
    }
    if len == 0 {
        return Some(String::new());
    }
    let mut raw = vec![0u8; len as usize];
    let mut actual = len;
    let rc2 = RegQueryValueExW(
        hkey,
        w.as_ptr(),
        null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut actual,
    );
    if rc2 != 0 {
        return None;
    }
    let usable = (actual as usize).min(raw.len());
    let mut units: Vec<u16> = raw[..usable - (usable % 2)]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    if let Some(pos) = units.iter().position(|&u| u == 0) {
        units.truncate(pos);
    }
    Some(String::from_utf16_lossy(&units))
}

unsafe fn reg_set_string(hkey: HANDLE, name: &str, value: &str, ty: u32) -> Result<(), u32> {
    let wn = to_wide_z(name);
    let wv = to_wide_z(value);
    let bytes: Vec<u8> = wv.iter().flat_map(|u| u.to_le_bytes()).collect();
    let rc = RegSetValueExW(
        hkey,
        wn.as_ptr(),
        0,
        ty,
        bytes.as_ptr(),
        bytes.len() as u32,
    );
    if rc == 0 { Ok(()) } else { Err(rc) }
}

unsafe fn reg_query_multisz(hkey: HANDLE, name: &str) -> Option<Vec<String>> {
    let w = to_wide_z(name);
    let mut ty: u32 = 0;
    let mut len: u32 = 0;
    let rc = RegQueryValueExW(hkey, w.as_ptr(), null_mut(), &mut ty, null_mut(), &mut len);
    if rc != 0 || (ty != REG_MULTI_SZ && ty != REG_SZ) || len > 4 * 1024 * 1024 {
        return None;
    }
    if len < 2 {
        return Some(Vec::new());
    }
    let mut raw = vec![0u8; len as usize];
    let mut actual = len;
    let rc2 = RegQueryValueExW(
        hkey,
        w.as_ptr(),
        null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut actual,
    );
    if rc2 != 0 {
        return None;
    }
    let usable = (actual as usize).min(raw.len());
    let units: Vec<u16> = raw[..usable - (usable % 2)]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let mut out = Vec::new();
    let mut start = 0usize;
    for (i, &u) in units.iter().enumerate() {
        if u == 0 {
            if i == start {
                break;
            }
            out.push(String::from_utf16_lossy(&units[start..i]));
            start = i + 1;
        }
    }
    Some(out)
}

unsafe fn reg_set_multisz(hkey: HANDLE, name: &str, items: &[String]) -> Result<(), u32> {
    let wn = to_wide_z(name);
    let mut units = Vec::<u16>::new();
    for item in items {
        if item.is_empty() {
            continue;
        }
        units.extend(item.encode_utf16());
        units.push(0);
    }
    if units.is_empty() {
        units.push(0);
    }
    units.push(0);
    let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
    let rc = RegSetValueExW(
        hkey,
        wn.as_ptr(),
        0,
        REG_MULTI_SZ,
        bytes.as_ptr(),
        bytes.len() as u32,
    );
    if rc == 0 { Ok(()) } else { Err(rc) }
}

unsafe fn reg_enum_subkeys(hkey: HANDLE) -> Vec<String> {
    let mut out = Vec::new();
    let mut idx = 0u32;
    let mut buf = [0u16; 260];
    loop {
        let mut cch = buf.len() as u32;
        let rc = RegEnumKeyExW(
            hkey,
            idx,
            buf.as_mut_ptr(),
            &mut cch,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        if rc != 0 {
            break;
        }
        let len = (cch as usize).min(buf.len());
        out.push(String::from_utf16_lossy(&buf[..len]));
        idx = idx.wrapping_add(1);
        if idx > 16384 {
            break;
        }
    }
    out
}

unsafe fn touch_last_modified(hkey: HANDLE) -> Result<(), u32> {
    let now = local_now_filetime();
    let lm = PlaTimeInfo::from_datetime(PLA_TT_TTYPE_LAST_MODIFIED, 0, now);
    reg_set_time(hkey, "Last Modified", lm)
}

/// Opens an existing PLA collection key under `SysmonLog\Log Queries` by matching
/// either the subkey name or its `"Collection Name"` value (case-insensitive),
/// matching `PdhiPlaOpenCollectionKey` (`0x6fe70`) in Server 2003 SP2 x64 `pdh.dll`.
unsafe fn find_collection_key(
    name: &str,
    sam: u32,
) -> Result<(String, RegKeyGuard), i32> {
    if name.is_empty() {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let root = reg_open(SYSMONLOG_QUERIES, KEY_READ).map_err(map_win32_to_pla_status)?;
    for sub in reg_enum_subkeys(root.0) {
        let full = format!("{SYSMONLOG_QUERIES}\\{sub}");
        let Ok(probe) = reg_open(&full, KEY_READ) else {
            continue;
        };
        let cname = reg_query_string(probe.0, "Collection Name");
        let matched = sub.eq_ignore_ascii_case(name)
            || cname
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case(name));
        drop(probe);
        if matched {
            let key = reg_open(&full, sam).map_err(map_win32_to_pla_status)?;
            return Ok((sub, key));
        }
    }
    Err(PDH_PLA_ERROR_NOSTART)
}

unsafe fn ensure_sysmonlog_queries_root(write: bool) -> Result<RegKeyGuard, i32> {
    let sam = if write { KEY_ALL_ACCESS } else { KEY_READ };
    if let Ok(k) = reg_open(SYSMONLOG_QUERIES, sam) {
        return Ok(k);
    }
    if write {
        reg_create(SYSMONLOG_ROOT, KEY_ALL_ACCESS).map_err(map_win32_to_pla_status)?;
        let (k, _) = reg_create(SYSMONLOG_QUERIES, KEY_ALL_ACCESS)
            .map_err(map_win32_to_pla_status)?;
        Ok(k)
    } else {
        Err(PDH_PLA_ERROR_NOSTART)
    }
}

fn encode_multisz_wide(items: &[String]) -> Vec<u16> {
    let mut out = Vec::new();
    for item in items {
        out.extend(item.encode_utf16());
        out.push(0);
    }
    if out.is_empty() {
        out.push(0);
    }
    out.push(0);
    out
}

unsafe fn encode_multisz_ansi(items: &[String]) -> Result<Vec<u8>, i32> {
    let mut out = Vec::new();
    for item in items {
        let wide: Vec<u16> = item.encode_utf16().collect();
        let (mb, _) = wide_to_mb(0, 0, &wide, None).map_err(|_| PDH_INVALID_ARGUMENT)?;
        out.extend_from_slice(&mb);
        out.push(0);
    }
    if out.is_empty() {
        out.push(0);
    }
    out.push(0);
    Ok(out)
}

unsafe fn write_multisz_wide_out(
    items: &[String],
    buf: LPWSTR,
    pcch: *mut u32,
    short_code: i32,
) -> i32 {
    if !writable(pcch as usize, 4) {
        return PDH_INVALID_ARGUMENT;
    }
    let units = encode_multisz_wide(items);
    let needed = units.len() as u32;
    let cap = pcch.read_unaligned();
    if buf.is_null() && cap != 0 {
        return PDH_INVALID_ARGUMENT;
    }
    pcch.write_unaligned(needed);
    if buf.is_null() || cap < needed {
        return short_code;
    }
    if !writable(buf as usize, units.len() * 2) {
        return PDH_INVALID_ARGUMENT;
    }
    for (i, &u) in units.iter().enumerate() {
        buf.add(i).write_unaligned(u);
    }
    ERROR_SUCCESS
}

unsafe fn write_multisz_ansi_out(
    items: &[String],
    buf: LPSTR,
    pcch: *mut u32,
    short_code: i32,
) -> i32 {
    if !writable(pcch as usize, 4) {
        return PDH_INVALID_ARGUMENT;
    }
    let bytes = match encode_multisz_ansi(items) {
        Ok(b) => b,
        Err(e) => return e,
    };
    let needed = bytes.len() as u32;
    let cap = pcch.read_unaligned();
    if buf.is_null() && cap != 0 {
        return PDH_INVALID_ARGUMENT;
    }
    pcch.write_unaligned(needed);
    if buf.is_null() || cap < needed {
        return short_code;
    }
    if !writable(buf as usize, bytes.len()) {
        return PDH_INVALID_ARGUMENT;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
    ERROR_SUCCESS
}

// ============================================================================
// Group 1: PdhListLogFileHeaderW / PdhListLogFileHeaderA
// ============================================================================

unsafe fn list_log_file_header(
    file_name: *const u8,
    wide: bool,
    header_buf: *mut u8,
    pcch_size: *mut u32,
) -> i32 {
    if file_name.is_null() || !writable(pcch_size as usize, 4) {
        return PDH_INVALID_ARGUMENT;
    }
    let path_str = match sources::text(file_name, wide) {
        Ok(s) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let path_w = to_wide_z(&path_str);
    let mut log_type: u32 = 0;
    let mut h_log: usize = 0;
    let open_rc = PdhOpenLogW(
        path_w.as_ptr(),
        PDH_LOG_READ_ACCESS | PDH_LOG_OPEN_EXISTING,
        &mut log_type,
        0,
        0,
        null(),
        &mut h_log,
    );
    if open_rc != ERROR_SUCCESS {
        return open_rc;
    }
    let names = match sources::Source::lookup(h_log) {
        Ok(sources::Source::Text(log)) => log.names().to_vec(),
        Ok(_) => {
            let _ = PdhCloseLog(h_log, 0);
            return PDH_UNKNOWN_LOG_FORMAT;
        }
        Err(e) => {
            let _ = PdhCloseLog(h_log, 0);
            return e;
        }
    };
    let _ = PdhCloseLog(h_log, 0);
    if wide {
        write_multisz_wide_out(&names, header_buf.cast(), pcch_size, PDH_MORE_DATA)
    } else {
        write_multisz_ansi_out(&names, header_buf, pcch_size, PDH_MORE_DATA)
    }
}

pub unsafe extern "win64" fn PdhListLogFileHeaderW(
    sz_file_name: LPCWSTR,
    msz_header_list: LPWSTR,
    pcch_header_list_size: *mut u32,
) -> i32 {
    list_log_file_header(
        sz_file_name.cast(),
        true,
        msz_header_list.cast(),
        pcch_header_list_size,
    )
}

pub unsafe extern "win64" fn PdhListLogFileHeaderA(
    sz_file_name: LPCSTR,
    msz_header_list: LPSTR,
    pcch_header_list_size: *mut u32,
) -> i32 {
    list_log_file_header(sz_file_name, false, msz_header_list, pcch_header_list_size)
}

// ============================================================================
// Group 2: PdhRelogW / PdhRelogA
// ============================================================================

struct RelogGuard(usize);

impl Drop for RelogGuard {
    fn drop(&mut self) {
        if let Some(q) = state().lock().unwrap().queries.get_mut(&self.0) {
            q.relogging = false;
        }
    }
}

pub unsafe extern "win64" fn PdhRelogW(
    h_log_input: usize,
    p_relog_info: *mut u8,
) -> i32 {
    if h_log_input == 0 {
        return PDH_INVALID_HANDLE;
    }
    if !writable(p_relog_info as usize, PDH_RELOG_INFO_SIZE_X64) {
        return PDH_INVALID_ARGUMENT;
    }

    let str_log_ptr = p_relog_info.cast::<usize>().read_unaligned() as LPCWSTR;
    let out_path = match read_wide_opt(str_log_ptr) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let mut ft_log_type = p_relog_info.add(0x08).cast::<u32>().read_unaligned();
    let dw_flags = p_relog_info.add(0x0C).cast::<u32>().read_unaligned();
    let req_start = p_relog_info.add(0x10).cast::<i64>().read_unaligned();
    let req_end = p_relog_info.add(0x18).cast::<i64>().read_unaligned();
    let req_stride = p_relog_info.add(0x20).cast::<u32>().read_unaligned();
    let status_fn = p_relog_info.add(0x30).cast::<usize>().read_unaligned();
    if status_fn != 0 && !crate::user32::is_validated_guest_wndproc_target(status_fn) {
        return PDH_INVALID_ARGUMENT;
    }

    // Query source time range via PdhGetDataSourceTimeRangeH (`0x2cca4`).
    let mut num_entries: u32 = 1;
    let mut ti_size: u32 = PDH_TIME_INFO_SIZE as u32;
    let mut src_ti = [0u8; PDH_TIME_INFO_SIZE];
    let tr_rc = PdhGetDataSourceTimeRangeH(
        h_log_input,
        &mut num_entries,
        src_ti.as_mut_ptr(),
        &mut ti_size,
    );
    if tr_rc != ERROR_SUCCESS {
        return tr_rc;
    }
    let src_start = i64::from_le_bytes(src_ti[0..8].try_into().unwrap());
    let src_end = i64::from_le_bytes(src_ti[8..16].try_into().unwrap());
    let src_count = u32::from_le_bytes(src_ti[16..20].try_into().unwrap());
    if src_count == 0 {
        return PDH_NO_DATA;
    }

    // Locate the query bound to `h_log_input` (`0x2cd51..0x2cd77`).
    let input_arc = match sources::Source::lookup(h_log_input) {
        Ok(sources::Source::Text(log)) => log,
        Ok(_) => return sources::INVALID_SOURCE,
        Err(e) => return e,
    };
    let bound_query = {
        let st = state().lock().unwrap();
        let mut matches = st.queries.iter().filter_map(|(&qid, q)| match &q.source {
            sources::Source::Text(qlog)
                if Arc::ptr_eq(qlog, &input_arc) && !q.counters.is_empty() =>
            {
                Some(qid)
            }
            _ => None,
        });
        let query = matches.next();
        if matches.next().is_some() { return PDH_INVALID_ARGUMENT; }
        query
    };
    let Some(bound_query) = bound_query else {
        return PDH_NO_DATA;
    };
    let _guard = {
        let mut st = state().lock().unwrap();
        let Some(q) = st.queries.get_mut(&bound_query) else { return PDH_INVALID_HANDLE };
        if q.relogging || q.timer.is_some() { return PDH_INVALID_ARGUMENT; }
        q.relogging = true;
        RelogGuard(bound_query)
    };

    // Validate before creating or truncating the output file.
    let start = req_start.max(src_start);
    let end = if req_end == 0 { src_end } else { req_end.min(src_end) };
    if start > end { return PDH_INVALID_ARGUMENT; }
    let (first, until) = input_arc.sample_range(start as u64, end as u64);
    if first >= until { return PDH_NO_DATA; }
    // Open output log via PdhOpenLogW (`0x2cdd0`).
    let out_path_w = to_wide_z(&out_path);
    let mut h_log_out: usize = 0;
    let open_rc = PdhOpenLogW(
        out_path_w.as_ptr(),
        dw_flags,
        &mut ft_log_type,
        bound_query,
        0,
        null(),
        &mut h_log_out,
    );
    if open_rc != ERROR_SUCCESS {
        return open_rc;
    }

    // Clamp time range to [src_start, src_end] and write back clamped bounds (`0x2cdec..0x2ce6a`).
    p_relog_info.add(0x10).cast::<i64>().write_unaligned(start);
    p_relog_info.add(0x18).cast::<i64>().write_unaligned(end);
    {
        let mut st = state().lock().unwrap();
        if let Some(q) = st.queries.get_mut(&bound_query) {
            q.cursor = first;
            q.until = until;
        }
    }

    let stride = req_stride.max(1);
    let mut seen: u32 = 0;
    let mut written: u32 = 0;
    let mut loop_status = ERROR_SUCCESS;

    while seen < (until - first) as u32 {
        if status_fn != 0 && seen % 10 == 0 {
            if !crate::user32::is_validated_guest_wndproc_target(status_fn) {
                loop_status = PDH_INVALID_ARGUMENT;
                break;
            }
            let progress = (seen as f64) / ((until - first) as f64);
            let _ = crate::call_guest8_xmm(
                status_fn,
                1,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                [0, progress.to_bits() as u128, 0, 0],
            );
            let st = state().lock().unwrap();
            match st.queries.get(&bound_query) {
                None => { loop_status = PDH_INVALID_HANDLE; break; }
                Some(q) if q.cursor != first + seen as usize || q.until != until => {
                    loop_status = PDH_INVALID_ARGUMENT;
                    break;
                }
                _ => {}
            }
        }
        let step_rc = if seen % stride == 0 {
            let rc = PdhUpdateLogW(h_log_out, null());
            if rc == ERROR_SUCCESS {
                written = written.saturating_add(1);
            }
            rc
        } else {
            PdhCollectQueryData(bound_query)
        };
        seen = seen.saturating_add(1);
        if step_rc == ERROR_SUCCESS || step_rc == PDH_NO_DATA {
            continue;
        }
        if step_rc == PDH_NO_MORE_DATA {
            loop_status = ERROR_SUCCESS;
            break;
        }
        loop_status = step_rc;
        break;
    }

    let close_rc = PdhCloseLog(h_log_out, 0);
    let final_rc = if loop_status == ERROR_SUCCESS {
        close_rc
    } else {
        loop_status
    };
    if final_rc == ERROR_SUCCESS {
        if !writable(p_relog_info as usize, PDH_RELOG_INFO_SIZE_X64) {
            return PDH_INVALID_ARGUMENT;
        }
        p_relog_info.add(0x20).cast::<u32>().write_unaligned(written);
    }
    final_rc
}

pub unsafe extern "win64" fn PdhRelogA(
    h_log_input: usize,
    p_relog_info: *mut u8,
) -> i32 {
    if h_log_input == 0 {
        return PDH_INVALID_HANDLE;
    }
    if !writable(p_relog_info as usize, PDH_RELOG_INFO_SIZE_X64) {
        return PDH_INVALID_ARGUMENT;
    }
    let str_log_a = p_relog_info.cast::<usize>().read_unaligned() as LPCSTR;
    let out_path = match read_ansi_opt(str_log_a) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let out_w = to_wide_z(&out_path);
    let mut wide_info = [0u8; PDH_RELOG_INFO_SIZE_X64];
    std::ptr::copy_nonoverlapping(p_relog_info, wide_info.as_mut_ptr(), PDH_RELOG_INFO_SIZE_X64);
    wide_info
        .as_mut_ptr()
        .cast::<usize>()
        .write_unaligned(out_w.as_ptr() as usize);

    let rc = PdhRelogW(h_log_input, wide_info.as_mut_ptr());
    if rc == ERROR_SUCCESS {
        if !writable(p_relog_info as usize, PDH_RELOG_INFO_SIZE_X64) {
            return PDH_INVALID_ARGUMENT;
        }
        // Copy updated PDH_TIME_INFO back to caller's ANSI struct.
        std::ptr::copy_nonoverlapping(
            wide_info.as_ptr().add(0x10),
            p_relog_info.add(0x10),
            PDH_TIME_INFO_SIZE,
        );
    }
    rc
}

// ============================================================================
// Group 3: PdhLogServiceControlW/A & PdhLogServiceCommandW/A (XP SP3 + pdh.h)
// ============================================================================

unsafe fn log_service_control(
    machine_ptr: *const u8,
    query_ptr: *const u8,
    dw_flags: u32,
    info_buf: *mut u8,
    pcb_size: *mut u32,
    wide: bool,
) -> i32 {
    if !writable(pcb_size as usize, 4) {
        return PDH_INVALID_ARGUMENT;
    }
    let machine = if wide {
        read_wide_opt(machine_ptr.cast())
    } else {
        read_ansi_opt(machine_ptr)
    };
    let machine = match machine {
        Ok(m) => m,
        Err(e) => return e,
    };
    if let Some(ref m) = machine {
        if m.is_empty() {
            return PDH_INVALID_ARGUMENT;
        }
    }
    let query_name = if wide {
        read_wide_opt(query_ptr.cast())
    } else {
        read_ansi_opt(query_ptr)
    };
    let query_name = match query_name {
        Ok(q) => q,
        Err(e) => return e,
    };
    if let Some(ref q) = query_name {
        if q.is_empty() || q.contains(['\\', '/']) || q.encode_utf16().count() > 255 {
            return PDH_INVALID_ARGUMENT;
        }
    }

    match dw_flags & 0x700 {
        0x100 | 0x200 => return PDH_NOT_IMPLEMENTED,
        0x400 => {}
        _ => return PDH_INVALID_ARGUMENT,
    }

    if check_local_server(machine.as_deref()).is_err() {
        return PDH_UNABLE_READ_NAME_STRINGS;
    }

    let _root = match reg_open(PERFDATALOG_QUERIES, KEY_READ) {
        Ok(k) => k,
        Err(_) => return PDH_LOGSVC_NOT_OPENED,
    };
    let qname = query_name.as_deref().unwrap_or("Default");
    let sub_path = format!("{PERFDATALOG_QUERIES}\\{qname}");
    let qkey = match reg_open(&sub_path, KEY_READ) {
        Ok(k) => k,
        Err(_) => return PDH_LOGSVC_QUERY_NOT_FOUND,
    };

    let file_type = reg_query_dword(qkey.0, "Log File Type").unwrap_or(0);
    let auto_interval = reg_query_dword(qkey.0, "Auto Name Interval").unwrap_or(0);
    let auto_format = reg_query_dword(qkey.0, "Log File Auto Format").unwrap_or(u32::MAX);
    let auto_units = reg_query_dword(qkey.0, "Auto Rename Units").unwrap_or(u32::MAX);
    let default_dir = reg_query_string(qkey.0, "Log Default Directory");
    let base_name = reg_query_string(qkey.0, "Base Filename")
        .or_else(|| reg_query_string(qkey.0, "Log Filename"));
    let cmd_file = reg_query_string(qkey.0, "Command File");
    let counters = reg_query_multisz(qkey.0, "Counter List").unwrap_or_default();

    // Serialize trailing string pool in either UTF-16LE or ANSI.
    let mut pool = Vec::<u8>::new();
    let append_str = |pool: &mut Vec<u8>, s: &str| -> Result<usize, i32> {
        let off = pool.len();
        if wide {
            let w = to_wide_z(s);
            for u in w {
                pool.extend_from_slice(&u.to_le_bytes());
            }
        } else {
            let w: Vec<u16> = s.encode_utf16().collect();
            let (mb, _) = wide_to_mb(0, 0, &w, None).map_err(|_| PDH_INVALID_ARGUMENT)?;
            pool.extend_from_slice(&mb);
            pool.push(0);
        }
        Ok(off)
    };

    let dir_off = match default_dir.as_deref() {
        Some(s) if !s.is_empty() => Some(match append_str(&mut pool, s) {
            Ok(o) => o,
            Err(e) => return e,
        }),
        _ => None,
    };
    let base_off = match base_name.as_deref() {
        Some(s) if !s.is_empty() => Some(match append_str(&mut pool, s) {
            Ok(o) => o,
            Err(e) => return e,
        }),
        _ => None,
    };
    let cmd_off = match cmd_file.as_deref() {
        Some(s) if !s.is_empty() => Some(match append_str(&mut pool, s) {
            Ok(o) => o,
            Err(e) => return e,
        }),
        _ => None,
    };
    let counters_off = if !counters.is_empty() {
        let off = pool.len();
        if wide {
            for u in encode_multisz_wide(&counters) {
                pool.extend_from_slice(&u.to_le_bytes());
            }
        } else {
            let mb = match encode_multisz_ansi(&counters) {
                Ok(b) => b,
                Err(e) => return e,
            };
            pool.extend_from_slice(&mb);
        }
        Some(off)
    } else {
        None
    };

    let needed = (PDH_LOGSVC_QUERY_INFO_SIZE_X64 + pool.len()) as u32;
    let cap = pcb_size.read_unaligned();
    if info_buf.is_null() && cap != 0 {
        return PDH_INVALID_ARGUMENT;
    }
    pcb_size.write_unaligned(needed);
    if info_buf.is_null() || cap < needed {
        return PDH_MORE_DATA;
    }
    if !writable(info_buf as usize, needed as usize) {
        return PDH_INVALID_ARGUMENT;
    }

    std::ptr::write_bytes(info_buf, 0, PDH_LOGSVC_QUERY_INFO_SIZE_X64);
    let pool_base = info_buf as usize + PDH_LOGSVC_QUERY_INFO_SIZE_X64;
    if !pool.is_empty() {
        std::ptr::copy_nonoverlapping(
            pool.as_ptr(),
            info_buf.add(PDH_LOGSVC_QUERY_INFO_SIZE_X64),
            pool.len(),
        );
    }

    // Populate Win64 PDH_LOG_SERVICE_QUERY_INFO_W/A (size = 0x60).
    info_buf.add(0x00).cast::<u32>().write_unaligned(needed);
    info_buf.add(0x04).cast::<u32>().write_unaligned(dw_flags);
    if let Some(o) = dir_off {
        info_buf
            .add(0x18)
            .cast::<usize>()
            .write_unaligned(pool_base + o);
    }
    if let Some(o) = base_off {
        info_buf
            .add(0x20)
            .cast::<usize>()
            .write_unaligned(pool_base + o);
    }
    info_buf.add(0x28).cast::<u32>().write_unaligned(file_type);
    info_buf
        .add(0x30)
        .cast::<u32>()
        .write_unaligned(auto_interval);
    info_buf.add(0x34).cast::<u32>().write_unaligned(auto_units);
    if let Some(o) = cmd_off {
        info_buf
            .add(0x38)
            .cast::<usize>()
            .write_unaligned(pool_base + o);
    }
    if let Some(o) = counters_off {
        info_buf
            .add(0x40)
            .cast::<usize>()
            .write_unaligned(pool_base + o);
    }
    info_buf
        .add(0x48)
        .cast::<u32>()
        .write_unaligned(auto_format);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhLogServiceControlW(
    sz_machine_name: LPCWSTR,
    sz_query_name: LPCWSTR,
    dw_flags: u32,
    p_info_buffer: *mut u8,
    lpdw_buffer_size: *mut u32,
) -> i32 {
    log_service_control(
        sz_machine_name.cast(),
        sz_query_name.cast(),
        dw_flags,
        p_info_buffer,
        lpdw_buffer_size,
        true,
    )
}

pub unsafe extern "win64" fn PdhLogServiceControlA(
    sz_machine_name: LPCSTR,
    sz_query_name: LPCSTR,
    dw_flags: u32,
    p_info_buffer: *mut u8,
    lpdw_buffer_size: *mut u32,
) -> i32 {
    log_service_control(
        sz_machine_name,
        sz_query_name,
        dw_flags,
        p_info_buffer,
        lpdw_buffer_size,
        false,
    )
}

fn scm_state_to_pdh_service_status(current_state: u32) -> u32 {
    // Matches XP SP3 `pdh.dll` helpers `0x19dd9` + `0x19e3c`.
    match current_state {
        SERVICE_STOPPED | SERVICE_START_PENDING => 0x2000,
        SERVICE_STOP_PENDING | SERVICE_RUNNING | SERVICE_CONTINUE_PENDING
        | SERVICE_PAUSE_PENDING => 0x1000,
        SERVICE_PAUSED => 0x4000,
        _ => 0x2000,
    }
}

pub unsafe extern "win64" fn PdhLogServiceCommandW(
    sz_machine_name: LPCWSTR,
    sz_query_name: LPCWSTR,
    dw_flags: u32,
    lpdw_status: *mut u32,
) -> i32 {
    let machine = match read_wide_opt(sz_machine_name) {
        Ok(m) => m,
        Err(e) => return e,
    };
    let query_name = match read_wide_opt(sz_query_name) {
        Ok(q) => q,
        Err(e) => return e,
    };
    if !lpdw_status.is_null() && !writable(lpdw_status as usize, 4) {
        return PDH_INVALID_ARGUMENT;
    }
    if dw_flags & 0x02 != 0 {
        return PDH_NOT_IMPLEMENTED;
    }
    if let Err(e) = check_local_server(machine.as_deref()) {
        return e;
    }

    let machine_w = machine.as_deref().map(to_wide_z);
    let h_scm = OpenSCManagerW(
        machine_w.as_ref().map_or(null(), |v| v.as_ptr()),
        null(),
        1, // SC_MANAGER_CONNECT
    );
    if h_scm.is_null() {
        return GetLastError() as i32;
    }
    let _scm_guard = ScHandleGuard(h_scm);

    let svc_name = to_wide_z("PerfDataLog");
    let command = query_name.is_none() && dw_flags & 1 != 0;
    let access = if command && dw_flags & 0x10 != 0 { 0x10 }
        else if command && dw_flags & 0x20 != 0 { 0x20 }
        else if !command && (query_name.is_some() || dw_flags != 0) { 0x100 }
        else { 0 };
    let h_svc = OpenServiceW(h_scm, svc_name.as_ptr(), access | 4); // SERVICE_QUERY_STATUS
    if h_svc.is_null() {
        return GetLastError() as i32;
    }
    let _svc_guard = ScHandleGuard(h_svc);

    let mut status_code = ERROR_SUCCESS;
    let mut svc_status = SERVICE_STATUS::default();

    if query_name.is_none() {
        if dw_flags & 0x01 != 0 {
            if dw_flags & 0x10 != 0 {
                if StartServiceW(h_svc, 0, null()) == 0 {
                    let gle = GetLastError();
                    if gle != 1056 {
                        status_code = gle as i32;
                    }
                }
            } else if dw_flags & 0x20 != 0 {
                if ControlService(h_svc, SERVICE_CONTROL_STOP, &mut svc_status) == 0 {
                    status_code = GetLastError() as i32;
                }
            } else {
                status_code = PDH_UNKNOWN_LOGSVC_COMMAND;
            }
        } else if dw_flags != 0 && ControlService(h_svc, SERVICE_CONTROL_PARAMCHANGE, &mut svc_status) == 0 {
            status_code = GetLastError() as i32;
        }
    } else if ControlService(h_svc, SERVICE_CONTROL_PARAMCHANGE, &mut svc_status) == 0 {
        status_code = GetLastError() as i32;
    }

    if !lpdw_status.is_null() {
        let mut cur = SERVICE_STATUS::default();
        if QueryServiceStatus(h_svc, &mut cur) == 0 {
            return GetLastError() as i32;
        }
        if !writable(lpdw_status as usize, 4) {
            return PDH_INVALID_ARGUMENT;
        }
        lpdw_status.write_unaligned(scm_state_to_pdh_service_status(cur.dwCurrentState));
    }
    status_code
}

pub unsafe extern "win64" fn PdhLogServiceCommandA(
    sz_machine_name: LPCSTR,
    sz_query_name: LPCSTR,
    dw_flags: u32,
    lpdw_status: *mut u32,
) -> i32 {
    let machine = match read_ansi_opt(sz_machine_name) {
        Ok(m) => m,
        Err(e) => return e,
    };
    let query = match read_ansi_opt(sz_query_name) {
        Ok(q) => q,
        Err(e) => return e,
    };
    let machine_w = machine.as_deref().map(to_wide_z);
    let query_w = query.as_deref().map(to_wide_z);
    PdhLogServiceCommandW(
        machine_w.as_ref().map_or(null(), |v| v.as_ptr()),
        query_w.as_ref().map_or(null(), |v| v.as_ptr()),
        dw_flags,
        lpdw_status,
    )
}

// ============================================================================
// Group 4: PLA Helpers & Version Queries
// ============================================================================

pub unsafe extern "win64" fn PlaTimeInfoToMilliSeconds(
    p_time_info: *const u8,
    p_milliseconds: *mut u64,
) -> i32 {
    if !readable(p_time_info as usize, PLA_TIME_INFO_SIZE)
        || !writable(p_milliseconds as usize, 8)
    {
        return PDH_INVALID_ARGUMENT;
    }
    let mut raw = [0u8; PLA_TIME_INFO_SIZE];
    std::ptr::copy_nonoverlapping(p_time_info, raw.as_mut_ptr(), PLA_TIME_INFO_SIZE);
    let info = PlaTimeInfo::from_bytes(&raw);
    if info.w_data_type != PLA_TT_DTYPE_UNITS {
        return PDH_INVALID_ARGUMENT;
    }
    // Exact 32-bit multiply then zero-extend to u64 then * 1000 (`0x64239..0x64288`).
    let seconds: u64 = match info.raw_hi {
        1 => info.raw_lo as u64,
        2 => info.raw_lo.wrapping_mul(60) as u64,
        3 => info.raw_lo.wrapping_mul(3600) as u64,
        4 => info.raw_lo.wrapping_mul(86400) as u64,
        _ => 0,
    };
    p_milliseconds.write_unaligned(seconds.wrapping_mul(1000));
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhiPlaFormatBlanksW(
    sz_server: LPCWSTR,
    sz_buffer: LPWSTR,
) -> i32 {
    if sz_buffer.is_null() {
        return ERROR_SUCCESS;
    }
    let server = match read_wide_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = check_local_server(server.as_deref()) {
        return e;
    }
    let text = match read_wide_opt(sz_buffer) {
        Ok(Some(s)) => s,
        Ok(None) => return ERROR_SUCCESS,
        Err(e) => return e,
    };
    if text.is_empty() {
        return ERROR_SUCCESS;
    }
    let Ok(key) = reg_open(SYSMONLOG_ROOT, KEY_READ) else {
        return ERROR_SUCCESS;
    };
    let Some(repl) = reg_query_string(key.0, "Replace Blanks") else {
        return ERROR_SUCCESS;
    };
    let Some(repl_unit) = repl.encode_utf16().next() else {
        return ERROR_SUCCESS;
    };
    if repl_unit == 0 {
        return ERROR_SUCCESS;
    }
    let wide_len = text.encode_utf16().count();
    if !writable(sz_buffer as usize, (wide_len + 1) * 2) {
        return PDH_INVALID_ARGUMENT;
    }
    for i in 0..wide_len {
        let p = sz_buffer.add(i);
        if p.read_unaligned() == b' ' as u16 {
            p.write_unaligned(repl_unit);
        }
    }
    ERROR_SUCCESS
}

fn parse_leading_u32(s: &str) -> u32 {
    let trimmed = s.trim_start();
    let digits: String = trimmed.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u32>().unwrap_or(0)
}

pub unsafe extern "win64" fn PdhiPlaGetVersion(
    sz_server: LPCWSTR,
    p_version: *mut u8,
) -> i32 {
    if !writable(p_version as usize, PDH_PLA_VERSION_SIZE) {
        return PDH_INVALID_ARGUMENT;
    }
    let server = match read_wide_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = check_local_server(server.as_deref()) {
        return e;
    }
    let key = match reg_open(CURRENT_VERSION_KEY, KEY_READ) {
        Ok(k) => k,
        Err(e) => {
            std::ptr::write_bytes(p_version, 0, PDH_PLA_VERSION_SIZE);
            return map_win32_to_pla_status(e);
        }
    };
    let major = reg_query_string(key.0, "CurrentVersion")
        .map(|s| parse_leading_u32(&s))
        .unwrap_or(0);
    let build = reg_query_string(key.0, "CurrentBuildNumber")
        .map(|s| parse_leading_u32(&s))
        .unwrap_or(0);

    p_version.add(0x00).cast::<u32>().write_unaligned(major);
    p_version.add(0x04).cast::<u32>().write_unaligned(0);
    p_version.add(0x08).cast::<u32>().write_unaligned(build);
    p_version.add(0x0C).cast::<u32>().write_unaligned(0);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhiPla2003SP1Installed(
    sz_server: LPCWSTR,
    pb_installed: *mut BOOL,
) -> i32 {
    if !writable(pb_installed as usize, 4) {
        return PDH_INVALID_ARGUMENT;
    }
    pb_installed.write_unaligned(FALSE);
    let mut ver = [0u8; PDH_PLA_VERSION_SIZE];
    let rc = PdhiPlaGetVersion(sz_server, ver.as_mut_ptr());
    if rc != ERROR_SUCCESS {
        return rc;
    }
    let build = u32::from_le_bytes(ver[8..12].try_into().unwrap());
    if build >= 0x0ECE {
        if let Ok(key) = reg_open(SYSMONLOG_QUERIES, KEY_READ) {
            if let Some(cfg) = reg_query_dword(key.0, "Configuration") {
                if cfg & 1 != 0 {
                    pb_installed.write_unaligned(TRUE);
                }
            }
        }
    }
    ERROR_SUCCESS
}

// ============================================================================
// Group 4: PLA Collection Lifecycle, Info, Validation, Items & Schedules
// ============================================================================

unsafe fn write_pla_info_fields(hkey: HANDLE, p_info: *const u8) -> Result<(), i32> {
    let mask = p_info.add(0x00).cast::<u32>().read_unaligned();
    let log_type = if mask & PLA_INFO_FLAG_TYPE != 0 {
        p_info.add(0x18).cast::<u32>().read_unaligned()
    } else {
        reg_query_dword(hkey, "Log Type").unwrap_or(PLA_COUNTER_LOG)
    };

    if mask & PLA_INFO_FLAG_AUTOFORMAT != 0 {
        let v = p_info.add(0x4C).cast::<u32>().read_unaligned();
        reg_set_dword(hkey, "Log File Auto Format", v).map_err(map_win32_to_pla_status)?;
    }
    if mask & PLA_INFO_FLAG_SERIAL != 0 {
        let v = p_info.add(0x50).cast::<u32>().read_unaligned();
        reg_set_dword(hkey, "Log File Serial Number", v).map_err(map_win32_to_pla_status)?;
    }
    if mask & PLA_INFO_FLAG_REPEAT != 0 {
        let mut raw = [0u8; PLA_TIME_INFO_SIZE];
        std::ptr::copy_nonoverlapping(p_info.add(0x98), raw.as_mut_ptr(), PLA_TIME_INFO_SIZE);
        reg_set_time(hkey, "Repeat Schedule", PlaTimeInfo::from_bytes(&raw))
            .map_err(map_win32_to_pla_status)?;
    }
    if mask & PLA_INFO_FLAG_EOFCMD != 0 {
        let ptr = p_info.add(0x58).cast::<usize>().read_unaligned() as LPCWSTR;
        let s = read_wide_opt(ptr)?.unwrap_or_default();
        reg_set_string(hkey, "EOF Command File", &s, REG_SZ).map_err(map_win32_to_pla_status)?;
    }
    if mask & PLA_INFO_FLAG_CREATENEWFILE != 0 {
        let mut raw = [0u8; PLA_TIME_INFO_SIZE];
        std::ptr::copy_nonoverlapping(p_info.add(0x88), raw.as_mut_ptr(), PLA_TIME_INFO_SIZE);
        reg_set_time(hkey, "Create New File", PlaTimeInfo::from_bytes(&raw))
            .map_err(map_win32_to_pla_status)?;
    }
    if mask & PLA_INFO_FLAG_MAXSIZE != 0 {
        let v = p_info.add(0x1C).cast::<u32>().read_unaligned();
        reg_set_dword(hkey, "Log File Max Size", v).map_err(map_win32_to_pla_status)?;
    }
    if mask & PLA_INFO_FLAG_FORMAT != 0 {
        let v = p_info.add(0x48).cast::<u32>().read_unaligned();
        reg_set_dword(hkey, "Log File Type", v).map_err(map_win32_to_pla_status)?;
    }
    if mask & PLA_INFO_FLAG_SQLNAME != 0 {
        let ptr = p_info.add(0x40).cast::<usize>().read_unaligned() as LPCWSTR;
        let s = read_wide_opt(ptr)?.unwrap_or_default();
        reg_set_string(hkey, "Sql Log Base Name", &s, REG_SZ).map_err(map_win32_to_pla_status)?;
    }
    if mask & PLA_INFO_FLAG_FILENAME != 0 {
        let ptr = p_info.add(0x38).cast::<usize>().read_unaligned() as LPCWSTR;
        let s = read_wide_opt(ptr)?.unwrap_or_default();
        reg_set_string(hkey, "Log File Base Name", &s, REG_SZ)
            .map_err(map_win32_to_pla_status)?;
    }
    if mask & PLA_INFO_FLAG_DEFAULTDIR != 0 {
        let ptr = p_info.add(0x30).cast::<usize>().read_unaligned() as LPCWSTR;
        let s = read_wide_opt(ptr)?.unwrap_or_default();
        reg_set_string(hkey, "Log File Folder", &s, REG_SZ).map_err(map_win32_to_pla_status)?;
    }
    if mask & PLA_INFO_FLAG_DATASTORE != 0 {
        let v = p_info.add(0x60).cast::<u32>().read_unaligned();
        reg_set_dword(hkey, "Data Store Attributes", v).map_err(map_win32_to_pla_status)?;
    }
    if mask & PLA_INFO_FLAG_START != 0 {
        let mut raw = [0u8; PLA_TIME_INFO_SIZE];
        std::ptr::copy_nonoverlapping(p_info.add(0x68), raw.as_mut_ptr(), PLA_TIME_INFO_SIZE);
        reg_set_time(hkey, "Start", PlaTimeInfo::from_bytes(&raw))
            .map_err(map_win32_to_pla_status)?;
    }
    if mask & PLA_INFO_FLAG_STOP != 0 {
        let mut raw = [0u8; PLA_TIME_INFO_SIZE];
        std::ptr::copy_nonoverlapping(p_info.add(0x78), raw.as_mut_ptr(), PLA_TIME_INFO_SIZE);
        reg_set_time(hkey, "Stop", PlaTimeInfo::from_bytes(&raw))
            .map_err(map_win32_to_pla_status)?;
    }

    match log_type {
        PLA_COUNTER_LOG => {
            if mask & PLA_INFO_FLAG_INTERVAL != 0 {
                let mut raw = [0u8; PLA_TIME_INFO_SIZE];
                std::ptr::copy_nonoverlapping(
                    p_info.add(0xE0),
                    raw.as_mut_ptr(),
                    PLA_TIME_INFO_SIZE,
                );
                reg_set_time(hkey, "Sample Interval", PlaTimeInfo::from_bytes(&raw))
                    .map_err(map_win32_to_pla_status)?;
            }
            if mask & PLA_INFO_FLAG_COUNTERS != 0 {
                let ptr = p_info.add(0xC0).cast::<usize>().read_unaligned() as LPCWSTR;
                let items = read_multisz_wide(ptr)?;
                reg_set_multisz(hkey, "Counter List", &items).map_err(map_win32_to_pla_status)?;
            }
        }
        PLA_TRACE_LOG => {
            if mask & PLA_INFO_FLAG_BUFFERSIZE != 0 {
                let v = p_info.add(0xF0).cast::<u32>().read_unaligned();
                reg_set_dword(hkey, "Trace Buffer Size", v).map_err(map_win32_to_pla_status)?;
            }
            if mask & PLA_INFO_FLAG_MINBUFFERS != 0 {
                let v = p_info.add(0xEC).cast::<u32>().read_unaligned();
                reg_set_dword(hkey, "Trace Buffer Min Count", v)
                    .map_err(map_win32_to_pla_status)?;
            }
            if mask & PLA_INFO_FLAG_MAXBUFFERS != 0 {
                let v = p_info.add(0xE8).cast::<u32>().read_unaligned();
                reg_set_dword(hkey, "Trace Buffer Max Count", v)
                    .map_err(map_win32_to_pla_status)?;
            }
            if mask & PLA_INFO_FLAG_FLUSHTIMER != 0 {
                let v = p_info.add(0xF4).cast::<u32>().read_unaligned();
                reg_set_dword(hkey, "Trace Buffer Flush Interval", v)
                    .map_err(map_win32_to_pla_status)?;
            }
            if mask & PLA_INFO_FLAG_MODE != 0 {
                let v = p_info.add(0xE0).cast::<u32>().read_unaligned();
                reg_set_dword(hkey, "Trace Mode", v).map_err(map_win32_to_pla_status)?;
            }
            if mask & PLA_INFO_FLAG_LOGGERNAME != 0 {
                let ptr = p_info.add(0xD8).cast::<usize>().read_unaligned() as LPCWSTR;
                let s = read_wide_opt(ptr)?.unwrap_or_default();
                reg_set_string(hkey, "Trace Logger Name", &s, REG_SZ)
                    .map_err(map_win32_to_pla_status)?;
            }
            if mask & PLA_INFO_FLAG_PROVIDERS != 0 {
                let ptr = p_info.add(0xC0).cast::<usize>().read_unaligned() as LPCWSTR;
                let items = read_multisz_wide(ptr)?;
                reg_set_multisz(hkey, "Trace Provider List", &items)
                    .map_err(map_win32_to_pla_status)?;
                reg_set_dword(hkey, "Trace Provider Count", items.len() as u32)
                    .map_err(map_win32_to_pla_status)?;
            }
        }
        PLA_ALERT => {
            let alert_flags = p_info.add(0xB8).cast::<u32>().read_unaligned();
            if alert_flags & PLA_INFO_FLAG_PROVIDERS != 0 {
                let ptr = p_info.add(0xF8).cast::<usize>().read_unaligned() as LPCWSTR;
                let s = read_wide_opt(ptr)?.unwrap_or_default();
                reg_set_string(hkey, "Command File", &s, REG_SZ)
                    .map_err(map_win32_to_pla_status)?;
            }
        }
        _ => {}
    }

    touch_last_modified(hkey).map_err(map_win32_to_pla_status)?;
    Ok(())
}

pub unsafe extern "win64" fn PdhPlaValidateInfoW(
    sz_name: LPCWSTR,
    sz_server: LPCWSTR,
    p_info: *const u8,
) -> i32 {
    if !readable(p_info as usize, PDH_PLA_INFO_SIZE_X64) {
        return PDH_INVALID_ARGUMENT;
    }
    let name = match read_wide_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let server = match read_wide_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = check_local_server(server.as_deref()) {
        return e;
    }

    let mask = p_info.add(0x00).cast::<u32>().read_unaligned();
    let existing_type = find_collection_key(&name, KEY_READ)
        .ok()
        .and_then(|(_, k)| reg_query_dword(k.0, "Log Type"));

    let mut had_warning = false;
    let eff_type = if mask & PLA_INFO_FLAG_TYPE != 0 {
        let t = p_info.add(0x18).cast::<u32>().read_unaligned();
        if t > PLA_ALERT {
            return PDH_PLA_VALIDATION_ERROR;
        }
        if let Some(et) = existing_type {
            if et != t {
                return PDH_PLA_VALIDATION_ERROR;
            }
        }
        t
    } else if let Some(et) = existing_type {
        et
    } else {
        PLA_COUNTER_LOG
    };

    // Validate dwFileFormat compatibility with dwType (`0x6d6cc..0x6d720`).
    if mask & PLA_INFO_FLAG_FORMAT != 0 && eff_type != PLA_ALERT {
        let fmt = p_info.add(0x48).cast::<u32>().read_unaligned();
        let valid = match eff_type {
            PLA_COUNTER_LOG => matches!(fmt, 0..=3 | 6),
            PLA_TRACE_LOG => matches!(fmt, 4 | 5),
            _ => true,
        };
        if !valid {
            return PDH_PLA_VALIDATION_ERROR;
        }
    }

    // Validate dwAutoNameFormat (`0..=6` or `u32::MAX`).
    if mask & PLA_INFO_FLAG_AUTOFORMAT != 0 {
        let auto_fmt = p_info.add(0x4C).cast::<u32>().read_unaligned();
        if auto_fmt != u32::MAX && auto_fmt > 6 {
            return PDH_PLA_VALIDATION_ERROR;
        }
    }

    // Validate Start/Stop schedule ordering when both are DATETIME (`0x6d740+`).
    if mask & (PLA_INFO_FLAG_START | PLA_INFO_FLAG_STOP)
        == (PLA_INFO_FLAG_START | PLA_INFO_FLAG_STOP)
    {
        let mut sraw = [0u8; PLA_TIME_INFO_SIZE];
        let mut eraw = [0u8; PLA_TIME_INFO_SIZE];
        std::ptr::copy_nonoverlapping(p_info.add(0x68), sraw.as_mut_ptr(), PLA_TIME_INFO_SIZE);
        std::ptr::copy_nonoverlapping(p_info.add(0x78), eraw.as_mut_ptr(), PLA_TIME_INFO_SIZE);
        let st = PlaTimeInfo::from_bytes(&sraw);
        let et = PlaTimeInfo::from_bytes(&eraw);
        if st.w_data_type == PLA_TT_DTYPE_DATETIME
            && et.w_data_type == PLA_TT_DTYPE_DATETIME
            && st.datetime() > 0
            && et.datetime() > 0
            && et.datetime() != MAX_TIME_VALUE
            && st.datetime() > et.datetime()
        {
            return PDH_PLA_ERROR_SCHEDULE_ELAPSED;
        }
    }

    // Validate counter paths if provided in Counter Log info.
    if eff_type == PLA_COUNTER_LOG && mask & PLA_INFO_FLAG_COUNTERS != 0 {
        let ptr = p_info.add(0xC0).cast::<usize>().read_unaligned() as LPCWSTR;
        let items = match read_multisz_wide(ptr) {
            Ok(v) => v,
            Err(e) => return e,
        };
        for item in &items {
            if !item.starts_with('\\') {
                had_warning = true;
            }
        }
    }

    if had_warning {
        PDH_PLA_VALIDATION_WARNING
    } else {
        ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn PdhPlaCreateW(
    sz_name: LPCWSTR,
    sz_server: LPCWSTR,
    p_info: *const u8,
) -> i32 {
    if !readable(p_info as usize, PDH_PLA_INFO_SIZE_X64) {
        return PDH_INVALID_ARGUMENT;
    }
    let name = match read_wide_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    if name.contains(['\\', '/']) {
        return PDH_INVALID_ARGUMENT;
    }
    let server = match read_wide_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = check_local_server(server.as_deref()) {
        return e;
    }

    if find_collection_key(&name, KEY_READ).is_ok() {
        return PDH_PLA_COLLECTION_ALREADY_EXISTS;
    }

    let val_rc = PdhPlaValidateInfoW(sz_name, sz_server, p_info);
    if val_rc != ERROR_SUCCESS && val_rc != PDH_PLA_VALIDATION_WARNING {
        return val_rc;
    }

    if let Err(e) = ensure_sysmonlog_queries_root(true) {
        return e;
    }

    let full = format!("{SYSMONLOG_QUERIES}\\{name}");
    let (hkey, _) = match reg_create(&full, KEY_ALL_ACCESS) {
        Ok((_, 2)) => return PDH_PLA_COLLECTION_ALREADY_EXISTS,
        Ok(pair) => pair,
        Err(e) => return map_win32_to_pla_status(e),
    };

    let mask = p_info.add(0x00).cast::<u32>().read_unaligned();
    let log_type = if mask & PLA_INFO_FLAG_TYPE != 0 {
        p_info.add(0x18).cast::<u32>().read_unaligned()
    } else {
        PLA_COUNTER_LOG
    };

    // Write required defaults matching `0x65ed5` & `0x63120`.
    if let Err(e) = reg_set_string(hkey.0, "Collection Name", &name, REG_SZ)
        .and_then(|_| reg_set_dword(hkey.0, "Current State", 0))
        .and_then(|_| reg_set_dword(hkey.0, "Log Type", log_type))
        .and_then(|_| {
            let default_fmt = if log_type == PLA_TRACE_LOG { 4 } else { 2 };
            reg_set_dword(hkey.0, "Log File Type", default_fmt)
        })
        .and_then(|_| reg_set_dword(hkey.0, "Log File Auto Format", 1))
        .and_then(|_| reg_set_dword(hkey.0, "Log File Serial Number", 1))
        .and_then(|_| reg_set_dword(hkey.0, "Data Store Attributes", 0))
        .and_then(|_| {
            reg_set_time(
                hkey.0,
                "Start",
                PlaTimeInfo::from_datetime(PLA_TT_TTYPE_START, PLA_AUTO_MODE_NONE, MAX_TIME_VALUE),
            )
        })
        .and_then(|_| {
            reg_set_time(
                hkey.0,
                "Stop",
                PlaTimeInfo::from_datetime(PLA_TT_TTYPE_STOP, PLA_AUTO_MODE_NONE, MAX_TIME_VALUE),
            )
        })
    {
        drop(hkey);
        let _ = PdhPlaDeleteW(sz_name, sz_server);
        return map_win32_to_pla_status(e);
    }

    if log_type == PLA_TRACE_LOG {
        for (field, value) in [
            ("Trace Provider Count", 0), ("Trace Buffer Size", 8),
            ("Trace Buffer Min Count", 2), ("Trace Buffer Max Count", 25),
            ("Trace Buffer Flush Interval", 0), ("Trace Mode", 0), ("Trace Flags", 0),
        ] {
            if let Err(e) = reg_set_dword(hkey.0, field, value) {
                drop(hkey);
                let _ = PdhPlaDeleteW(sz_name, sz_server);
                return map_win32_to_pla_status(e);
            }
        }
    }

    if let Err(e) = write_pla_info_fields(hkey.0, p_info) {
        drop(hkey);
        let _ = PdhPlaDeleteW(sz_name, sz_server);
        return e;
    }

    // Apply RunAs if masked (`0x6e857..0x6e968`).
    if mask & PLA_INFO_FLAG_USER != 0 {
        let user_ptr = p_info.add(0x08).cast::<usize>().read_unaligned() as LPCWSTR;
        let pass_ptr = p_info.add(0x10).cast::<usize>().read_unaligned() as LPCWSTR;
        drop(hkey);
        let runas_rc = PdhPlaSetRunAsW(sz_name, sz_server, user_ptr, pass_ptr);
        if runas_rc != ERROR_SUCCESS {
            let _ = PdhPlaDeleteW(sz_name, sz_server);
            return runas_rc;
        }
    }

    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhPlaDeleteW(sz_name: LPCWSTR, sz_server: LPCWSTR) -> i32 {
    let name = match read_wide_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let server = match read_wide_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = check_local_server(server.as_deref()) {
        return e;
    }
    let (sub, key) = match find_collection_key(&name, KEY_READ) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if collect102::is_running(&sub) || reg_query_dword(key.0, "Current State").unwrap_or(0) == 1 {
        return PDH_PLA_ERROR_SCHEDULE_OVERLAP;
    }
    drop(key);

    let root = match reg_open(SYSMONLOG_QUERIES, KEY_ALL_ACCESS) {
        Ok(k) => k,
        Err(e) => return map_win32_to_pla_status(e),
    };
    let sub_w = to_wide_z(&sub);
    let rc = RegDeleteKeyW(root.0, sub_w.as_ptr());
    map_win32_to_pla_status(rc)
}

pub unsafe extern "win64" fn PdhPlaDeleteA(sz_name: LPCSTR, sz_server: LPCSTR) -> i32 {
    let name = match read_ansi_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let server = match read_ansi_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let name_w = to_wide_z(&name);
    let server_w = server.as_deref().map(to_wide_z);
    PdhPlaDeleteW(
        name_w.as_ptr(),
        server_w.as_ref().map_or(null(), |v| v.as_ptr()),
    )
}

pub unsafe extern "win64" fn PdhPlaEnumCollectionsW(
    sz_server: LPCWSTR,
    pcch_buffer: *mut u32,
    msz_collections: LPWSTR,
) -> i32 {
    if !writable(pcch_buffer as usize, 4) {
        return PDH_INVALID_ARGUMENT;
    }
    let server = match read_wide_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = check_local_server(server.as_deref()) {
        return e;
    }
    let mut names = Vec::new();
    if let Ok(root) = reg_open(SYSMONLOG_QUERIES, KEY_READ) {
        for sub in reg_enum_subkeys(root.0) {
            let full = format!("{SYSMONLOG_QUERIES}\\{sub}");
            let display = reg_open(&full, KEY_READ)
                .ok()
                .and_then(|k| reg_query_string(k.0, "Collection Name"))
                .filter(|s| !s.is_empty())
                .unwrap_or(sub);
            names.push(display);
        }
    }
    write_multisz_wide_out(&names, msz_collections, pcch_buffer, PDH_INSUFFICIENT_BUFFER)
}

pub unsafe extern "win64" fn PdhPlaGetInfoW(
    sz_name: LPCWSTR,
    sz_server: LPCWSTR,
    pcb_size: *mut u32,
    p_info: *mut u8,
) -> i32 {
    if !writable(pcb_size as usize, 4) {
        return PDH_INVALID_ARGUMENT;
    }
    let name = match read_wide_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let server = match read_wide_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = check_local_server(server.as_deref()) {
        return e;
    }
    let supplied_size = pcb_size.read_unaligned();
    let (_, key) = match find_collection_key(&name, KEY_READ) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let req_mask = if !p_info.is_null() && supplied_size >= 4 {
        if !readable(p_info as usize, 4) {
            return PDH_INVALID_ARGUMENT;
        }
        let m = p_info.cast::<u32>().read_unaligned();
        if m == 0 {
            u32::MAX
        } else {
            m
        }
    } else {
        u32::MAX
    };

    let log_type = reg_query_dword(key.0, "Log Type").unwrap_or(PLA_COUNTER_LOG);
    let mut pool = Vec::<u16>::new();

    let push_wide_z = |pool: &mut Vec<u16>, s: &str| -> usize {
        let off = pool.len();
        pool.extend(s.encode_utf16());
        pool.push(0);
        off
    };
    let push_multisz = |pool: &mut Vec<u16>, items: &[String]| -> usize {
        let off = pool.len();
        pool.extend(encode_multisz_wide(items));
        off
    };

    let base_name_off = if req_mask & PLA_INFO_FLAG_FILENAME != 0 {
        reg_query_string(key.0, "Log File Base Name").map(|s| push_wide_z(&mut pool, &s))
    } else {
        None
    };
    let user_off = if req_mask & PLA_INFO_FLAG_USER != 0 {
        reg_query_string(key.0, "Run As").map(|s| push_wide_z(&mut pool, &s))
    } else {
        None
    };
    let folder_off = if req_mask & PLA_INFO_FLAG_DEFAULTDIR != 0 {
        reg_query_string(key.0, "Log File Folder").map(|s| push_wide_z(&mut pool, &s))
    } else {
        None
    };
    let eof_off = if req_mask & PLA_INFO_FLAG_EOFCMD != 0 {
        reg_query_string(key.0, "EOF Command File").map(|s| push_wide_z(&mut pool, &s))
    } else {
        None
    };
    let sql_off = if req_mask & PLA_INFO_FLAG_SQLNAME != 0 {
        reg_query_string(key.0, "Sql Log Base Name").map(|s| push_wide_z(&mut pool, &s))
    } else {
        None
    };
    let counters_off = if log_type == PLA_COUNTER_LOG && req_mask & PLA_INFO_FLAG_COUNTERS != 0 {
        reg_query_multisz(key.0, "Counter List").map(|v| push_multisz(&mut pool, &v))
    } else {
        None
    };
    let providers_off = if log_type == PLA_TRACE_LOG && req_mask & PLA_INFO_FLAG_PROVIDERS != 0 {
        reg_query_multisz(key.0, "Trace Provider List").map(|v| push_multisz(&mut pool, &v))
    } else {
        None
    };
    let logger_off = if log_type == PLA_TRACE_LOG && req_mask & PLA_INFO_FLAG_LOGGERNAME != 0 {
        reg_query_string(key.0, "Trace Logger Name").map(|s| push_wide_z(&mut pool, &s))
    } else {
        None
    };
    let alert_cmd_off = if log_type == PLA_ALERT && req_mask & PLA_INFO_FLAG_PROVIDERS != 0 {
        reg_query_string(key.0, "Command File").map(|s| push_wide_z(&mut pool, &s))
    } else {
        None
    };

    let needed = (PDH_PLA_INFO_SIZE_X64 + pool.len() * 2) as u32;
    pcb_size.write_unaligned(needed);

    // Matches `0x6c5eb` (`PdhPlaGetLogFileNameW` probes size with `p_info == NULL` expecting `ERROR_SUCCESS`).
    if p_info.is_null() {
        return ERROR_SUCCESS;
    }
    if supplied_size < needed {
        return PDH_INSUFFICIENT_BUFFER;
    }
    if !writable(p_info as usize, needed as usize) {
        return PDH_INVALID_ARGUMENT;
    }

    std::ptr::write_bytes(p_info, 0, PDH_PLA_INFO_SIZE_X64);
    let pool_base = p_info as usize + PDH_PLA_INFO_SIZE_X64;
    for (i, &u) in pool.iter().enumerate() {
        (pool_base as *mut u16).add(i).write_unaligned(u);
    }

    let mut out_mask = PLA_INFO_FLAG_TYPE;
    p_info.add(0x18).cast::<u32>().write_unaligned(log_type);

    if req_mask & PLA_INFO_FLAG_AUTOFORMAT != 0 {
        if let Some(v) = reg_query_dword(key.0, "Log File Auto Format") {
            p_info.add(0x4C).cast::<u32>().write_unaligned(v);
            out_mask |= PLA_INFO_FLAG_AUTOFORMAT;
        }
    }
    if req_mask & PLA_INFO_FLAG_SERIAL != 0 {
        if let Some(v) = reg_query_dword(key.0, "Log File Serial Number") {
            p_info.add(0x50).cast::<u32>().write_unaligned(v);
            out_mask |= PLA_INFO_FLAG_SERIAL;
        }
    }
    if req_mask & PLA_INFO_FLAG_REPEAT != 0 {
        if let Some(t) = reg_query_time(key.0, "Repeat Schedule") {
            let b = t.to_bytes();
            std::ptr::copy_nonoverlapping(b.as_ptr(), p_info.add(0x98), PLA_TIME_INFO_SIZE);
            out_mask |= PLA_INFO_FLAG_REPEAT;
        }
    }
    if req_mask & PLA_INFO_FLAG_STATUS != 0 {
        if let Some(v) = reg_query_dword(key.0, "Current State") {
            p_info.add(0xA8).cast::<u32>().write_unaligned(v);
            out_mask |= PLA_INFO_FLAG_STATUS;
        }
    }
    if req_mask & PLA_INFO_FLAG_FORMAT != 0 {
        if let Some(v) = reg_query_dword(key.0, "Log File Type") {
            p_info.add(0x48).cast::<u32>().write_unaligned(v);
            out_mask |= PLA_INFO_FLAG_FORMAT;
        }
    }
    if req_mask & PLA_INFO_FLAG_MAXSIZE != 0 {
        if let Some(v) = reg_query_dword(key.0, "Log File Max Size") {
            p_info.add(0x1C).cast::<u32>().write_unaligned(v);
            out_mask |= PLA_INFO_FLAG_MAXSIZE;
        }
    }
    if req_mask & PLA_INFO_FLAG_DATASTORE != 0 {
        if let Some(v) = reg_query_dword(key.0, "Data Store Attributes") {
            p_info.add(0x60).cast::<u32>().write_unaligned(v);
            out_mask |= PLA_INFO_FLAG_DATASTORE;
        }
    }
    if req_mask & PLA_INFO_FLAG_CREATENEWFILE != 0 {
        if let Some(t) = reg_query_time(key.0, "Create New File") {
            let b = t.to_bytes();
            std::ptr::copy_nonoverlapping(b.as_ptr(), p_info.add(0x88), PLA_TIME_INFO_SIZE);
            out_mask |= PLA_INFO_FLAG_CREATENEWFILE;
        }
    }
    if req_mask & PLA_INFO_FLAG_STOP != 0 {
        if let Some(t) = reg_query_time(key.0, "Stop") {
            let b = t.to_bytes();
            std::ptr::copy_nonoverlapping(b.as_ptr(), p_info.add(0x78), PLA_TIME_INFO_SIZE);
            out_mask |= PLA_INFO_FLAG_STOP;
        }
    }
    if req_mask & PLA_INFO_FLAG_START != 0 {
        if let Some(t) = reg_query_time(key.0, "Start") {
            let b = t.to_bytes();
            std::ptr::copy_nonoverlapping(b.as_ptr(), p_info.add(0x68), PLA_TIME_INFO_SIZE);
            out_mask |= PLA_INFO_FLAG_START;
        }
    }
    if let Some(off) = user_off {
        p_info
            .add(0x08)
            .cast::<usize>()
            .write_unaligned(pool_base + off * 2);
        out_mask |= PLA_INFO_FLAG_USER;
    }
    if let Some(off) = folder_off {
        p_info
            .add(0x30)
            .cast::<usize>()
            .write_unaligned(pool_base + off * 2);
        out_mask |= PLA_INFO_FLAG_DEFAULTDIR;
    }
    if let Some(off) = base_name_off {
        p_info
            .add(0x38)
            .cast::<usize>()
            .write_unaligned(pool_base + off * 2);
        out_mask |= PLA_INFO_FLAG_FILENAME;
    }
    if let Some(off) = sql_off {
        p_info
            .add(0x40)
            .cast::<usize>()
            .write_unaligned(pool_base + off * 2);
        out_mask |= PLA_INFO_FLAG_SQLNAME;
    }
    if let Some(off) = eof_off {
        p_info
            .add(0x58)
            .cast::<usize>()
            .write_unaligned(pool_base + off * 2);
        out_mask |= PLA_INFO_FLAG_EOFCMD;
    }

    match log_type {
        PLA_COUNTER_LOG => {
            p_info.add(0xB8).cast::<u32>().write_unaligned(PLA_COUNTER_LOG);
            if let Some(off) = counters_off {
                p_info
                    .add(0xC0)
                    .cast::<usize>()
                    .write_unaligned(pool_base + off * 2);
                out_mask |= PLA_INFO_FLAG_COUNTERS;
            }
            if req_mask & PLA_INFO_FLAG_INTERVAL != 0 {
                if let Some(t) = reg_query_time(key.0, "Sample Interval") {
                    let b = t.to_bytes();
                    std::ptr::copy_nonoverlapping(b.as_ptr(), p_info.add(0xE0), PLA_TIME_INFO_SIZE);
                    out_mask |= PLA_INFO_FLAG_INTERVAL;
                }
            }
        }
        PLA_TRACE_LOG => {
            p_info.add(0xB8).cast::<u32>().write_unaligned(PLA_TRACE_LOG);
            if let Some(off) = providers_off {
                p_info
                    .add(0xC0)
                    .cast::<usize>()
                    .write_unaligned(pool_base + off * 2);
                out_mask |= PLA_INFO_FLAG_PROVIDERS;
            }
            if let Some(off) = logger_off {
                p_info
                    .add(0xD8)
                    .cast::<usize>()
                    .write_unaligned(pool_base + off * 2);
                out_mask |= PLA_INFO_FLAG_LOGGERNAME;
            }
            if req_mask & PLA_INFO_FLAG_MODE != 0 {
                if let Some(v) = reg_query_dword(key.0, "Trace Mode") {
                    p_info.add(0xE0).cast::<u32>().write_unaligned(v);
                    out_mask |= PLA_INFO_FLAG_MODE;
                }
            }
            if req_mask & PLA_INFO_FLAG_MAXBUFFERS != 0 {
                if let Some(v) = reg_query_dword(key.0, "Trace Buffer Max Count") {
                    p_info.add(0xE8).cast::<u32>().write_unaligned(v);
                    out_mask |= PLA_INFO_FLAG_MAXBUFFERS;
                }
            }
            if req_mask & PLA_INFO_FLAG_MINBUFFERS != 0 {
                if let Some(v) = reg_query_dword(key.0, "Trace Buffer Min Count") {
                    p_info.add(0xEC).cast::<u32>().write_unaligned(v);
                    out_mask |= PLA_INFO_FLAG_MINBUFFERS;
                }
            }
            if req_mask & PLA_INFO_FLAG_BUFFERSIZE != 0 {
                if let Some(v) = reg_query_dword(key.0, "Trace Buffer Size") {
                    p_info.add(0xF0).cast::<u32>().write_unaligned(v);
                    out_mask |= PLA_INFO_FLAG_BUFFERSIZE;
                }
            }
            if req_mask & PLA_INFO_FLAG_FLUSHTIMER != 0 {
                if let Some(v) = reg_query_dword(key.0, "Trace Buffer Flush Interval") {
                    p_info.add(0xF4).cast::<u32>().write_unaligned(v);
                    out_mask |= PLA_INFO_FLAG_FLUSHTIMER;
                }
            }
        }
        PLA_ALERT => {
            if let Some(off) = alert_cmd_off {
                p_info
                    .add(0xB8)
                    .cast::<u32>()
                    .write_unaligned(PLA_INFO_FLAG_PROVIDERS);
                p_info
                    .add(0xF8)
                    .cast::<usize>()
                    .write_unaligned(pool_base + off * 2);
            }
        }
        _ => {}
    }

    p_info.add(0x00).cast::<u32>().write_unaligned(out_mask);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhPlaSetInfoW(
    sz_name: LPCWSTR,
    sz_server: LPCWSTR,
    p_info: *const u8,
) -> i32 {
    if !readable(p_info as usize, PDH_PLA_INFO_SIZE_X64) {
        return PDH_INVALID_ARGUMENT;
    }
    let name = match read_wide_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let server = match read_wide_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = check_local_server(server.as_deref()) {
        return e;
    }
    let (_, key) = match find_collection_key(&name, KEY_ALL_ACCESS) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let val_rc = PdhPlaValidateInfoW(sz_name, sz_server, p_info);
    if val_rc != ERROR_SUCCESS && val_rc != PDH_PLA_VALIDATION_WARNING {
        return val_rc;
    }
    if let Err(e) = write_pla_info_fields(key.0, p_info) {
        return e;
    }
    let mask = p_info.add(0x00).cast::<u32>().read_unaligned();
    if mask & PLA_INFO_FLAG_USER != 0 {
        let user_ptr = p_info.add(0x08).cast::<usize>().read_unaligned() as LPCWSTR;
        let pass_ptr = p_info.add(0x10).cast::<usize>().read_unaligned() as LPCWSTR;
        drop(key);
        return PdhPlaSetRunAsW(sz_name, sz_server, user_ptr, pass_ptr);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhPlaAddItemW(
    sz_name: LPCWSTR,
    sz_server: LPCWSTR,
    p_item: *const u8,
) -> i32 {
    if !readable(p_item as usize, PDH_PLA_ITEM_SIZE_X64) {
        return PDH_INVALID_ARGUMENT;
    }
    let name = match read_wide_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let server = match read_wide_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = check_local_server(server.as_deref()) {
        return e;
    }
    let (_, key) = match find_collection_key(&name, KEY_ALL_ACCESS) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let item_type = p_item.add(0x00).cast::<u32>().read_unaligned();
    let log_type = reg_query_dword(key.0, "Log Type").unwrap_or(PLA_COUNTER_LOG);
    if item_type != log_type {
        return PDH_PLA_ERROR_TYPE_MISMATCH;
    }

    let primary_ptr = p_item.add(0x08).cast::<usize>().read_unaligned() as LPCWSTR;
    let primary = match read_wide_opt(primary_ptr) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };

    match item_type {
        PLA_COUNTER_LOG => {
            // Translate via PdhTranslate009CounterW when possible (`0x6398f`).
            let mut stored = primary.clone();
            let pw = to_wide_z(&primary);
            let mut buf = [0u16; 1024];
            let mut cch = buf.len() as u32;
            if PdhTranslate009CounterW(pw.as_ptr(), buf.as_mut_ptr(), &mut cch) == ERROR_SUCCESS {
                let len = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
                if len > 0 {
                    stored = String::from_utf16_lossy(&buf[..len]);
                }
            }
            let mut list = reg_query_multisz(key.0, "Counter List").unwrap_or_default();
            if !list.iter().any(|s| s.eq_ignore_ascii_case(&stored)) {
                list.push(stored);
            }
            if let Err(e) = reg_set_multisz(key.0, "Counter List", &list) {
                return map_win32_to_pla_status(e);
            }
        }
        PLA_TRACE_LOG => {
            let mut list = reg_query_multisz(key.0, "Trace Provider List").unwrap_or_default();
            let mut fields = Vec::new();
            for (off, name) in [(0x10, "Trace Provider Flags"), (0x18, "Trace Provider Levels")] {
                let ptr = p_item.add(off).cast::<LPCWSTR>().read_unaligned();
                match read_wide_opt(ptr) {
                    Err(e) => return e,
                    Ok(Some(v)) if !v.is_empty() => fields.push((name, v)),
                    _ => {}
                }
            }
            list.push(primary);
            if let Err(e) = reg_set_multisz(key.0, "Trace Provider List", &list)
                .and_then(|_| reg_set_dword(key.0, "Trace Provider Count", list.len() as u32))
            {
                return map_win32_to_pla_status(e);
            }
            for (name, value) in fields {
                let mut items = reg_query_multisz(key.0, name).unwrap_or_default();
                items.push(value);
                if let Err(e) = reg_set_multisz(key.0, name, &items) {
                    return map_win32_to_pla_status(e);
                }
            }
        }
        _ => return PDH_INVALID_ARGUMENT,
    }
    match touch_last_modified(key.0) {
        Ok(()) => ERROR_SUCCESS,
        Err(e) => map_win32_to_pla_status(e),
    }
}

pub unsafe extern "win64" fn PdhPlaSetItemListW(
    sz_name: LPCWSTR,
    sz_server: LPCWSTR,
    p_item: *const u8,
) -> i32 {
    if !readable(p_item as usize, PDH_PLA_ITEM_SIZE_X64) {
        return PDH_INVALID_ARGUMENT;
    }
    let name = match read_wide_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let server = match read_wide_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = check_local_server(server.as_deref()) {
        return e;
    }
    let (_, key) = match find_collection_key(&name, KEY_ALL_ACCESS) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let item_type = p_item.add(0x00).cast::<u32>().read_unaligned();
    let log_type = reg_query_dword(key.0, "Log Type").unwrap_or(PLA_COUNTER_LOG);
    if item_type != log_type {
        return PDH_PLA_ERROR_TYPE_MISMATCH;
    }

    let primary_ptr = p_item.add(0x08).cast::<usize>().read_unaligned() as LPCWSTR;
    let items = match read_multisz_wide(primary_ptr) {
        Ok(v) => v,
        Err(e) => return e,
    };

    match item_type {
        PLA_COUNTER_LOG => {
            if let Err(e) = reg_set_multisz(key.0, "Counter List", &items) {
                return map_win32_to_pla_status(e);
            }
        }
        PLA_TRACE_LOG => {
            let flags_ptr = p_item.add(0x10).cast::<usize>().read_unaligned() as LPCWSTR;
            let levels_ptr = p_item.add(0x18).cast::<usize>().read_unaligned() as LPCWSTR;
            let flags = match read_multisz_wide(flags_ptr) {
                Ok(v) => v,
                Err(e) => return e,
            };
            let levels = match read_multisz_wide(levels_ptr) {
                Ok(v) => v,
                Err(e) => return e,
            };
            if let Err(e) = reg_set_dword(key.0, "Trace Flags", 0)
                .and_then(|_| reg_set_multisz(key.0, "Trace Provider List", &items))
                .and_then(|_| reg_set_dword(key.0, "Trace Provider Count", items.len() as u32))
                .and_then(|_| reg_set_multisz(key.0, "Trace Provider Flags", &flags))
                .and_then(|_| reg_set_multisz(key.0, "Trace Provider Levels", &levels))
            {
                return map_win32_to_pla_status(e);
            }
        }
        _ => return PDH_INVALID_ARGUMENT,
    }
    match touch_last_modified(key.0) {
        Ok(()) => ERROR_SUCCESS,
        Err(e) => map_win32_to_pla_status(e),
    }
}

pub unsafe extern "win64" fn PdhPlaRemoveAllItemsW(
    sz_name: LPCWSTR,
    sz_server: LPCWSTR,
) -> i32 {
    let name = match read_wide_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let server = match read_wide_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = check_local_server(server.as_deref()) {
        return e;
    }
    let (_, key) = match find_collection_key(&name, KEY_ALL_ACCESS) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let log_type = reg_query_dword(key.0, "Log Type").unwrap_or(PLA_COUNTER_LOG);
    let rc = match log_type {
        PLA_TRACE_LOG => reg_set_multisz(key.0, "Trace Provider List", &[])
            .and_then(|_| reg_set_multisz(key.0, "Trace Provider Flags", &[]))
            .and_then(|_| reg_set_multisz(key.0, "Trace Provider Levels", &[]))
            .and_then(|_| reg_set_dword(key.0, "Trace Provider Count", 0)),
        _ => reg_set_multisz(key.0, "Counter List", &[]),
    };
    match rc.and_then(|_| touch_last_modified(key.0)) {
        Ok(()) => ERROR_SUCCESS,
        Err(e) => map_win32_to_pla_status(e),
    }
}

pub unsafe extern "win64" fn PdhPlaRemoveAllItemsA(
    sz_name: LPCSTR,
    sz_server: LPCSTR,
) -> i32 {
    let name = match read_ansi_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let server = match read_ansi_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let name_w = to_wide_z(&name);
    let server_w = server.as_deref().map(to_wide_z);
    PdhPlaRemoveAllItemsW(
        name_w.as_ptr(),
        server_w.as_ref().map_or(null(), |v| v.as_ptr()),
    )
}

pub unsafe extern "win64" fn PdhPlaScheduleW(
    sz_name: LPCWSTR,
    sz_server: LPCWSTR,
    dw_flags: u32,
    p_time_info: *const u8,
) -> i32 {
    if !readable(p_time_info as usize, PDH_TIME_INFO_SIZE) {
        return PDH_INVALID_ARGUMENT;
    }
    let name = match read_wide_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let server = match read_wide_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = check_local_server(server.as_deref()) {
        return e;
    }
    let (sub, key) = match find_collection_key(&name, KEY_ALL_ACCESS) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if collect102::is_running(&sub) || reg_query_dword(key.0, "Current State").unwrap_or(0) == 1 {
        return PDH_PLA_ERROR_SCHEDULE_OVERLAP;
    }

    let start_val = p_time_info.add(0x00).cast::<i64>().read_unaligned();
    let end_val = p_time_info.add(0x08).cast::<i64>().read_unaligned();
    let sample_or_unit = p_time_info.add(0x10).cast::<u32>().read_unaligned();

    // Exact `dwFlags` modes verified at `0x64eba..0x65058`.
    let res = match dw_flags {
        PLA_AUTO_MODE_NONE => reg_set_time(
            key.0,
            "Start",
            PlaTimeInfo::from_datetime(PLA_TT_TTYPE_START, PLA_AUTO_MODE_NONE, MAX_TIME_VALUE),
        )
        .and_then(|_| {
            reg_set_time(
                key.0,
                "Stop",
                PlaTimeInfo::from_datetime(PLA_TT_TTYPE_STOP, PLA_AUTO_MODE_NONE, MAX_TIME_VALUE),
            )
        }),
        PLA_AUTO_MODE_AT => {
            if start_val != 0 && end_val != 0 && start_val > end_val {
                return PDH_PLA_ERROR_SCHEDULE_ELAPSED;
            }
            let r1 = if start_val != 0 {
                reg_set_time(
                    key.0,
                    "Start",
                    PlaTimeInfo::from_datetime(PLA_TT_TTYPE_START, PLA_AUTO_MODE_AT, start_val),
                )
            } else {
                Ok(())
            };
            r1.and_then(|_| {
                if end_val != 0 {
                    reg_set_time(
                        key.0,
                        "Stop",
                        PlaTimeInfo::from_datetime(PLA_TT_TTYPE_STOP, PLA_AUTO_MODE_AT, end_val),
                    )
                } else {
                    Ok(())
                }
            })
        }
        PLA_AUTO_MODE_AFTER => {
            let duration = (end_val as u64) as u32;
            reg_set_time(
                key.0,
                "Stop",
                PlaTimeInfo::from_units(
                    PLA_TT_TTYPE_STOP,
                    PLA_AUTO_MODE_AFTER,
                    duration,
                    sample_or_unit,
                ),
            )
        }
        _ => return PDH_INVALID_ARGUMENT,
    };

    match res.and_then(|_| touch_last_modified(key.0)) {
        Ok(()) => ERROR_SUCCESS,
        Err(e) => map_win32_to_pla_status(e),
    }
}

pub unsafe extern "win64" fn PdhPlaScheduleA(
    sz_name: LPCSTR,
    sz_server: LPCSTR,
    dw_flags: u32,
    p_time_info: *const u8,
) -> i32 {
    let name = match read_ansi_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let server = match read_ansi_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let name_w = to_wide_z(&name);
    let server_w = server.as_deref().map(to_wide_z);
    PdhPlaScheduleW(
        name_w.as_ptr(),
        server_w.as_ref().map_or(null(), |v| v.as_ptr()),
        dw_flags,
        p_time_info,
    )
}

pub unsafe extern "win64" fn PdhPlaGetScheduleW(
    sz_name: LPCWSTR,
    sz_server: LPCWSTR,
    pdw_start_type: *mut u32,
    pdw_stop_type: *mut u32,
    p_time_info: *mut u8,
) -> i32 {
    if !writable(pdw_start_type as usize, 4)
        || !writable(pdw_stop_type as usize, 4)
        || !writable(p_time_info as usize, PDH_TIME_INFO_SIZE)
    {
        return PDH_INVALID_ARGUMENT;
    }
    let name = match read_wide_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let server = match read_wide_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = check_local_server(server.as_deref()) {
        return e;
    }
    let (_, key) = match find_collection_key(&name, KEY_READ) {
        Ok(v) => v,
        Err(e) => return e,
    };

    // Exact logic verified at `0x651b8..0x652d7`.
    let repeat = reg_query_time(key.0, "Repeat Schedule");
    let (start_ti, stop_ti, start_mode) =
        if repeat.is_some_and(|r| r.dw_auto_mode == PLA_AUTO_MODE_CALENDAR) {
            let st = reg_query_time(key.0, "Repeat Schedule Start")
                .or_else(|| reg_query_time(key.0, "Start"))
                .ok_or(PDH_PLA_ERROR_NOSTART);
            let et = reg_query_time(key.0, "Repeat Schedule Stop")
                .or_else(|| reg_query_time(key.0, "Stop"))
                .ok_or(PDH_PLA_ERROR_NOSTART);
            match (st, et) {
                (Ok(s), Ok(e)) => (s, e, PLA_AUTO_MODE_CALENDAR),
                (Err(e), _) | (_, Err(e)) => return e,
            }
        } else {
            let Some(st) = reg_query_time(key.0, "Start") else {
                return PDH_PLA_ERROR_NOSTART;
            };
            let Some(et) = reg_query_time(key.0, "Stop") else {
                return PDH_PLA_ERROR_NOSTART;
            };
            (st, et, st.dw_auto_mode)
        };

    pdw_start_type.write_unaligned(start_mode);
    pdw_stop_type.write_unaligned(stop_ti.dw_auto_mode);
    p_time_info
        .add(0x00)
        .cast::<i64>()
        .write_unaligned(start_ti.datetime());
    p_time_info
        .add(0x08)
        .cast::<i64>()
        .write_unaligned(stop_ti.datetime());
    ERROR_SUCCESS
}

fn day_of_year(year: u16, month: u16, day: u16) -> u32 {
    let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    let mdays = [
        31u32,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut sum = 0u32;
    for m in 1..month.clamp(1, 12) {
        sum += mdays[(m - 1) as usize];
    }
    sum + day as u32
}

unsafe fn expand_env_wide(input: &str) -> String {
    let w = to_wide_z(input);
    let mut buf = [0u16; 1024];
    let n = ExpandEnvironmentStringsW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32);
    if n > 0 && (n as usize) <= buf.len() {
        String::from_utf16_lossy(&buf[..(n as usize - 1)])
    } else {
        input.to_owned()
    }
}

pub unsafe extern "win64" fn PdhPlaGetLogFileNameW(
    sz_name: LPCWSTR,
    sz_server: LPCWSTR,
    p_info: *const u8,
    dw_flags: u32,
    pcch_file_name: *mut u32,
    sz_file_name: LPWSTR,
) -> i32 {
    if !writable(pcch_file_name as usize, 4) {
        return PDH_INVALID_ARGUMENT;
    }
    let cap = pcch_file_name.read_unaligned();
    if sz_file_name.is_null() && cap != 0 {
        return PDH_INVALID_ARGUMENT;
    }
    let server = match read_wide_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = check_local_server(server.as_deref()) {
        return e;
    }
    let name_opt = match read_wide_opt(sz_name) {
        Ok(n) => n,
        Err(e) => return e,
    };

    // Load info either from caller's `p_info` or via `PdhPlaGetInfoW` (`0x6c5d7..0x6c6b7`).
    let mut owned_buf = Vec::<u8>::new();
    let info_ptr: *const u8 = if !p_info.is_null() {
        if !readable(p_info as usize, PDH_PLA_INFO_SIZE_X64) {
            return PDH_INVALID_ARGUMENT;
        }
        p_info
    } else {
        if name_opt.as_deref().map_or(true, str::is_empty) {
            return PDH_INVALID_ARGUMENT;
        }
        let mut sz: u32 = 0;
        let rc1 = PdhPlaGetInfoW(sz_name, sz_server, &mut sz, null_mut());
        if rc1 != ERROR_SUCCESS {
            return rc1;
        }
        owned_buf.resize((sz as usize).max(PDH_PLA_INFO_SIZE_X64), 0);
        owned_buf[0..4].copy_from_slice(&0x0000_F332u32.to_le_bytes());
        let rc2 = PdhPlaGetInfoW(sz_name, sz_server, &mut sz, owned_buf.as_mut_ptr());
        if rc2 != ERROR_SUCCESS {
            return rc2;
        }
        owned_buf.as_ptr()
    };

    let mask = info_ptr.add(0x00).cast::<u32>().read_unaligned();
    let log_type = info_ptr.add(0x18).cast::<u32>().read_unaligned();
    if mask & PLA_INFO_FLAG_TYPE == 0 || log_type == PLA_ALERT {
        pcch_file_name.write_unaligned(1);
        if !sz_file_name.is_null() && cap >= 1 {
            if !writable(sz_file_name as usize, 2) {
                return PDH_INVALID_ARGUMENT;
            }
            sz_file_name.write_unaligned(0);
        }
        return ERROR_SUCCESS;
    }

    let status = info_ptr.add(0xA8).cast::<u32>().read_unaligned();
    // Return stored `"Current Log File Name"` when running / requested (`0x6c6cd..0x6c7c6`).
    if ((dw_flags & PLA_FILENAME_CURRENTLOG != 0)
        || (mask & PLA_INFO_FLAG_STATUS != 0 && status == 1))
        && (dw_flags & PLA_FILENAME_CREATEONLY == 0)
    {
        if let Some(ref cname) = name_opt {
            if let Ok((_, key)) = find_collection_key(cname, KEY_READ) {
                if let Some(cur_name) = reg_query_string(key.0, "Current Log File Name") {
                    if !cur_name.is_empty() {
                        let w = to_wide_z(&cur_name);
                        let needed = w.len() as u32;
                        pcch_file_name.write_unaligned(needed);
                        if sz_file_name.is_null() || cap < needed {
                            return PDH_INSUFFICIENT_BUFFER;
                        }
                        if !writable(sz_file_name as usize, w.len() * 2) {
                            return PDH_INVALID_ARGUMENT;
                        }
                        for (i, &u) in w.iter().enumerate() {
                            sz_file_name.add(i).write_unaligned(u);
                        }
                        return ERROR_SUCCESS;
                    }
                }
            }
        }
    }

    let file_format = if mask & PLA_INFO_FLAG_FORMAT != 0 {
        info_ptr.add(0x48).cast::<u32>().read_unaligned()
    } else {
        2
    };
    let auto_format = if mask & PLA_INFO_FLAG_AUTOFORMAT != 0 {
        info_ptr.add(0x4C).cast::<u32>().read_unaligned()
    } else {
        u32::MAX
    };
    let serial = if mask & PLA_INFO_FLAG_SERIAL != 0 {
        info_ptr.add(0x50).cast::<u32>().read_unaligned()
    } else {
        1
    };

    let base_raw = if mask & PLA_INFO_FLAG_FILENAME != 0 {
        let p = info_ptr.add(0x38).cast::<usize>().read_unaligned() as LPCWSTR;
        read_wide_opt(p).ok().flatten()
    } else {
        None
    };
    let base_name = base_raw
        .filter(|s| !s.is_empty())
        .or_else(|| name_opt.clone())
        .unwrap_or_else(|| "PerfLog".to_owned());

    let formatted = if file_format == 6 {
        let sql_raw = if mask & PLA_INFO_FLAG_SQLNAME != 0 {
            let p = info_ptr.add(0x40).cast::<usize>().read_unaligned() as LPCWSTR;
            read_wide_opt(p).ok().flatten().unwrap_or_default()
        } else {
            String::new()
        };
        if sql_raw.to_ascii_uppercase().starts_with("SQL:") {
            format!("{sql_raw}!{base_name}")
        } else {
            format!("SQL:{sql_raw}!{base_name}")
        }
    } else {
        let folder_raw = if mask & PLA_INFO_FLAG_DEFAULTDIR != 0 {
            let p = info_ptr.add(0x30).cast::<usize>().read_unaligned() as LPCWSTR;
            read_wide_opt(p).ok().flatten()
        } else {
            None
        };
        let folder = folder_raw
            .filter(|s| !s.is_empty())
            .or_else(|| {
                reg_open(SYSMONLOG_ROOT, KEY_READ)
                    .ok()
                    .and_then(|k| reg_query_string(k.0, "DefaultLogFileFolder"))
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| expand_env_wide(r"%SystemDrive%\PerfLogs"));

        let sep = if folder.ends_with('\\') || folder.ends_with('/') {
            ""
        } else {
            "\\"
        };

        // Strip known PDH extensions before appending suffix (`0x6bb72..0x6bbcc`).
        let stem = if let Some(dot) = base_name.rfind('.') {
            let ext_l = base_name[dot..].to_ascii_lowercase();
            if matches!(ext_l.as_str(), ".etl" | ".blg" | ".csv" | ".tsv") {
                &base_name[..dot]
            } else {
                base_name.as_str()
            }
        } else {
            base_name.as_str()
        };

        let mut st = SYSTEMTIME::default();
        GetLocalTime(&mut st);
        let suffix = match auto_format {
            0 => format!("_{:02}{:02}{:02}", st.wMonth, st.wDay, st.wHour),
            1 => format!("_{:06}", serial),
            2 => format!("_{:04}{:03}", st.wYear, day_of_year(st.wYear, st.wMonth, st.wDay)),
            3 => format!("_{:04}{:02}", st.wYear, st.wMonth),
            4 => format!("_{:04}{:02}{:02}", st.wYear, st.wMonth, st.wDay),
            5 => format!(
                "_{:04}{:02}{:02}{:02}",
                st.wYear, st.wMonth, st.wDay, st.wHour
            ),
            6 => format!(
                "_{:02}{:02}{:02}{:02}",
                st.wMonth, st.wDay, st.wHour, st.wMinute
            ),
            _ => String::new(),
        };

        // Verified jump table at `0x6c3b0`: 0=.csv, 1=.tsv, 2|3=.blg, 4|5=.etl.
        let ext = match file_format & 0xFFFF {
            0 => ".csv",
            1 => ".tsv",
            2 | 3 => ".blg",
            4 | 5 => ".etl",
            _ => "",
        };

        format!("{folder}{sep}{stem}{suffix}{ext}")
    };

    // Apply `PdhiPlaFormatBlanksW` (`0x6c8b5`).
    let mut final_w = to_wide_z(&formatted);
    let rc = PdhiPlaFormatBlanksW(sz_server, final_w.as_mut_ptr());
    if rc != ERROR_SUCCESS { return rc; }
    let needed = final_w.len() as u32;
    pcch_file_name.write_unaligned(needed);

    if sz_file_name.is_null() || cap < needed {
        return PDH_INSUFFICIENT_BUFFER;
    }
    if !writable(sz_file_name as usize, final_w.len() * 2) {
        return PDH_INVALID_ARGUMENT;
    }
    for (i, &u) in final_w.iter().enumerate() {
        sz_file_name.add(i).write_unaligned(u);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhiPlaSetRunAs(
    sz_name: LPCWSTR,
    sz_server: LPCWSTR,
    sz_user: LPCWSTR,
    sz_password: LPCWSTR,
) -> i32 {
    let name = match read_wide_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let server = match read_wide_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = check_local_server(server.as_deref()) {
        return e;
    }
    let user = match read_wide_opt(sz_user) {
        Ok(u) => u,
        Err(e) => return e,
    };
    // No guest account provider can authenticate a scheduled task here.
    // Only clearing the saved identity is supported. Do not drop a caller's
    // impersonation token or copy password data into the registry.
    if !sz_password.is_null() || !is_default_runas_user(user.as_deref()) {
        return PDH_ACCESS_DENIED;
    }
    let (_, key) = match find_collection_key(&name, KEY_ALL_ACCESS) {
        Ok(v) => v,
        Err(e) => return e,
    };
    match RegDeleteValueW(key.0, to_wide_z("Key").as_ptr()) {
        0 | 2 => {}
        e => return map_win32_to_pla_status(e),
    }
    match reg_set_string(key.0, "Run As", "", REG_SZ)
        .and_then(|_| touch_last_modified(key.0)) {
        Ok(()) => ERROR_SUCCESS,
        Err(e) => map_win32_to_pla_status(e),
    }
}

pub unsafe extern "win64" fn PdhPlaSetRunAsW(
    sz_name: LPCWSTR,
    sz_server: LPCWSTR,
    sz_user: LPCWSTR,
    sz_password: LPCWSTR,
) -> i32 {
    if sz_name.is_null() {
        return PDH_INVALID_ARGUMENT;
    }
    PdhiPlaSetRunAs(sz_name, sz_server, sz_user, sz_password)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{CreateServiceW, DeleteService};
    use std::sync::atomic::{AtomicU32, Ordering};

    fn unique_tag(prefix: &str) -> String {
        static SEQ: AtomicU32 = AtomicU32::new(1);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}_{}_{}", std::process::id(), id)
    }

    fn parse_multisz_w(buf: &[u16]) -> Vec<String> {
        let mut out = Vec::new();
        let mut start = 0usize;
        for (i, &u) in buf.iter().enumerate() {
            if u == 0 {
                if i == start {
                    break;
                }
                out.push(String::from_utf16_lossy(&buf[start..i]));
                start = i + 1;
            }
        }
        out
    }

    fn parse_multisz_a(buf: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        let mut start = 0usize;
        for (i, &b) in buf.iter().enumerate() {
            if b == 0 {
                if i == start {
                    break;
                }
                out.push(String::from_utf8_lossy(&buf[start..i]).into_owned());
                start = i + 1;
            }
        }
        out
    }

    #[test]
    fn list_log_file_header_and_relog_round_trip() {
        unsafe {
            let tag = unique_tag("pdh-perf75-log");
            let root = std::env::temp_dir().join(&tag);
            std::fs::create_dir(&root).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"S:\", &root);

            // Create a real live query and record 3 CSV samples locally.
            let mut live_q = 0usize;
            assert_eq!(PdhOpenQueryW(null(), 0, &mut live_q), ERROR_SUCCESS);
            let mut c_mem = 0usize;
            let mut c_up = 0usize;
            assert_eq!(
                PdhAddCounterW(
                    live_q,
                    to_wide_z(r"\Memory\Available Bytes").as_ptr(),
                    0,
                    &mut c_mem
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                PdhAddCounterW(
                    live_q,
                    to_wide_z(r"\System\System Up Time").as_ptr(),
                    0,
                    &mut c_up
                ),
                ERROR_SUCCESS
            );

            let src_csv_w = to_wide_z(r"S:\src.csv");
            let mut src_type = 1u32;
            let mut h_write = 0usize;
            assert_eq!(
                PdhOpenLogW(
                    src_csv_w.as_ptr(),
                    0x0002_0002,
                    &mut src_type,
                    live_q,
                    0,
                    null(),
                    &mut h_write
                ),
                ERROR_SUCCESS
            );
            for _ in 0..3 {
                assert_eq!(PdhUpdateLogW(h_write, null()), ERROR_SUCCESS);
            }
            assert_eq!(PdhCloseLog(h_write, 0), ERROR_SUCCESS);
            assert_eq!(PdhCloseQuery(live_q), ERROR_SUCCESS);

            // PdhListLogFileHeaderW: size probe + unaligned output buffer.
            let mut cch_w = 0u32;
            assert_eq!(
                PdhListLogFileHeaderW(src_csv_w.as_ptr(), null_mut(), &mut cch_w),
                PDH_MORE_DATA
            );
            assert!(cch_w > 10);
            let mut raw_w = vec![0xAAu8; (cch_w as usize) * 2 + 2];
            let mut out_cch = cch_w;
            assert_eq!(
                PdhListLogFileHeaderW(
                    src_csv_w.as_ptr(),
                    raw_w.as_mut_ptr().add(1).cast(),
                    &mut out_cch
                ),
                ERROR_SUCCESS
            );
            assert_eq!((raw_w[0], raw_w[raw_w.len() - 1]), (0xAA, 0xAA));
            let units: Vec<u16> = raw_w[1..1 + (cch_w as usize) * 2]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let hdr_w = parse_multisz_w(&units);
            assert_eq!(hdr_w.len(), 2);
            assert!(hdr_w[0].to_ascii_lowercase().contains("available bytes"));
            assert!(hdr_w[1].to_ascii_lowercase().contains("system up time"));

            // PdhListLogFileHeaderA: size probe + data read + negative paths.
            let mut cch_a = 0u32;
            assert_eq!(
                PdhListLogFileHeaderA(b"S:\\src.csv\0".as_ptr(), null_mut(), &mut cch_a),
                PDH_MORE_DATA
            );
            let mut buf_a = vec![0u8; cch_a as usize];
            assert_eq!(
                PdhListLogFileHeaderA(b"S:\\src.csv\0".as_ptr(), buf_a.as_mut_ptr(), &mut cch_a),
                ERROR_SUCCESS
            );
            let hdr_a = parse_multisz_a(&buf_a);
            assert_eq!(hdr_a.len(), 2);
            assert_eq!(
                PdhListLogFileHeaderW(null(), null_mut(), &mut cch_w),
                PDH_INVALID_ARGUMENT
            );
            assert_eq!(
                PdhListLogFileHeaderW(to_wide_z(r"S:\missing.csv").as_ptr(), null_mut(), &mut cch_w),
                sources::FILE_NOT_FOUND
            );

            // PdhRelogW: relog CSV -> TSV with stride 2 (3 input samples -> 2 output samples).
            let mut src_list = to_wide_z(r"S:\src.csv");
            src_list.push(0);
            let mut h_in = 0usize;
            assert_eq!(PdhBindInputDataSourceW(&mut h_in, src_list.as_ptr()), ERROR_SUCCESS);

            // Without bound query -> PDH_NO_DATA.
            let dst_tsv_w = to_wide_z(r"S:\out.tsv");
            let mut info_raw = [0x55u8; PDH_RELOG_INFO_SIZE_X64 + 2];
            let info_ptr = info_raw.as_mut_ptr().add(1);
            std::ptr::write_bytes(info_ptr, 0, PDH_RELOG_INFO_SIZE_X64);
            info_ptr.cast::<usize>().write_unaligned(dst_tsv_w.as_ptr() as usize);
            info_ptr.add(0x08).cast::<u32>().write_unaligned(2); // TSV
            info_ptr.add(0x0C).cast::<u32>().write_unaligned(0x0002_0002);
            info_ptr.add(0x20).cast::<u32>().write_unaligned(2); // stride = 2
            assert_eq!(PdhRelogW(h_in, info_ptr), PDH_NO_DATA);

            // Bind query with one counter and relog.
            let mut q_in = 0usize;
            assert_eq!(PdhOpenQueryH(h_in, 0, &mut q_in), ERROR_SUCCESS);
            let mut c_in = 0usize;
            assert_eq!(
                PdhAddCounterW(q_in, to_wide_z(&hdr_w[0]).as_ptr(), 0, &mut c_in),
                ERROR_SUCCESS
            );
            assert_eq!(PdhRelogW(h_in, info_ptr), ERROR_SUCCESS);
            assert_eq!((info_raw[0], info_raw[info_raw.len() - 1]), (0x55, 0x55));
            let written = info_ptr.add(0x20).cast::<u32>().read_unaligned();
            assert_eq!(written, 2);

            // Verify relogged TSV header has only the 1 selected counter.
            let mut tsv_cch = 0u32;
            assert_eq!(
                PdhListLogFileHeaderW(dst_tsv_w.as_ptr(), null_mut(), &mut tsv_cch),
                PDH_MORE_DATA
            );
            let mut tsv_hdr = vec![0u16; tsv_cch as usize];
            assert_eq!(
                PdhListLogFileHeaderW(dst_tsv_w.as_ptr(), tsv_hdr.as_mut_ptr(), &mut tsv_cch),
                ERROR_SUCCESS
            );
            assert_eq!(parse_multisz_w(&tsv_hdr).len(), 1);

            // PdhRelogA: relog CSV -> second CSV.
            let mut info_a = [0u8; PDH_RELOG_INFO_SIZE_X64];
            let dst_a = b"S:\\out_a.csv\0";
            info_a
                .as_mut_ptr()
                .cast::<usize>()
                .write_unaligned(dst_a.as_ptr() as usize);
            info_a.as_mut_ptr().add(0x08).cast::<u32>().write_unaligned(1);
            info_a
                .as_mut_ptr()
                .add(0x0C)
                .cast::<u32>()
                .write_unaligned(0x0002_0002);
            info_a.as_mut_ptr().add(0x20).cast::<u32>().write_unaligned(1);
            assert_eq!(PdhRelogA(h_in, info_a.as_mut_ptr()), ERROR_SUCCESS);
            assert_eq!(
                info_a.as_ptr().add(0x20).cast::<u32>().read_unaligned(),
                3
            );

            assert_eq!(PdhRelogW(0, info_ptr), PDH_INVALID_HANDLE);
            assert_eq!(PdhRelogW(h_in, null_mut()), PDH_INVALID_ARGUMENT);

            assert_eq!(PdhCloseQuery(q_in), ERROR_SUCCESS);
            assert_eq!(PdhCloseLog(h_in, 0), ERROR_SUCCESS);
            let _ = std::fs::remove_file(root.join("src.csv"));
            let _ = std::fs::remove_file(root.join("out.tsv"));
            let _ = std::fs::remove_file(root.join("out_a.csv"));
            let _ = std::fs::remove_dir(&root);
        }
    }

    #[test]
    fn pla_math_version_blanks_and_collection_lifecycle() {
        unsafe {
            // 1. PlaTimeInfoToMilliSeconds (unaligned input & output + invalid data type).
            let mut in_slab = [0xCCu8; PLA_TIME_INFO_SIZE + 2];
            let mut out_slab = [0xDDu8; 10];
            let ti = PlaTimeInfo::from_units(PLA_TT_TTYPE_STOP, PLA_AUTO_MODE_AFTER, 3, 2); // 3 min
            in_slab[1..1 + PLA_TIME_INFO_SIZE].copy_from_slice(&ti.to_bytes());
            assert_eq!(
                PlaTimeInfoToMilliSeconds(
                    in_slab.as_ptr().add(1),
                    out_slab.as_mut_ptr().add(1).cast()
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                out_slab.as_ptr().add(1).cast::<u64>().read_unaligned(),
                180_000
            );
            assert_eq!((out_slab[0], out_slab[9]), (0xDD, 0xDD));

            let bad_ti = PlaTimeInfo::from_datetime(PLA_TT_TTYPE_START, 0, 1234);
            let mut ms = 99u64;
            assert_eq!(
                PlaTimeInfoToMilliSeconds(bad_ti.to_bytes().as_ptr(), &mut ms),
                PDH_INVALID_ARGUMENT
            );

            // 2. PdhiPlaGetVersion & PdhiPla2003SP1Installed.
            let (cv_key, _) = reg_create(CURRENT_VERSION_KEY, KEY_ALL_ACCESS).unwrap();
            let old_ver = reg_query_string(cv_key.0, "CurrentVersion");
            let old_bld = reg_query_string(cv_key.0, "CurrentBuildNumber");
            reg_set_string(cv_key.0, "CurrentVersion", "5.2", REG_SZ).unwrap();
            reg_set_string(cv_key.0, "CurrentBuildNumber", "3790", REG_SZ).unwrap();

            let mut ver_buf = [0u8; PDH_PLA_VERSION_SIZE];
            assert_eq!(PdhiPlaGetVersion(null(), ver_buf.as_mut_ptr()), ERROR_SUCCESS);
            assert_eq!(u32::from_le_bytes(ver_buf[0..4].try_into().unwrap()), 5);
            assert_eq!(u32::from_le_bytes(ver_buf[8..12].try_into().unwrap()), 3790);
            assert_eq!(
                PdhiPlaGetVersion(to_wide_z(r"\\nosuch-host-75").as_ptr(), ver_buf.as_mut_ptr()),
                PDH_CSTATUS_NO_MACHINE
            );

            let qroot = ensure_sysmonlog_queries_root(true).unwrap();
            let old_cfg = reg_query_dword(qroot.0, "Configuration");
            reg_set_dword(qroot.0, "Configuration", 1).unwrap();
            let mut installed: BOOL = 0;
            assert_eq!(PdhiPla2003SP1Installed(null(), &mut installed), ERROR_SUCCESS);
            assert_eq!(installed, TRUE);

            // 3. PdhiPlaFormatBlanksW.
            let (sm_key, _) = reg_create(SYSMONLOG_ROOT, KEY_ALL_ACCESS).unwrap();
            let old_rb = reg_query_string(sm_key.0, "Replace Blanks");
            reg_set_string(sm_key.0, "Replace Blanks", "_", REG_SZ).unwrap();
            let mut sample = to_wide_z("my perf log");
            assert_eq!(PdhiPlaFormatBlanksW(null(), sample.as_mut_ptr()), ERROR_SUCCESS);
            assert_eq!(
                String::from_utf16_lossy(&sample[..sample.len() - 1]),
                "my_perf_log"
            );

            // 4. PLA Create / Validate / Enum / GetInfo / SetInfo / Items / Schedule / Filename / RunAs / Delete.
            let cname = unique_tag("Perf75Col");
            let cname_w = to_wide_z(&cname);
            let dir_w = to_wide_z(r"C:\PerfLogs");
            let base_w = to_wide_z("my log");
            let mut init_counters = to_wide_z(r"\Memory\Available Bytes");
            init_counters.push(0);

            let mut info = [0u8; PDH_PLA_INFO_SIZE_X64];
            let p = info.as_mut_ptr();
            p.add(0x00).cast::<u32>().write_unaligned(
                PLA_INFO_FLAG_TYPE
                    | PLA_INFO_FLAG_FORMAT
                    | PLA_INFO_FLAG_AUTOFORMAT
                    | PLA_INFO_FLAG_SERIAL
                    | PLA_INFO_FLAG_DEFAULTDIR
                    | PLA_INFO_FLAG_FILENAME
                    | PLA_INFO_FLAG_COUNTERS,
            );
            p.add(0x18).cast::<u32>().write_unaligned(PLA_COUNTER_LOG);
            p.add(0x30)
                .cast::<usize>()
                .write_unaligned(dir_w.as_ptr() as usize);
            p.add(0x38)
                .cast::<usize>()
                .write_unaligned(base_w.as_ptr() as usize);
            p.add(0x48).cast::<u32>().write_unaligned(0); // CSV
            p.add(0x4C).cast::<u32>().write_unaligned(1); // nnnnnn
            p.add(0x50).cast::<u32>().write_unaligned(42);
            p.add(0xC0)
                .cast::<usize>()
                .write_unaligned(init_counters.as_ptr() as usize);

            assert_eq!(PdhPlaValidateInfoW(cname_w.as_ptr(), null(), p), ERROR_SUCCESS);
            assert_eq!(PdhPlaCreateW(cname_w.as_ptr(), null(), p), ERROR_SUCCESS);
            assert_eq!(
                PdhPlaCreateW(cname_w.as_ptr(), null(), p),
                PDH_PLA_COLLECTION_ALREADY_EXISTS
            );

            // Enum collections contains our collection.
            let mut enum_cch = 0u32;
            assert_eq!(
                PdhPlaEnumCollectionsW(null(), &mut enum_cch, null_mut()),
                PDH_INSUFFICIENT_BUFFER
            );
            let mut enum_buf = vec![0u16; enum_cch as usize];
            assert_eq!(
                PdhPlaEnumCollectionsW(null(), &mut enum_cch, enum_buf.as_mut_ptr()),
                ERROR_SUCCESS
            );
            assert!(parse_multisz_w(&enum_buf).iter().any(|s| s == &cname));

            // GetInfo size probe + insufficient buffer + unaligned full read.
            let mut info_sz = 0u32;
            assert_eq!(
                PdhPlaGetInfoW(cname_w.as_ptr(), null(), &mut info_sz, null_mut()),
                ERROR_SUCCESS
            );
            assert!(info_sz as usize >= PDH_PLA_INFO_SIZE_X64);
            let mut short_sz = 8u32;
            let mut short_buf = [0u8; 8];
            assert_eq!(
                PdhPlaGetInfoW(
                    cname_w.as_ptr(),
                    null(),
                    &mut short_sz,
                    short_buf.as_mut_ptr()
                ),
                PDH_INSUFFICIENT_BUFFER
            );
            assert_eq!(short_sz, info_sz);
            let mut got_slab = vec![0x77u8; info_sz as usize + 2];
            got_slab[1..1 + info_sz as usize].fill(0);
            assert_eq!(
                PdhPlaGetInfoW(
                    cname_w.as_ptr(),
                    null(),
                    &mut info_sz,
                    got_slab.as_mut_ptr().add(1)
                ),
                ERROR_SUCCESS
            );
            assert_eq!((got_slab[0], got_slab[got_slab.len() - 1]), (0x77, 0x77));
            assert_eq!(
                got_slab.as_ptr().add(1 + 0x50).cast::<u32>().read_unaligned(),
                42
            );

            // SetInfo updates serial number and validates bad format.
            let mut upd = [0u8; PDH_PLA_INFO_SIZE_X64];
            upd.as_mut_ptr()
                .add(0x00)
                .cast::<u32>()
                .write_unaligned(PLA_INFO_FLAG_SERIAL);
            upd.as_mut_ptr().add(0x50).cast::<u32>().write_unaligned(77);
            assert_eq!(
                PdhPlaSetInfoW(cname_w.as_ptr(), null(), upd.as_ptr()),
                ERROR_SUCCESS
            );
            let mut bad_upd = [0u8; PDH_PLA_INFO_SIZE_X64];
            bad_upd
                .as_mut_ptr()
                .add(0x00)
                .cast::<u32>()
                .write_unaligned(PLA_INFO_FLAG_FORMAT);
            bad_upd.as_mut_ptr().add(0x48).cast::<u32>().write_unaligned(4); // ETL invalid for counter log
            assert_eq!(
                PdhPlaSetInfoW(cname_w.as_ptr(), null(), bad_upd.as_ptr()),
                PDH_PLA_VALIDATION_ERROR
            );

            // GetLogFileName formats folder + blanks-replaced base + updated serial + .csv.
            let mut fn_cch = 0u32;
            assert_eq!(
                PdhPlaGetLogFileNameW(cname_w.as_ptr(), null(), null(), 0, &mut fn_cch, null_mut()),
                PDH_INSUFFICIENT_BUFFER
            );
            let mut fn_buf = vec![0u16; fn_cch as usize];
            assert_eq!(
                PdhPlaGetLogFileNameW(
                    cname_w.as_ptr(),
                    null(),
                    null(),
                    0,
                    &mut fn_cch,
                    fn_buf.as_mut_ptr()
                ),
                ERROR_SUCCESS
            );
            let fname = String::from_utf16_lossy(&fn_buf[..fn_buf.len() - 1]);
            assert_eq!(fname, r"C:\PerfLogs\my_log_000077.csv");

            // AddItem, SetItemList, RemoveAllItemsW/A (+ type mismatch negative path).
            let add_c = to_wide_z(r"\System\System Up Time");
            let mut item = [0u8; PDH_PLA_ITEM_SIZE_X64];
            item.as_mut_ptr().add(0x00).cast::<u32>().write_unaligned(PLA_COUNTER_LOG);
            item.as_mut_ptr()
                .add(0x08)
                .cast::<usize>()
                .write_unaligned(add_c.as_ptr() as usize);
            assert_eq!(
                PdhPlaAddItemW(cname_w.as_ptr(), null(), item.as_ptr()),
                ERROR_SUCCESS
            );
            let mut list_msz = to_wide_z(r"\Memory\Available Bytes");
            list_msz.extend(to_wide_z(r"\System\System Up Time"));
            list_msz.push(0);
            item.as_mut_ptr()
                .add(0x08)
                .cast::<usize>()
                .write_unaligned(list_msz.as_ptr() as usize);
            assert_eq!(
                PdhPlaSetItemListW(cname_w.as_ptr(), null(), item.as_ptr()),
                ERROR_SUCCESS
            );
            item.as_mut_ptr().add(0x00).cast::<u32>().write_unaligned(PLA_TRACE_LOG);
            assert_eq!(
                PdhPlaAddItemW(cname_w.as_ptr(), null(), item.as_ptr()),
                PDH_PLA_ERROR_TYPE_MISMATCH
            );
            assert_eq!(
                PdhPlaSetItemListW(cname_w.as_ptr(), null(), item.as_ptr()),
                PDH_PLA_ERROR_TYPE_MISMATCH
            );
            assert_eq!(
                PdhPlaRemoveAllItemsW(cname_w.as_ptr(), null()),
                ERROR_SUCCESS
            );
            let cname_a = format!("{cname}\0");
            assert_eq!(
                PdhPlaRemoveAllItemsA(cname_a.as_ptr(), null()),
                ERROR_SUCCESS
            );

            // Schedule + GetSchedule.
            let mut sched = [0u8; PDH_TIME_INFO_SIZE];
            sched[0..8].copy_from_slice(&130_000_000_000_000_000i64.to_le_bytes());
            sched[8..16].copy_from_slice(&140_000_000_000_000_000i64.to_le_bytes());
            assert_eq!(
                PdhPlaScheduleW(cname_w.as_ptr(), null(), PLA_AUTO_MODE_AT, sched.as_ptr()),
                ERROR_SUCCESS
            );
            let mut st_mode = 0u32;
            let mut et_mode = 0u32;
            let mut out_sched = [0u8; PDH_TIME_INFO_SIZE];
            assert_eq!(
                PdhPlaGetScheduleW(
                    cname_w.as_ptr(),
                    null(),
                    &mut st_mode,
                    &mut et_mode,
                    out_sched.as_mut_ptr()
                ),
                ERROR_SUCCESS
            );
            assert_eq!((st_mode, et_mode), (PLA_AUTO_MODE_AT, PLA_AUTO_MODE_AT));
            assert_eq!(
                i64::from_le_bytes(out_sched[0..8].try_into().unwrap()),
                130_000_000_000_000_000i64
            );

            // Clear schedule and reset the collection identity.
            let mut clear_sched = [0u8; PDH_TIME_INFO_SIZE];
            assert_eq!(
                PdhPlaScheduleA(
                    cname_a.as_ptr(),
                    null(),
                    PLA_AUTO_MODE_NONE,
                    clear_sched.as_mut_ptr()
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                PdhiPlaSetRunAs(cname_w.as_ptr(), null(), to_wide_z("<Default>").as_ptr(), null()),
                ERROR_SUCCESS
            );
            assert_eq!(
                PdhPlaSetRunAsW(cname_w.as_ptr(), null(), to_wide_z("<Default>").as_ptr(), null()),
                ERROR_SUCCESS
            );
            assert_eq!(
                PdhPlaSetRunAsW(
                    cname_w.as_ptr(),
                    null(),
                    to_wide_z(r"CONTOSO\NoSuchAccount").as_ptr(),
                    to_wide_z("secret").as_ptr()
                ),
                PDH_ACCESS_DENIED
            );
            assert_eq!(PdhPlaDeleteA(cname_a.as_ptr(), null()), ERROR_SUCCESS);
            assert_eq!(
                PdhPlaDeleteW(cname_w.as_ptr(), null()),
                PDH_PLA_ERROR_NOSTART
            );

            // Restore temporary registry values.
            match old_ver {
                Some(v) => {
                    let _ = reg_set_string(cv_key.0, "CurrentVersion", &v, REG_SZ);
                }
                None => {
                    let _ = RegDeleteValueW(cv_key.0, to_wide_z("CurrentVersion").as_ptr());
                }
            }
            match old_bld {
                Some(v) => {
                    let _ = reg_set_string(cv_key.0, "CurrentBuildNumber", &v, REG_SZ);
                }
                None => {
                    let _ = RegDeleteValueW(cv_key.0, to_wide_z("CurrentBuildNumber").as_ptr());
                }
            }
            match old_cfg {
                Some(v) => {
                    let _ = reg_set_dword(qroot.0, "Configuration", v);
                }
                None => {
                    let _ = RegDeleteValueW(qroot.0, to_wide_z("Configuration").as_ptr());
                }
            }
            match old_rb {
                Some(v) => {
                    let _ = reg_set_string(sm_key.0, "Replace Blanks", &v, REG_SZ);
                }
                None => {
                    let _ = RegDeleteValueW(sm_key.0, to_wide_z("Replace Blanks").as_ptr());
                }
            }
        }
    }

    #[test]
    fn log_service_control_and_command_round_trip() {
        unsafe {
            let qname = unique_tag("PdlQuery");
            let full = format!("{PERFDATALOG_QUERIES}\\{qname}");
            let (qkey, _) = reg_create(&full, KEY_ALL_ACCESS).unwrap();
            reg_set_dword(qkey.0, "Log File Type", 1).unwrap();
            reg_set_dword(qkey.0, "Auto Name Interval", 15).unwrap();
            reg_set_dword(qkey.0, "Log File Auto Format", 2).unwrap();
            reg_set_dword(qkey.0, "Auto Rename Units", 3).unwrap();
            reg_set_string(qkey.0, "Log Default Directory", r"C:\PerfLogs", REG_SZ).unwrap();
            reg_set_string(qkey.0, "Base Filename", "pdl_test", REG_SZ).unwrap();
            reg_set_multisz(qkey.0, "Counter List", &[r"\Memory\Available Bytes".to_owned()])
                .unwrap();

            let qname_w = to_wide_z(&qname);
            let mut sz = 0u32;
            assert_eq!(
                PdhLogServiceControlW(null(), qname_w.as_ptr(), 0x400, null_mut(), &mut sz),
                PDH_MORE_DATA
            );
            assert!(sz as usize > PDH_LOGSVC_QUERY_INFO_SIZE_X64);
            let mut buf = vec![0u8; sz as usize];
            assert_eq!(
                PdhLogServiceControlW(
                    null(),
                    qname_w.as_ptr(),
                    0x400,
                    buf.as_mut_ptr(),
                    &mut sz
                ),
                ERROR_SUCCESS
            );
            assert_eq!(buf.as_ptr().add(0x28).cast::<u32>().read_unaligned(), 1);
            assert_eq!(buf.as_ptr().add(0x30).cast::<u32>().read_unaligned(), 15);
            let qname_a = format!("{qname}\0");
            let mut sz_a = 0u32;
            assert_eq!(
                PdhLogServiceControlA(null(), qname_a.as_ptr(), 0x400, null_mut(), &mut sz_a),
                PDH_MORE_DATA
            );
            let mut slab_a = vec![0x66u8; sz_a as usize + 2];
            assert_eq!(
                PdhLogServiceControlA(
                    null(),
                    qname_a.as_ptr(),
                    0x400,
                    slab_a.as_mut_ptr().add(1),
                    &mut sz_a
                ),
                ERROR_SUCCESS
            );
            assert_eq!((slab_a[0], slab_a[slab_a.len() - 1]), (0x66, 0x66));
            assert_eq!(
                slab_a.as_ptr().add(1 + 0x28).cast::<u32>().read_unaligned(),
                1
            );
            assert_eq!(
                PdhLogServiceControlW(null(), qname_w.as_ptr(), 0x100, buf.as_mut_ptr(), &mut sz),
                PDH_NOT_IMPLEMENTED
            );

            // PdhLogServiceCommandW/A against a temporary guest PerfDataLog service.
            let scm = OpenSCManagerW(null(), null(), KEY_ALL_ACCESS);
            assert!(!scm.is_null());
            let svc_w = to_wide_z("PerfDataLog");
            let svc = CreateServiceW(
                scm,
                svc_w.as_ptr(),
                svc_w.as_ptr(),
                KEY_ALL_ACCESS,
                0x10,
                3,
                1,
                to_wide_z(r"C:\Windows\System32\smlogsvc.exe").as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
            );
            let mut st_out = 0u32;
            assert_eq!(
                PdhLogServiceCommandW(null(), null(), 0x00, &mut st_out),
                ERROR_SUCCESS
            );
            assert_eq!(st_out, 0x2000);
            st_out = 0;
            assert_eq!(
                PdhLogServiceCommandA(null(), null(), 0x00, &mut st_out),
                ERROR_SUCCESS
            );
            assert_eq!(st_out, 0x2000);
            assert_eq!(
                PdhLogServiceCommandA(null(), null(), 0x02, &mut st_out),
                PDH_NOT_IMPLEMENTED
            );
            if !svc.is_null() {
                let _ = DeleteService(svc);
                let _ = CloseServiceHandle(svc);
            }
            let _ = CloseServiceHandle(scm);

            drop(qkey);
            if let Ok(root) = reg_open(PERFDATALOG_QUERIES, KEY_ALL_ACCESS) {
                let _ = RegDeleteKeyW(root.0, qname_w.as_ptr());
            }
        }
    }
}
