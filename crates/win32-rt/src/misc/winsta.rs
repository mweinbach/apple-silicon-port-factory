// Ported from Wine 11.23 dlls/winsta/ (LGPL-2.1-or-later)
//! `winsta.dll`: Windows Terminal Services / Window Station native client library.
//!
//! Backs local server open/close (`WinStationOpenServerA/W`, `WinStationCloseServer`),
//! session enumeration (`WinStationEnumerateA/W`, `WinStationFreeMemory`), session name/ID
//! conversion (`WinStationNameFromLogonIdA/W`, `LogonIdFromWinStationNameA/W`), session
//! information queries (`WinStationQueryInformationA/W`), process enumeration and user SID
//! lookup (`WinStationGetProcessSid`, `WinStationGetAllProcesses`, `WinStationFreeGAPMemory`),
//! and console notification registration (`WinStationRegisterConsoleNotification`,
//! `WinStationUnRegisterConsoleNotification`). Remote RDP-only operations return documented
//! Win32 error codes honestly.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::strings::{from_ansi, from_wide, to_wide};
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

mod licensing;
mod retail;
mod station_ops;
mod sta98;
pub use sta98::*;
// @exports WinStationEnumerate_IndexedW WinStationEnumerate_IndexedA
// @exports WinStationGetLanAdapterNameW WinStationGetLanAdapterNameA
// @exports _WinStationNotifyLogon _WinStationNotifyLogoff _WinStationUpdateUserConfig
// @exports _WinStationReadRegistry _WinStationUpdateSettings

// @exports ServerLicensingLoadPolicy ServerLicensingUnloadPolicy
pub use retail::{ServerLicensingLoadPolicy, ServerLicensingUnloadPolicy};
// @exports ServerLicensingOpenA ServerLicensingOpenW ServerLicensingClose
// @exports ServerLicensingGetAvailablePolicyIds ServerLicensingGetPolicy ServerLicensingSetPolicy
// @exports ServerLicensingDeactivateCurrentPolicy ServerLicensingGetPolicyInformationA
// @exports ServerLicensingGetPolicyInformationW ServerLicensingFreePolicyInformation
pub use licensing::{
    ServerLicensingClose, ServerLicensingDeactivateCurrentPolicy,
    ServerLicensingFreePolicyInformation, ServerLicensingGetAvailablePolicyIds,
    ServerLicensingGetPolicy, ServerLicensingGetPolicyInformationA,
    ServerLicensingGetPolicyInformationW, ServerLicensingOpenA, ServerLicensingOpenW,
    ServerLicensingSetPolicy, LCPOLICYINFOGENERICA, LCPOLICYINFOGENERICW,
};

// @exports WinStationRenameA WinStationRenameW WinStationCheckLoopBack
// @exports WinStationQueryUpdateRequired WinStationBroadcastSystemMessage
// @exports WinStationSendWindowMessage WinStationShadow WinStationShadowStop
// @exports _WinStationShadowTarget
pub use station_ops::{
    WinStationBroadcastSystemMessage, WinStationCheckLoopBack, WinStationQueryUpdateRequired,
    WinStationRenameA, WinStationRenameW, WinStationSendWindowMessage, WinStationShadow,
    WinStationShadowStop, _WinStationShadowTarget, WINSTATIONSHADOW,
};

// ---------------------------------------------------------------------------
// Constants & ABI structures (winsta.h / winternl.h, Win64)
// ---------------------------------------------------------------------------

pub const SERVERNAME_CURRENT: HANDLE = std::ptr::null_mut();
pub const LOGONID_CURRENT: ULONG = u32::MAX;

pub const WINSTATIONNAME_LENGTH: usize = 32;
pub const DOMAIN_LENGTH: usize = 17;
pub const USERNAME_LENGTH: usize = 20;

// WINSTATIONSTATECLASS
pub const STATE_ACTIVE: u32 = 0;
pub const STATE_CONNECTED: u32 = 1;
pub const STATE_CONNECT_QUERY: u32 = 2;
pub const STATE_SHADOW: u32 = 3;
pub const STATE_DISCONNECTED: u32 = 4;
pub const STATE_IDLE: u32 = 5;
pub const STATE_LISTEN: u32 = 6;
pub const STATE_RESET: u32 = 7;
pub const STATE_DOWN: u32 = 8;
pub const STATE_INIT: u32 = 9;

// WINSTATIONINFOCLASS
pub const WINSTATION_CREATE_DATA: u32 = 0;
pub const WINSTATION_CONFIGURATION: u32 = 1;
pub const WINSTATION_PD_PARAMS: u32 = 2;
pub const WINSTATION_WD: u32 = 3;
pub const WINSTATION_PD: u32 = 4;
pub const WINSTATION_PRINTER: u32 = 5;
pub const WINSTATION_CLIENT: u32 = 6;
pub const WINSTATION_MODULES: u32 = 7;
pub const WINSTATION_INFORMATION: u32 = 8;
pub const WINSTATION_TRACE: u32 = 9;
pub const WINSTATION_BEEP: u32 = 10;
pub const WINSTATION_ENCRYPTION_OFF: u32 = 11;
pub const WINSTATION_ENCRYPTION_PERM: u32 = 12;
pub const WINSTATION_WIN_STATION_NAME: u32 = 13;
pub const WINSTATION_USER_TOKEN: u32 = 14;
pub const WINSTATION_SHADOW_INFO: u32 = 26;
pub const WINSTATION_LOCKED_STATE: u32 = 28;
pub const WINSTATION_REMOTE_ADDRESS: u32 = 29;
pub const WINSTATION_IS_SESSION_REMOTEABLE: u32 = 30;

// Win32 error codes specific to WTS / WinStation
const ERROR_NO_TOKEN: u32 = 1008;
const RPC_S_SERVER_UNAVAILABLE: u32 = 1722;
const ERROR_CTX_WINSTATION_NOT_FOUND: u32 = 7022;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SESSIONIDW {
    pub SessionId: ULONG,
    pub WinStationName: [u16; WINSTATIONNAME_LENGTH + 1],
    pub _pad0: [u8; 2],
    pub State: u32,
}
const _: () = assert!(std::mem::size_of::<SESSIONIDW>() == 76);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SESSIONIDA {
    pub SessionId: ULONG,
    pub WinStationName: [u8; WINSTATIONNAME_LENGTH + 1],
    pub _pad0: [u8; 3],
    pub State: u32,
}
const _: () = assert!(std::mem::size_of::<SESSIONIDA>() == 44);

/// `WINSTATIONINFORMATIONW` layout matching `winternl.h` (`70 + 2 pad + 4 LogonId + 1140 = 1216` bytes).
/// Explicit `_pad*` fields eliminate implicit uninitialized padding before byte-slice serialization.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WINSTATIONINFORMATIONW {
    pub ConnectState: u32,
    pub WinStationName: [u16; WINSTATIONNAME_LENGTH + 1],
    pub _pad0: [u8; 2],
    pub LogonId: ULONG,
    pub _pad1: [u8; 4],
    pub ConnectTime: i64,
    pub DisconnectTime: i64,
    pub LastInputTime: i64,
    pub LogonTime: i64,
    pub Status: [u8; 1016],
    pub Domain: [u16; DOMAIN_LENGTH + 1],
    pub UserName: [u16; USERNAME_LENGTH + 1],
    pub _pad2: [u8; 2],
    pub CurrentTime: i64,
}
const _: () = assert!(std::mem::size_of::<WINSTATIONINFORMATIONW>() == 1216);
const _: () = assert!(std::mem::offset_of!(WINSTATIONINFORMATIONW, LogonId) == 72);
const _: () = assert!(std::mem::offset_of!(WINSTATIONINFORMATIONW, ConnectTime) == 80);
const _: () = assert!(std::mem::offset_of!(WINSTATIONINFORMATIONW, CurrentTime) == 1208);

/// `WINSTATIONINFORMATIONA` layout with explicit zero-initialized `_pad*` fields (1144 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WINSTATIONINFORMATIONA {
    pub ConnectState: u32,
    pub WinStationName: [u8; WINSTATIONNAME_LENGTH + 1],
    pub _pad0: [u8; 3],
    pub LogonId: ULONG,
    pub _pad1: [u8; 4],
    pub ConnectTime: i64,
    pub DisconnectTime: i64,
    pub LastInputTime: i64,
    pub LogonTime: i64,
    pub Status: [u8; 1016],
    pub Domain: [u8; DOMAIN_LENGTH + 1],
    pub UserName: [u8; USERNAME_LENGTH + 1],
    pub _pad2: [u8; 1],
    pub CurrentTime: i64,
}
const _: () = assert!(std::mem::size_of::<WINSTATIONINFORMATIONA>() == 1144);
const _: () = assert!(std::mem::offset_of!(WINSTATIONINFORMATIONA, LogonId) == 40);
const _: () = assert!(std::mem::offset_of!(WINSTATIONINFORMATIONA, ConnectTime) == 48);
const _: () = assert!(std::mem::offset_of!(WINSTATIONINFORMATIONA, CurrentTime) == 1136);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WINSTATIONREMOTEADDRESS {
    pub sin_family: u16,
    pub sin_port: u16,
    pub in_addr: [u8; 20],
    pub reserved: [u8; 6],
}
const _: () = assert!(std::mem::size_of::<WINSTATIONREMOTEADDRESS>() == 30);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WINSTATIONUSERTOKEN {
    pub ProcessId: HANDLE,
    pub ThreadId: HANDLE,
    pub UserToken: HANDLE,
}
const _: () = assert!(std::mem::size_of::<WINSTATIONUSERTOKEN>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TS_COUNTER_HEADER {
    pub CounterID: ULONG,
    pub Result: u8,
    pub _pad: [u8; 3],
}
const _: () = assert!(std::mem::size_of::<TS_COUNTER_HEADER>() == 8);

/// Terminal Services counter entry (`winsta.h` / `[MS-TSTS]`, Win64 24 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TS_COUNTER {
    pub CounterHead: TS_COUNTER_HEADER,
    pub Value: ULONG,
    pub _pad: [u8; 4],
    pub StartTime: i64,
}
const _: () = {
    assert!(std::mem::size_of::<TS_COUNTER>() == 24);
    assert!(std::mem::offset_of!(TS_COUNTER, Value) == 8);
    assert!(std::mem::offset_of!(TS_COUNTER, StartTime) == 16);
};

// Documented TermSrv counter IDs ([MS-TSTS] / phnt winsta.h).
pub const TERMSRV_TOTAL_SESSIONS: ULONG = 1;
pub const TERMSRV_DISC_SESSIONS: ULONG = 2;
pub const TERMSRV_RECON_SESSIONS: ULONG = 3;
pub const TERMSRV_CURRENT_ACTIVE_SESSIONS: ULONG = 4;
pub const TERMSRV_CURRENT_DISC_SESSIONS: ULONG = 5;
pub const TERMSRV_PENDING_SESSIONS: ULONG = 6;
pub const TERMSRV_SUCC_TOTAL_LOGONS: ULONG = 7;
pub const TERMSRV_SUCC_LOCAL_LOGONS: ULONG = 8;
pub const TERMSRV_SUCC_REMOTE_LOGONS: ULONG = 9;
pub const TERMSRV_SUCC_SESSION0_LOGONS: ULONG = 10;
pub const TERMSRV_CURRENT_TERMINATING_SESSIONS: ULONG = 11;
pub const TERMSRV_CURRENT_LOGGEDON_SESSIONS: ULONG = 12;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UNICODE_STRING_WINSTA {
    pub Length: WORD,
    pub MaximumLength: WORD,
    pub Buffer: LPWSTR,
}
const _: () = assert!(std::mem::size_of::<UNICODE_STRING_WINSTA>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TS_SYS_PROCESS_INFORMATION {
    pub NextEntryOffset: ULONG,
    pub NumberOfThreads: ULONG,
    pub SpareLi1: i64,
    pub SpareLi2: i64,
    pub SpareLi3: i64,
    pub CreateTime: i64,
    pub UserTime: i64,
    pub KernelTime: i64,
    pub ImageName: UNICODE_STRING_WINSTA,
    pub BasePriority: LONG,
    pub UniqueProcessId: ULONG,
    pub InheritedFromUniqueProcessId: ULONG,
    pub HandleCount: ULONG,
    pub SessionId: ULONG,
    pub SpareUl3: ULONG,
    pub PeakVirtualSize: SIZE_T,
    pub VirtualSize: SIZE_T,
    pub PageFaultCount: ULONG,
    pub PeakWorkingSetSize: ULONG,
    pub WorkingSetSize: ULONG,
    pub QuotaPeakPagedPoolUsage: SIZE_T,
    pub QuotaPagedPoolUsage: SIZE_T,
    pub QuotaPeakNonPagedPoolUsage: SIZE_T,
    pub QuotaNonPagedPoolUsage: SIZE_T,
    pub PagefileUsage: SIZE_T,
    pub PeakPagefileUsage: SIZE_T,
    pub PrivatePageCount: SIZE_T,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TS_ALL_PROCESSES_INFO {
    pub pTsProcessInfo: *mut TS_SYS_PROCESS_INFORMATION,
    pub SizeOfSid: DWORD,
    pub pSid: *mut u8,
}
const _: () = assert!(std::mem::size_of::<TS_ALL_PROCESSES_INFO>() == 24);

// ---------------------------------------------------------------------------
// Internal state
// ---------------------------------------------------------------------------

struct ServerEntry {
    _name: String,
    is_local: bool,
}

struct WinStaState {
    servers: HashMap<usize, ServerEntry>,
    notifications: HashMap<(usize, usize), ULONG>,
    gap_allocs: HashSet<usize>,
    session_names: HashMap<ULONG, String>,
    shadows: HashMap<ULONG, station_ops::ShadowEntry>,
    boot_filetime: u64,
}

static NEXT_SERVER_HANDLE: AtomicUsize = AtomicUsize::new(0x5753_0001);

fn winsta_state() -> &'static Mutex<WinStaState> {
    static STATE: OnceLock<Mutex<WinStaState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(WinStaState {
            servers: HashMap::new(),
            notifications: HashMap::new(),
            gap_allocs: HashSet::new(),
            session_names: HashMap::new(),
            shadows: HashMap::new(),
            boot_filetime: now_filetime(),
        })
    })
}

fn current_computer_name() -> String {
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    if unsafe { crate::kernel32::sysinfo::GetComputerNameW(buf.as_mut_ptr(), &mut len) } != FALSE {
        String::from_utf16_lossy(&buf[..len as usize])
    } else {
        "APPLE-SILICON".to_string()
    }
}

fn current_user_name() -> String {
    let mut buf = [0u16; 257];
    let mut len = buf.len() as u32;
    if unsafe { crate::advapi32::GetUserNameW(buf.as_mut_ptr(), &mut len) } != FALSE && len > 0 {
        let chars = (len as usize).saturating_sub(1);
        String::from_utf16_lossy(&buf[..chars])
    } else {
        std::env::var("USER").unwrap_or_else(|_| "player".to_string())
    }
}

fn current_process_basename() -> String {
    let full = if crate::try_loader().is_some() {
        let mut buf = [0u16; 512];
        let n = unsafe {
            crate::kernel32::module::GetModuleFileNameW(
                std::ptr::null_mut(),
                buf.as_mut_ptr(),
                buf.len() as u32,
            )
        };
        if n > 0 {
            String::from_utf16_lossy(&buf[..n as usize])
        } else {
            String::new()
        }
    } else {
        String::new()
    };
    let resolved = if !full.is_empty() {
        full
    } else {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "process.exe".to_string())
    };
    resolved.rsplit(['\\', '/']).next().unwrap_or(&resolved).to_string()
}

fn current_session_id() -> u32 {
    let mut sid = 1u32;
    let pid = unsafe { crate::kernel32::process::GetCurrentProcessId() };
    unsafe {
        crate::kernel32::process::ProcessIdToSessionId(pid, &mut sid);
    }
    sid
}

fn current_user_sid_bytes() -> Option<Vec<u8>> {
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if crate::advapi32::OpenProcessToken(
            crate::kernel32::process::GetCurrentProcess(),
            0x0008, // TOKEN_QUERY
            &mut token,
        ) == FALSE
        {
            return None;
        }
        let mut need = 0u32;
        crate::advapi32::GetTokenInformation(token, 1, std::ptr::null_mut(), 0, &mut need);
        let result = if need > 16 {
            let mut buf = vec![0u8; need as usize];
            let mut got = 0u32;
            if crate::advapi32::GetTokenInformation(token, 1, buf.as_mut_ptr(), need, &mut got) != FALSE {
                let sid_len = (got as usize).saturating_sub(16);
                if sid_len > 0 && 16 + sid_len <= buf.len() {
                    Some(buf[16..16 + sid_len].to_vec())
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        crate::handles::close(token);
        result
    }
}

fn is_local_server_name(name: &str) -> bool {
    let trimmed = name.trim().trim_start_matches('\\');
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed.eq_ignore_ascii_case("localhost")
        || trimmed == "127.0.0.1"
    {
        return true;
    }
    trimmed.eq_ignore_ascii_case(&current_computer_name())
}

fn validate_server(server: HANDLE) -> Result<(), u32> {
    if server.is_null() {
        return Ok(());
    }
    let st = winsta_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.servers.get(&(server as usize)) {
        Some(entry) if entry.is_local => Ok(()),
        Some(_) => Err(RPC_S_SERVER_UNAVAILABLE),
        None => Err(ERROR_INVALID_HANDLE),
    }
}

fn open_server_inner(name: String) -> HANDLE {
    let is_local = is_local_server_name(&name);
    let id = NEXT_SERVER_HANDLE.fetch_add(4, Ordering::Relaxed);
    let mut st = winsta_state().lock().unwrap_or_else(|e| e.into_inner());
    st.servers.insert(id, ServerEntry { _name: name, is_local });
    id as HANDLE
}

pub(crate) fn session_name_for_id(session_id: ULONG) -> Option<String> {
    let console_id = current_session_id();
    let default_name = if session_id == console_id {
        "Console"
    } else if session_id == 0 {
        "Services"
    } else {
        return None;
    };
    let st = winsta_state().lock().unwrap_or_else(|e| e.into_inner());
    Some(
        st.session_names
            .get(&session_id)
            .cloned()
            .unwrap_or_else(|| default_name.to_string()),
    )
}

fn resolve_logon_id(logon_id: ULONG) -> Result<(ULONG, String, u32), u32> {
    let console_id = current_session_id();
    let effective = if logon_id == LOGONID_CURRENT {
        console_id
    } else {
        logon_id
    };
    if effective == console_id {
        let name = session_name_for_id(console_id).unwrap_or_else(|| "Console".to_string());
        Ok((console_id, name, STATE_ACTIVE))
    } else if effective == 0 {
        let name = session_name_for_id(0).unwrap_or_else(|| "Services".to_string());
        Ok((0, name, STATE_DISCONNECTED))
    } else {
        Err(ERROR_CTX_WINSTATION_NOT_FOUND)
    }
}

fn find_logon_id_by_name(name: &str) -> Option<ULONG> {
    let console_id = current_session_id();
    let console_name = session_name_for_id(console_id).unwrap_or_else(|| "Console".to_string());
    if name.eq_ignore_ascii_case(&console_name) {
        return Some(console_id);
    }
    if console_id != 0 {
        let svc_name = session_name_for_id(0).unwrap_or_else(|| "Services".to_string());
        if name.eq_ignore_ascii_case(&svc_name) {
            return Some(0);
        }
    }
    None
}

fn copy_wide_fixed<const N: usize>(src: &str) -> [u16; N] {
    let mut out = [0u16; N];
    if N == 0 {
        return out;
    }
    for (i, ch) in src.encode_utf16().take(N - 1).enumerate() {
        out[i] = ch;
    }
    out
}

fn copy_ansi_fixed<const N: usize>(src: &str) -> [u8; N] {
    let mut out = [0u8; N];
    if N == 0 {
        return out;
    }
    let bytes = src.as_bytes();
    let n = bytes.len().min(N - 1);
    out[..n].copy_from_slice(&bytes[..n]);
    out
}

unsafe fn write_bytes_checked(
    dst: *mut c_void,
    dst_len: ULONG,
    src: &[u8],
    ret_len: *mut ULONG,
) -> BOOL {
    let need = src.len() as ULONG;
    if !ret_len.is_null() {
        std::ptr::write_unaligned(ret_len, need);
    }
    if dst.is_null() || dst_len < need {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    if !src.is_empty() {
        std::ptr::copy_nonoverlapping(src.as_ptr(), dst as *mut u8, src.len());
    }
    TRUE
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WinStationOpenServerA(p_server_name: LPSTR) -> HANDLE {
    let name = if p_server_name.is_null() {
        String::new()
    } else {
        from_ansi(p_server_name)
    };
    open_server_inner(name)
}

pub unsafe extern "win64" fn WinStationOpenServerW(p_server_name: LPWSTR) -> HANDLE {
    let name = if p_server_name.is_null() {
        String::new()
    } else {
        from_wide(p_server_name)
    };
    open_server_inner(name)
}

pub unsafe extern "win64" fn WinStationCloseServer(h_server: HANDLE) -> BOOL {
    if h_server.is_null() {
        return TRUE;
    }
    let mut st = winsta_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.servers.remove(&(h_server as usize)).is_some() {
        TRUE
    } else {
        set_last_error(ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn WinStationFreeMemory(p_memory: LPVOID) -> BOOL {
    if !p_memory.is_null() {
        let mut st = winsta_state().lock().unwrap_or_else(|e| e.into_inner());
        st.gap_allocs.remove(&(p_memory as usize));
        drop(st);
        crate::heap::free(p_memory);
    }
    TRUE
}

pub unsafe extern "win64" fn WinStationFreeGAPMemory(
    _level: ULONG,
    p_ts_all_processes_info: *mut TS_ALL_PROCESSES_INFO,
    _number_of_processes: ULONG,
) -> BOOL {
    WinStationFreeMemory(p_ts_all_processes_info as LPVOID)
}

pub unsafe extern "win64" fn WinStationEnumerateW(
    h_server: HANDLE,
    pp_session_ids: *mut *mut SESSIONIDW,
    p_count: *mut ULONG,
) -> BOOL {
    if pp_session_ids.is_null() || p_count.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_server(h_server) {
        std::ptr::write_unaligned(pp_session_ids, std::ptr::null_mut());
        std::ptr::write_unaligned(p_count, 0);
        set_last_error(e);
        return FALSE;
    }

    let console_id = current_session_id();
    let console_name = session_name_for_id(console_id).unwrap_or_else(|| "Console".to_string());
    let entries = if console_id == 0 {
        vec![SESSIONIDW {
            SessionId: 0,
            WinStationName: copy_wide_fixed(&console_name),
            _pad0: [0; 2],
            State: STATE_ACTIVE,
        }]
    } else {
        let svc_name = session_name_for_id(0).unwrap_or_else(|| "Services".to_string());
        vec![
            SESSIONIDW {
                SessionId: 0,
                WinStationName: copy_wide_fixed(&svc_name),
                _pad0: [0; 2],
                State: STATE_DISCONNECTED,
            },
            SESSIONIDW {
                SessionId: console_id,
                WinStationName: copy_wide_fixed(&console_name),
                _pad0: [0; 2],
                State: STATE_ACTIVE,
            },
        ]
    };

    let bytes = entries.len() * std::mem::size_of::<SESSIONIDW>();
    let buf = crate::heap::alloc(bytes, true) as *mut SESSIONIDW;
    if buf.is_null() {
        std::ptr::write_unaligned(pp_session_ids, std::ptr::null_mut());
        std::ptr::write_unaligned(p_count, 0);
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    }
    for (i, item) in entries.iter().enumerate() {
        std::ptr::write_unaligned(buf.add(i), *item);
    }
    std::ptr::write_unaligned(pp_session_ids, buf);
    std::ptr::write_unaligned(p_count, entries.len() as ULONG);
    TRUE
}

pub unsafe extern "win64" fn WinStationEnumerateA(
    h_server: HANDLE,
    pp_session_ids: *mut *mut SESSIONIDA,
    p_count: *mut ULONG,
) -> BOOL {
    if pp_session_ids.is_null() || p_count.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_server(h_server) {
        std::ptr::write_unaligned(pp_session_ids, std::ptr::null_mut());
        std::ptr::write_unaligned(p_count, 0);
        set_last_error(e);
        return FALSE;
    }

    let console_id = current_session_id();
    let console_name = session_name_for_id(console_id).unwrap_or_else(|| "Console".to_string());
    let entries = if console_id == 0 {
        vec![SESSIONIDA {
            SessionId: 0,
            WinStationName: copy_ansi_fixed(&console_name),
            _pad0: [0; 3],
            State: STATE_ACTIVE,
        }]
    } else {
        let svc_name = session_name_for_id(0).unwrap_or_else(|| "Services".to_string());
        vec![
            SESSIONIDA {
                SessionId: 0,
                WinStationName: copy_ansi_fixed(&svc_name),
                _pad0: [0; 3],
                State: STATE_DISCONNECTED,
            },
            SESSIONIDA {
                SessionId: console_id,
                WinStationName: copy_ansi_fixed(&console_name),
                _pad0: [0; 3],
                State: STATE_ACTIVE,
            },
        ]
    };

    let bytes = entries.len() * std::mem::size_of::<SESSIONIDA>();
    let buf = crate::heap::alloc(bytes, true) as *mut SESSIONIDA;
    if buf.is_null() {
        std::ptr::write_unaligned(pp_session_ids, std::ptr::null_mut());
        std::ptr::write_unaligned(p_count, 0);
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    }
    for (i, item) in entries.iter().enumerate() {
        std::ptr::write_unaligned(buf.add(i), *item);
    }
    std::ptr::write_unaligned(pp_session_ids, buf);
    std::ptr::write_unaligned(p_count, entries.len() as ULONG);
    TRUE
}

pub unsafe extern "win64" fn WinStationNameFromLogonIdW(
    h_server: HANDLE,
    logon_id: ULONG,
    p_winstation_name: LPWSTR,
) -> BOOL {
    if p_winstation_name.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    let (_, name, _) = match resolve_logon_id(logon_id) {
        Ok(v) => v,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    let fixed = copy_wide_fixed::<{ WINSTATIONNAME_LENGTH + 1 }>(&name);
    std::ptr::copy_nonoverlapping(
        fixed.as_ptr() as *const u8,
        p_winstation_name as *mut u8,
        std::mem::size_of_val(&fixed),
    );
    TRUE
}

pub unsafe extern "win64" fn WinStationNameFromLogonIdA(
    h_server: HANDLE,
    logon_id: ULONG,
    p_winstation_name: LPSTR,
) -> BOOL {
    if p_winstation_name.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    let (_, name, _) = match resolve_logon_id(logon_id) {
        Ok(v) => v,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    let fixed = copy_ansi_fixed::<{ WINSTATIONNAME_LENGTH + 1 }>(&name);
    std::ptr::copy_nonoverlapping(fixed.as_ptr(), p_winstation_name, fixed.len());
    TRUE
}

pub unsafe extern "win64" fn LogonIdFromWinStationNameW(
    h_server: HANDLE,
    p_winstation_name: LPCWSTR,
    p_logon_id: *mut ULONG,
) -> BOOL {
    if p_winstation_name.is_null() || p_logon_id.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    let name = from_wide(p_winstation_name);
    if let Some(sid) = find_logon_id_by_name(&name) {
        std::ptr::write_unaligned(p_logon_id, sid);
        TRUE
    } else {
        set_last_error(ERROR_CTX_WINSTATION_NOT_FOUND);
        FALSE
    }
}

pub unsafe extern "win64" fn LogonIdFromWinStationNameA(
    h_server: HANDLE,
    p_winstation_name: LPCSTR,
    p_logon_id: *mut ULONG,
) -> BOOL {
    if p_winstation_name.is_null() || p_logon_id.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    let name = from_ansi(p_winstation_name);
    if let Some(sid) = find_logon_id_by_name(&name) {
        std::ptr::write_unaligned(p_logon_id, sid);
        TRUE
    } else {
        set_last_error(ERROR_CTX_WINSTATION_NOT_FOUND);
        FALSE
    }
}

pub unsafe extern "win64" fn WinStationQueryInformationW(
    h_server: HANDLE,
    logon_id: ULONG,
    info_class: u32,
    p_info: LPVOID,
    info_length: ULONG,
    p_return_length: *mut ULONG,
) -> BOOL {
    if let Err(e) = validate_server(h_server) {
        if !p_return_length.is_null() {
            std::ptr::write_unaligned(p_return_length, 0);
        }
        set_last_error(e);
        return FALSE;
    }
    let (sid, winstation, state) = match resolve_logon_id(logon_id) {
        Ok(v) => v,
        Err(e) => {
            if !p_return_length.is_null() {
                std::ptr::write_unaligned(p_return_length, 0);
            }
            set_last_error(e);
            return FALSE;
        }
    };

    match info_class {
        WINSTATION_INFORMATION => {
            let boot_ft = winsta_state().lock().unwrap_or_else(|e| e.into_inner()).boot_filetime as i64;
            let now_ft = now_filetime() as i64;
            let domain = current_computer_name();
            let user = if sid == 0 { String::new() } else { current_user_name() };
            let info = WINSTATIONINFORMATIONW {
                ConnectState: state,
                WinStationName: copy_wide_fixed(&winstation),
                _pad0: [0; 2],
                LogonId: sid,
                _pad1: [0; 4],
                ConnectTime: boot_ft,
                DisconnectTime: 0,
                LastInputTime: now_ft,
                LogonTime: boot_ft,
                Status: [0u8; 1016],
                Domain: copy_wide_fixed(&domain),
                UserName: copy_wide_fixed(&user),
                _pad2: [0; 2],
                CurrentTime: now_ft,
            };
            let bytes = std::slice::from_raw_parts(
                (&info as *const WINSTATIONINFORMATIONW) as *const u8,
                std::mem::size_of::<WINSTATIONINFORMATIONW>(),
            );
            write_bytes_checked(p_info, info_length, bytes, p_return_length)
        }
        WINSTATION_WIN_STATION_NAME => {
            let fixed = copy_wide_fixed::<{ WINSTATIONNAME_LENGTH + 1 }>(&winstation);
            let bytes = std::slice::from_raw_parts(
                fixed.as_ptr() as *const u8,
                std::mem::size_of_val(&fixed),
            );
            write_bytes_checked(p_info, info_length, bytes, p_return_length)
        }
        WINSTATION_SHADOW_INFO => {
            let shadow = station_ops::query_shadow_info(sid);
            let bytes = std::slice::from_raw_parts(
                (&shadow as *const WINSTATIONSHADOW) as *const u8,
                std::mem::size_of::<WINSTATIONSHADOW>(),
            );
            write_bytes_checked(p_info, info_length, bytes, p_return_length)
        }
        WINSTATION_REMOTE_ADDRESS => {
            let addr = WINSTATIONREMOTEADDRESS {
                sin_family: 0, // AF_UNSPEC (local console)
                sin_port: 0,
                in_addr: [0u8; 20],
                reserved: [0u8; 6],
            };
            let bytes = std::slice::from_raw_parts(
                (&addr as *const WINSTATIONREMOTEADDRESS) as *const u8,
                std::mem::size_of::<WINSTATIONREMOTEADDRESS>(),
            );
            write_bytes_checked(p_info, info_length, bytes, p_return_length)
        }
        WINSTATION_IS_SESSION_REMOTEABLE | WINSTATION_LOCKED_STATE => {
            let val: BOOL = FALSE;
            write_bytes_checked(p_info, info_length, &val.to_le_bytes(), p_return_length)
        }
        WINSTATION_USER_TOKEN => {
            let need = std::mem::size_of::<WINSTATIONUSERTOKEN>() as ULONG;
            if !p_return_length.is_null() {
                std::ptr::write_unaligned(p_return_length, need);
            }
            if p_info.is_null() || info_length < need {
                set_last_error(ERROR_INSUFFICIENT_BUFFER);
                return FALSE;
            }
            if sid == 0 {
                set_last_error(ERROR_NO_TOKEN);
                return FALSE;
            }
            let mut proc_tok: HANDLE = std::ptr::null_mut();
            if crate::advapi32::OpenProcessToken(
                crate::kernel32::process::GetCurrentProcess(),
                0x000F_01FF, // TOKEN_ALL_ACCESS
                &mut proc_tok,
            ) == FALSE
            {
                return FALSE;
            }
            let mut dup: HANDLE = std::ptr::null_mut();
            let ok = crate::advapi32::DuplicateTokenEx(
                proc_tok,
                0x0200_0000, // MAXIMUM_ALLOWED
                std::ptr::null_mut(),
                2, // SecurityImpersonation
                1, // TokenPrimary
                &mut dup,
            );
            crate::handles::close(proc_tok);
            if ok == FALSE {
                return FALSE;
            }
            let mut ut = std::ptr::read_unaligned(p_info as *const WINSTATIONUSERTOKEN);
            ut.UserToken = dup;
            std::ptr::write_unaligned(p_info as *mut WINSTATIONUSERTOKEN, ut);
            TRUE
        }
        _ => {
            log::debug!("winsta!WinStationQueryInformationW: unsupported class {info_class}");
            if !p_return_length.is_null() {
                std::ptr::write_unaligned(p_return_length, 0);
            }
            set_last_error(ERROR_NOT_SUPPORTED);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn WinStationQueryInformationA(
    h_server: HANDLE,
    logon_id: ULONG,
    info_class: u32,
    p_info: LPVOID,
    info_length: ULONG,
    p_return_length: *mut ULONG,
) -> BOOL {
    if let Err(e) = validate_server(h_server) {
        if !p_return_length.is_null() {
            std::ptr::write_unaligned(p_return_length, 0);
        }
        set_last_error(e);
        return FALSE;
    }
    let (sid, winstation, state) = match resolve_logon_id(logon_id) {
        Ok(v) => v,
        Err(e) => {
            if !p_return_length.is_null() {
                std::ptr::write_unaligned(p_return_length, 0);
            }
            set_last_error(e);
            return FALSE;
        }
    };

    match info_class {
        WINSTATION_INFORMATION => {
            let boot_ft = winsta_state().lock().unwrap_or_else(|e| e.into_inner()).boot_filetime as i64;
            let now_ft = now_filetime() as i64;
            let domain = current_computer_name();
            let user = if sid == 0 { String::new() } else { current_user_name() };
            let info = WINSTATIONINFORMATIONA {
                ConnectState: state,
                WinStationName: copy_ansi_fixed(&winstation),
                _pad0: [0; 3],
                LogonId: sid,
                _pad1: [0; 4],
                ConnectTime: boot_ft,
                DisconnectTime: 0,
                LastInputTime: now_ft,
                LogonTime: boot_ft,
                Status: [0u8; 1016],
                Domain: copy_ansi_fixed(&domain),
                UserName: copy_ansi_fixed(&user),
                _pad2: [0; 1],
                CurrentTime: now_ft,
            };
            let bytes = std::slice::from_raw_parts(
                (&info as *const WINSTATIONINFORMATIONA) as *const u8,
                std::mem::size_of::<WINSTATIONINFORMATIONA>(),
            );
            write_bytes_checked(p_info, info_length, bytes, p_return_length)
        }
        WINSTATION_WIN_STATION_NAME => {
            let fixed = copy_ansi_fixed::<{ WINSTATIONNAME_LENGTH + 1 }>(&winstation);
            write_bytes_checked(p_info, info_length, &fixed, p_return_length)
        }
        _ => WinStationQueryInformationW(h_server, logon_id, info_class, p_info, info_length, p_return_length),
    }
}

pub unsafe extern "win64" fn WinStationGetProcessSid(
    h_server: HANDLE,
    process_id: ULONG,
    _process_start_time: u64,
    p_process_user_sid: LPVOID,
    p_sid_size: *mut ULONG,
) -> BOOL {
    if p_sid_size.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    let cur_pid = crate::kernel32::process::GetCurrentProcessId();
    if process_id == 0 || process_id != cur_pid {
        set_last_error(ERROR_NOT_FOUND);
        return FALSE;
    }
    let Some(sid) = current_user_sid_bytes() else {
        set_last_error(ERROR_NO_TOKEN);
        return FALSE;
    };
    let cap = std::ptr::read_unaligned(p_sid_size);
    std::ptr::write_unaligned(p_sid_size, sid.len() as ULONG);
    if p_process_user_sid.is_null() || (cap as usize) < sid.len() {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(sid.as_ptr(), p_process_user_sid as *mut u8, sid.len());
    TRUE
}

pub unsafe extern "win64" fn WinStationGetAllProcesses(
    h_server: HANDLE,
    level: ULONG,
    p_process_count: *mut ULONG,
    pp_info: *mut *mut TS_ALL_PROCESSES_INFO,
) -> BOOL {
    if p_process_count.is_null() || pp_info.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(p_process_count, 0);
    std::ptr::write_unaligned(pp_info, std::ptr::null_mut());

    if level != 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }

    let pid = crate::kernel32::process::GetCurrentProcessId();
    let sid_id = current_session_id();
    let proc_name = to_wide(&current_process_basename());
    let sid_bytes = current_user_sid_bytes().unwrap_or_default();

    let hdr_size = std::mem::size_of::<TS_ALL_PROCESSES_INFO>();
    let proc_off = (hdr_size + 7) & !7;
    let proc_size = std::mem::size_of::<TS_SYS_PROCESS_INFORMATION>();
    let name_off = (proc_off + proc_size + 7) & !7;
    let name_bytes = (proc_name.len() + 1) * 2;
    let sid_off = (name_off + name_bytes + 7) & !7;
    let total = sid_off + sid_bytes.len().max(1);

    let base = crate::heap::alloc(total, true) as *mut u8;
    if base.is_null() {
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    }

    let name_ptr = base.add(name_off) as *mut u16;
    if !proc_name.is_empty() {
        std::ptr::copy_nonoverlapping(
            proc_name.as_ptr() as *const u8,
            name_ptr as *mut u8,
            proc_name.len() * 2,
        );
    }
    std::ptr::write_unaligned(name_ptr.add(proc_name.len()), 0);

    let sid_ptr = if sid_bytes.is_empty() {
        std::ptr::null_mut()
    } else {
        let p = base.add(sid_off);
        std::ptr::copy_nonoverlapping(sid_bytes.as_ptr(), p, sid_bytes.len());
        p
    };

    let proc_ptr = base.add(proc_off) as *mut TS_SYS_PROCESS_INFORMATION;
    let boot_ft = winsta_state().lock().unwrap_or_else(|e| e.into_inner()).boot_filetime as i64;
    let mut sys_proc: TS_SYS_PROCESS_INFORMATION = std::mem::zeroed();
    sys_proc.NumberOfThreads = 1;
    sys_proc.CreateTime = boot_ft;
    sys_proc.ImageName = UNICODE_STRING_WINSTA {
        Length: (proc_name.len() * 2) as WORD,
        MaximumLength: ((proc_name.len() + 1) * 2) as WORD,
        Buffer: name_ptr,
    };
    sys_proc.BasePriority = 8;
    sys_proc.UniqueProcessId = pid;
    sys_proc.SessionId = sid_id;
    std::ptr::write_unaligned(proc_ptr, sys_proc);

    let all_info = TS_ALL_PROCESSES_INFO {
        pTsProcessInfo: proc_ptr,
        SizeOfSid: sid_bytes.len() as DWORD,
        pSid: sid_ptr,
    };
    std::ptr::write_unaligned(base as *mut TS_ALL_PROCESSES_INFO, all_info);

    winsta_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .gap_allocs
        .insert(base as usize);

    std::ptr::write_unaligned(p_process_count, 1);
    std::ptr::write_unaligned(pp_info, base as *mut TS_ALL_PROCESSES_INFO);
    TRUE
}

/// Enumerates synthetic guest-local processes (`winsta.h` / System Informer `phnt`).
/// Returns a `WinStationFreeMemory`-owned `TS_SYS_PROCESS_INFORMATION` list describing
/// only the current guest process (no host process or remote session enumeration).
pub unsafe extern "win64" fn WinStationEnumerateProcesses(
    h_server: HANDLE,
    pp_processes: *mut LPVOID,
) -> BOOL {
    if pp_processes.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(pp_processes, std::ptr::null_mut());
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }

    let pid = crate::kernel32::process::GetCurrentProcessId();
    let sid_id = current_session_id();
    let proc_name = to_wide(&current_process_basename());
    let proc_size = std::mem::size_of::<TS_SYS_PROCESS_INFORMATION>();
    let name_off = (proc_size + 7) & !7;
    let name_bytes = (proc_name.len() + 1) * 2;
    let total = name_off + name_bytes;

    let base = crate::heap::alloc(total, true) as *mut u8;
    if base.is_null() {
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    }

    let name_ptr = base.add(name_off) as *mut u16;
    if !proc_name.is_empty() {
        std::ptr::copy_nonoverlapping(
            proc_name.as_ptr() as *const u8,
            name_ptr as *mut u8,
            proc_name.len() * 2,
        );
    }
    std::ptr::write_unaligned(name_ptr.add(proc_name.len()), 0);

    let boot_ft = winsta_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .boot_filetime as i64;
    let mut sys_proc: TS_SYS_PROCESS_INFORMATION = std::mem::zeroed();
    sys_proc.NextEntryOffset = 0;
    sys_proc.NumberOfThreads = 1;
    sys_proc.CreateTime = boot_ft;
    sys_proc.ImageName = UNICODE_STRING_WINSTA {
        Length: (proc_name.len() * 2) as WORD,
        MaximumLength: ((proc_name.len() + 1) * 2) as WORD,
        Buffer: name_ptr,
    };
    sys_proc.BasePriority = 8;
    sys_proc.UniqueProcessId = pid;
    sys_proc.SessionId = sid_id;
    std::ptr::write_unaligned(base as *mut TS_SYS_PROCESS_INFORMATION, sys_proc);

    std::ptr::write_unaligned(pp_processes, base as LPVOID);
    TRUE
}

/// Populates synthetic guest-local Terminal Services counters (`[MS-TSTS]` / `phnt` `winsta.h`).
/// Reflects the guest-local session model (`Services` session 0 + active `Console` session);
/// never queries host sessions or remote servers.
pub unsafe extern "win64" fn WinStationGetTermSrvCountersValue(
    h_server: HANDLE,
    count: ULONG,
    p_counters: *mut TS_COUNTER,
) -> BOOL {
    if count > 0 && p_counters.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    if count == 0 {
        return TRUE;
    }
    let byte_len = match (count as usize).checked_mul(std::mem::size_of::<TS_COUNTER>()) {
        Some(n) => n,
        None => {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    };
    if !crate::user32::guest::valid(p_counters as usize, byte_len, true) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let console_id = current_session_id();
    let has_services = console_id != 0;
    let boot_ft = winsta_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .boot_filetime as i64;

    for i in 0..count as usize {
        let slot = p_counters.add(i);
        let mut entry = std::ptr::read_unaligned(slot);
        let mapped = match entry.CounterHead.CounterID {
            TERMSRV_TOTAL_SESSIONS => Some(if has_services { 2 } else { 1 }),
            TERMSRV_DISC_SESSIONS => Some(if has_services { 1 } else { 0 }),
            TERMSRV_RECON_SESSIONS => Some(0),
            TERMSRV_CURRENT_ACTIVE_SESSIONS => Some(1),
            TERMSRV_CURRENT_DISC_SESSIONS => Some(if has_services { 1 } else { 0 }),
            TERMSRV_PENDING_SESSIONS => Some(0),
            TERMSRV_SUCC_TOTAL_LOGONS => Some(if has_services { 2 } else { 1 }),
            TERMSRV_SUCC_LOCAL_LOGONS => Some(1),
            TERMSRV_SUCC_REMOTE_LOGONS => Some(0),
            TERMSRV_SUCC_SESSION0_LOGONS => Some(1),
            TERMSRV_CURRENT_TERMINATING_SESSIONS => Some(0),
            TERMSRV_CURRENT_LOGGEDON_SESSIONS => Some(1),
            _ => None,
        };
        entry.CounterHead._pad = [0; 3];
        entry._pad = [0; 4];
        match mapped {
            Some(val) => {
                entry.CounterHead.Result = 1;
                entry.Value = val;
                entry.StartTime = boot_ft;
            }
            None => {
                entry.CounterHead.Result = 0;
                entry.Value = 0;
                entry.StartTime = 0;
            }
        }
        std::ptr::write_unaligned(slot, entry);
    }
    TRUE
}

pub unsafe extern "win64" fn WinStationRegisterConsoleNotification(
    h_server: HANDLE,
    hwnd: HWND,
    flags: ULONG,
) -> BOOL {
    if hwnd.is_null() {
        set_last_error(ERROR_INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    let mut st = winsta_state().lock().unwrap_or_else(|e| e.into_inner());
    st.notifications.insert((h_server as usize, hwnd as usize), flags);
    TRUE
}

pub unsafe extern "win64" fn WinStationUnRegisterConsoleNotification(
    h_server: HANDLE,
    hwnd: HWND,
) -> BOOL {
    if hwnd.is_null() {
        set_last_error(ERROR_INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    let mut st = winsta_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.notifications.remove(&(h_server as usize, hwnd as usize)).is_some() {
        TRUE
    } else {
        set_last_error(ERROR_NOT_FOUND);
        FALSE
    }
}

pub unsafe extern "win64" fn WinStationVirtualOpen(
    h_server: HANDLE,
    _session_id: ULONG,
    _virtual_name: LPSTR,
) -> HANDLE {
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return std::ptr::null_mut();
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn WinStationServerPing(h_server: HANDLE) -> BOOL {
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn WinStationIsHelpAssistantSession(
    h_server: HANDLE,
    logon_id: ULONG,
) -> BOOL {
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    if let Err(e) = resolve_logon_id(logon_id) {
        set_last_error(e);
        return FALSE;
    }
    set_last_error(ERROR_SUCCESS);
    FALSE
}

pub unsafe extern "win64" fn WinStationSetInformationA(
    h_server: HANDLE,
    _logon_id: ULONG,
    _info_class: u32,
    _p_info: LPVOID,
    _info_length: ULONG,
) -> BOOL {
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WinStationSetInformationW(
    h_server: HANDLE,
    _logon_id: ULONG,
    _info_class: u32,
    _p_info: LPVOID,
    _info_length: ULONG,
) -> BOOL {
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WinStationConnectA(
    h_server: HANDLE,
    _logon_id: ULONG,
    _target_logon_id: ULONG,
    _password: LPSTR,
    _wait: BOOL,
) -> BOOL {
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WinStationConnectW(
    h_server: HANDLE,
    _logon_id: ULONG,
    _target_logon_id: ULONG,
    _password: LPWSTR,
    _wait: BOOL,
) -> BOOL {
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WinStationDisconnect(
    h_server: HANDLE,
    _logon_id: ULONG,
    _wait: BOOL,
) -> BOOL {
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WinStationReset(
    h_server: HANDLE,
    _logon_id: ULONG,
    _wait: BOOL,
) -> BOOL {
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WinStationSendMessageA(
    h_server: HANDLE,
    _logon_id: ULONG,
    _title: LPSTR,
    _title_len: ULONG,
    _message: LPSTR,
    _message_len: ULONG,
    _style: ULONG,
    _timeout: ULONG,
    _p_response: *mut ULONG,
    _do_not_wait: BOOL,
) -> BOOL {
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WinStationSendMessageW(
    h_server: HANDLE,
    _logon_id: ULONG,
    _title: LPWSTR,
    _title_len: ULONG,
    _message: LPWSTR,
    _message_len: ULONG,
    _style: ULONG,
    _timeout: ULONG,
    _p_response: *mut ULONG,
    _do_not_wait: BOOL,
) -> BOOL {
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WinStationShutdownSystem(
    h_server: HANDLE,
    _shutdown_flag: ULONG,
) -> BOOL {
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    set_last_error(ERROR_ACCESS_DENIED);
    FALSE
}

pub unsafe extern "win64" fn WinStationTerminateProcess(
    h_server: HANDLE,
    _process_id: ULONG,
    _exit_code: ULONG,
) -> BOOL {
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    set_last_error(ERROR_ACCESS_DENIED);
    FALSE
}

pub unsafe extern "win64" fn WinStationWaitSystemEvent(
    h_server: HANDLE,
    _event_mask: ULONG,
    p_event_flags: *mut ULONG,
) -> BOOL {
    if !p_event_flags.is_null() {
        std::ptr::write_unaligned(p_event_flags, 0);
    }
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::teb::last_error as get_last_error;

    #[test]
    fn exports_present_in_winsta_table() {
        for sym in [
            "WinStationOpenServerA",
            "WinStationOpenServerW",
            "WinStationCloseServer",
            "WinStationQueryInformationA",
            "WinStationQueryInformationW",
            "WinStationEnumerateA",
            "WinStationEnumerateW",
            "WinStationFreeMemory",
            "WinStationGetProcessSid",
            "WinStationGetAllProcesses",
            "WinStationFreeGAPMemory",
            "WinStationRegisterConsoleNotification",
            "WinStationUnRegisterConsoleNotification",
            "WinStationNameFromLogonIdA",
            "WinStationNameFromLogonIdW",
            "LogonIdFromWinStationNameA",
            "LogonIdFromWinStationNameW",
        ] {
            assert!(crate::lookup("winsta.dll", sym).is_some(), "missing winsta.dll!{sym}");
        }
    }

    #[test]
    fn open_close_local_and_remote_servers() {
        unsafe {
            let local_name = to_wide_z("localhost");
            let h_local = WinStationOpenServerW(local_name.as_ptr() as LPWSTR);
            assert!(!h_local.is_null());
            assert_eq!(WinStationServerPing(h_local), TRUE);
            assert_eq!(WinStationCloseServer(h_local), TRUE);
            assert_eq!(WinStationCloseServer(h_local), FALSE);
            assert_eq!(get_last_error(), ERROR_INVALID_HANDLE);

            let remote = b"remote-host-unavailable.invalid\0";
            let h_remote = WinStationOpenServerA(remote.as_ptr() as LPSTR);
            assert!(!h_remote.is_null());
            assert_eq!(WinStationServerPing(h_remote), FALSE);
            assert_eq!(get_last_error(), RPC_S_SERVER_UNAVAILABLE);
            assert_eq!(WinStationCloseServer(h_remote), TRUE);
        }
    }

    #[test]
    fn enumerate_sessions_wide_and_ansi() {
        unsafe {
            let mut list_w: *mut SESSIONIDW = std::ptr::null_mut();
            let mut count_w = 0u32;
            assert_eq!(WinStationEnumerateW(SERVERNAME_CURRENT, &mut list_w, &mut count_w), TRUE);
            assert!(count_w >= 1);
            assert!(!list_w.is_null());
            let mut found_console = false;
            for i in 0..count_w as usize {
                let item = std::ptr::read_unaligned(list_w.add(i));
                let name = from_wide(item.WinStationName.as_ptr());
                if name == "Console" {
                    assert_eq!(item.State, STATE_ACTIVE);
                    found_console = true;
                }
            }
            assert!(found_console);
            assert_eq!(WinStationFreeMemory(list_w as LPVOID), TRUE);

            let mut list_a: *mut SESSIONIDA = std::ptr::null_mut();
            let mut count_a = 0u32;
            assert_eq!(WinStationEnumerateA(SERVERNAME_CURRENT, &mut list_a, &mut count_a), TRUE);
            assert_eq!(count_a, count_w);
            assert_eq!(WinStationFreeMemory(list_a as LPVOID), TRUE);
        }
    }

    #[test]
    fn name_and_logon_id_roundtrip() {
        unsafe {
            let mut name_w = [0u16; WINSTATIONNAME_LENGTH + 1];
            assert_eq!(
                WinStationNameFromLogonIdW(SERVERNAME_CURRENT, LOGONID_CURRENT, name_w.as_mut_ptr()),
                TRUE
            );
            assert_eq!(from_wide(name_w.as_ptr()), "Console");

            let mut lid = 999u32;
            assert_eq!(LogonIdFromWinStationNameW(SERVERNAME_CURRENT, name_w.as_ptr(), &mut lid), TRUE);
            assert_eq!(lid, current_session_id());

            let mut name_a = [0u8; WINSTATIONNAME_LENGTH + 1];
            assert_eq!(WinStationNameFromLogonIdA(SERVERNAME_CURRENT, 0, name_a.as_mut_ptr()), TRUE);
            let s0 = from_ansi(name_a.as_ptr());
            assert!(s0 == "Services" || s0 == "Console");

            assert_eq!(
                WinStationNameFromLogonIdW(SERVERNAME_CURRENT, 12345, name_w.as_mut_ptr()),
                FALSE
            );
            assert_eq!(get_last_error(), ERROR_CTX_WINSTATION_NOT_FOUND);
        }
    }

    #[test]
    fn query_information_w_and_a() {
        unsafe {
            let mut info_w: WINSTATIONINFORMATIONW = std::mem::zeroed();
            let mut ret_len = 0u32;
            assert_eq!(
                WinStationQueryInformationW(
                    SERVERNAME_CURRENT,
                    LOGONID_CURRENT,
                    WINSTATION_INFORMATION,
                    &mut info_w as *mut _ as LPVOID,
                    std::mem::size_of::<WINSTATIONINFORMATIONW>() as ULONG,
                    &mut ret_len,
                ),
                TRUE
            );
            assert_eq!(ret_len as usize, std::mem::size_of::<WINSTATIONINFORMATIONW>());
            assert_eq!(info_w.ConnectState, STATE_ACTIVE);
            assert_eq!(info_w.LogonId, current_session_id());
            assert_eq!(from_wide(info_w.WinStationName.as_ptr()), "Console");

            // Buffer too small reports required size
            let mut small = [0u8; 8];
            let mut need = 0u32;
            assert_eq!(
                WinStationQueryInformationW(
                    SERVERNAME_CURRENT,
                    LOGONID_CURRENT,
                    WINSTATION_INFORMATION,
                    small.as_mut_ptr() as LPVOID,
                    8,
                    &mut need,
                ),
                FALSE
            );
            assert_eq!(get_last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(need as usize, std::mem::size_of::<WINSTATIONINFORMATIONW>());

            // ANSI variant
            let mut info_a: WINSTATIONINFORMATIONA = std::mem::zeroed();
            let mut ret_a = 0u32;
            assert_eq!(
                WinStationQueryInformationA(
                    SERVERNAME_CURRENT,
                    LOGONID_CURRENT,
                    WINSTATION_INFORMATION,
                    &mut info_a as *mut _ as LPVOID,
                    std::mem::size_of::<WINSTATIONINFORMATIONA>() as ULONG,
                    &mut ret_a,
                ),
                TRUE
            );
            assert_eq!(ret_a as usize, std::mem::size_of::<WINSTATIONINFORMATIONA>());
            assert_eq!(from_ansi(info_a.WinStationName.as_ptr()), "Console");

            // IsSessionRemoteable -> FALSE
            let mut remoteable: BOOL = TRUE;
            let mut rlen = 0u32;
            assert_eq!(
                WinStationQueryInformationW(
                    SERVERNAME_CURRENT,
                    LOGONID_CURRENT,
                    WINSTATION_IS_SESSION_REMOTEABLE,
                    &mut remoteable as *mut _ as LPVOID,
                    4,
                    &mut rlen,
                ),
                TRUE
            );
            assert_eq!(remoteable, FALSE);
            assert_eq!(rlen, 4);
        }
    }

    #[test]
    fn process_sid_and_get_all_processes() {
        unsafe {
            let pid = crate::kernel32::process::GetCurrentProcessId();
            let mut sid_len = 0u32;
            assert_eq!(
                WinStationGetProcessSid(SERVERNAME_CURRENT, pid, 0, std::ptr::null_mut(), &mut sid_len),
                FALSE
            );
            assert_eq!(get_last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert!(sid_len >= 8);

            let mut sid_buf = vec![0u8; sid_len as usize];
            assert_eq!(
                WinStationGetProcessSid(
                    SERVERNAME_CURRENT,
                    pid,
                    0,
                    sid_buf.as_mut_ptr() as LPVOID,
                    &mut sid_len,
                ),
                TRUE
            );
            assert_eq!(sid_buf[0], 1); // SID revision 1

            let mut count = 0u32;
            let mut infos: *mut TS_ALL_PROCESSES_INFO = std::ptr::null_mut();
            assert_eq!(WinStationGetAllProcesses(SERVERNAME_CURRENT, 0, &mut count, &mut infos), TRUE);
            assert_eq!(count, 1);
            assert!(!infos.is_null());
            let entry = std::ptr::read_unaligned(infos);
            assert!(!entry.pTsProcessInfo.is_null());
            let pinfo = std::ptr::read_unaligned(entry.pTsProcessInfo);
            assert_eq!(pinfo.UniqueProcessId, pid);
            assert!(entry.SizeOfSid >= 8);
            assert_eq!(WinStationFreeGAPMemory(0, infos, count), TRUE);
        }
    }

    #[test]
    fn console_notifications_register_and_unregister() {
        unsafe {
            let hwnd = 0x1234_5678usize as HWND;
            assert_eq!(WinStationRegisterConsoleNotification(SERVERNAME_CURRENT, std::ptr::null_mut(), 0), FALSE);
            assert_eq!(get_last_error(), ERROR_INVALID_WINDOW_HANDLE);

            assert_eq!(WinStationRegisterConsoleNotification(SERVERNAME_CURRENT, hwnd, 1), TRUE);
            assert_eq!(WinStationUnRegisterConsoleNotification(SERVERNAME_CURRENT, hwnd), TRUE);
            assert_eq!(WinStationUnRegisterConsoleNotification(SERVERNAME_CURRENT, hwnd), FALSE);
            assert_eq!(get_last_error(), ERROR_NOT_FOUND);
        }
    }

    #[test]
    fn query_information_zeroes_explicit_padding_bytes() {
        unsafe {
            let mut raw_w = [0xAAu8; std::mem::size_of::<WINSTATIONINFORMATIONW>()];
            let mut ret_w = 0u32;
            assert_eq!(
                WinStationQueryInformationW(
                    SERVERNAME_CURRENT,
                    LOGONID_CURRENT,
                    WINSTATION_INFORMATION,
                    raw_w.as_mut_ptr() as LPVOID,
                    raw_w.len() as ULONG,
                    &mut ret_w,
                ),
                TRUE
            );
            assert_eq!(ret_w as usize, raw_w.len());
            assert_eq!(&raw_w[70..72], &[0u8; 2]);
            assert_eq!(&raw_w[76..80], &[0u8; 4]);
            assert_eq!(&raw_w[1206..1208], &[0u8; 2]);

            let mut raw_a = [0xAAu8; std::mem::size_of::<WINSTATIONINFORMATIONA>()];
            let mut ret_a = 0u32;
            assert_eq!(
                WinStationQueryInformationA(
                    SERVERNAME_CURRENT,
                    LOGONID_CURRENT,
                    WINSTATION_INFORMATION,
                    raw_a.as_mut_ptr() as LPVOID,
                    raw_a.len() as ULONG,
                    &mut ret_a,
                ),
                TRUE
            );
            assert_eq!(ret_a as usize, raw_a.len());
            assert_eq!(&raw_a[37..40], &[0u8; 3]);
            assert_eq!(&raw_a[44..48], &[0u8; 4]);
            assert_eq!(&raw_a[1135..1136], &[0u8; 1]);
        }
    }

    #[test]
    fn enumerate_processes_and_termsrv_counters_work_and_blocked_stay_stubs() {
        for (name, expected) in [
            (
                "WinStationEnumerateProcesses",
                WinStationEnumerateProcesses as *const (),
            ),
            (
                "WinStationGetTermSrvCountersValue",
                WinStationGetTermSrvCountersValue as *const (),
            ),
        ] {
            let ptr = crate::lookup("winsta.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }

        for blocked in [
            "RemoteAssistancePrepareSystemRestore",
            "WinStationQueryLogonCredentialsW",
        ] {
            let stub = crate::lookup("winsta.dll", blocked).expect(blocked);
            assert!(crate::is_wine_stub(stub), "{blocked} must remain wine stub");
        }

        unsafe {
            // Invalid args and invalid server handle
            assert_eq!(WinStationEnumerateProcesses(SERVERNAME_CURRENT, std::ptr::null_mut()), FALSE);
            let mut proc_buf: LPVOID = 0x1234usize as LPVOID;
            assert_eq!(
                WinStationEnumerateProcesses(0xdead_beefusize as HANDLE, &mut proc_buf),
                FALSE
            );
            assert!(proc_buf.is_null());

            // Unaligned output pointer for WinStationEnumerateProcesses
            let mut raw_ptr = [0x55u8; 16];
            let unaligned_out = raw_ptr.as_mut_ptr().add(1).cast::<LPVOID>();
            assert_eq!(WinStationEnumerateProcesses(SERVERNAME_CURRENT, unaligned_out), TRUE);
            let p = unaligned_out.read_unaligned();
            assert!(!p.is_null());
            let info = std::ptr::read_unaligned(p as *const TS_SYS_PROCESS_INFORMATION);
            assert_eq!(info.NextEntryOffset, 0);
            assert_eq!(info.UniqueProcessId, crate::kernel32::process::GetCurrentProcessId());
            assert_eq!(info.SessionId, current_session_id());
            assert!(!info.ImageName.Buffer.is_null());
            assert!(info.ImageName.Length > 0);
            assert_eq!(WinStationFreeMemory(p), TRUE);

            // WinStationGetTermSrvCountersValue with unaligned buffer
            assert_eq!(
                WinStationGetTermSrvCountersValue(SERVERNAME_CURRENT, 1, std::ptr::null_mut()),
                FALSE
            );
            assert_eq!(
                WinStationGetTermSrvCountersValue(SERVERNAME_CURRENT, 0, std::ptr::null_mut()),
                TRUE
            );
            let mut raw_cnt = [0x77u8; 3 * std::mem::size_of::<TS_COUNTER>() + 4];
            let cptr = raw_cnt.as_mut_ptr().add(1).cast::<TS_COUNTER>();
            for (idx, id) in [
                TERMSRV_TOTAL_SESSIONS,
                TERMSRV_CURRENT_ACTIVE_SESSIONS,
                999, // unknown counter ID -> Result = 0
            ]
            .into_iter()
            .enumerate()
            {
                let mut c = std::mem::zeroed::<TS_COUNTER>();
                c.CounterHead.CounterID = id;
                std::ptr::write_unaligned(cptr.add(idx), c);
            }
            assert_eq!(WinStationGetTermSrvCountersValue(SERVERNAME_CURRENT, 3, cptr), TRUE);
            let c0 = std::ptr::read_unaligned(cptr.add(0));
            let c1 = std::ptr::read_unaligned(cptr.add(1));
            let c2 = std::ptr::read_unaligned(cptr.add(2));
            assert_eq!(c0.CounterHead.Result, 1);
            assert!(c0.Value >= 1);
            assert!(c0.StartTime > 0);
            assert_eq!(c1.CounterHead.Result, 1);
            assert_eq!(c1.Value, 1);
            assert_eq!(c2.CounterHead.Result, 0);
            assert_eq!(c2.Value, 0);
        }
    }

    #[test]
    fn new_station_and_licensing_exports_registered() {
        for (name, expected) in [
            ("ServerLicensingOpenA", ServerLicensingOpenA as *const ()),
            ("ServerLicensingOpenW", ServerLicensingOpenW as *const ()),
            ("ServerLicensingClose", ServerLicensingClose as *const ()),
            (
                "ServerLicensingGetAvailablePolicyIds",
                ServerLicensingGetAvailablePolicyIds as *const (),
            ),
            ("ServerLicensingGetPolicy", ServerLicensingGetPolicy as *const ()),
            ("ServerLicensingSetPolicy", ServerLicensingSetPolicy as *const ()),
            (
                "ServerLicensingDeactivateCurrentPolicy",
                ServerLicensingDeactivateCurrentPolicy as *const (),
            ),
            (
                "ServerLicensingGetPolicyInformationA",
                ServerLicensingGetPolicyInformationA as *const (),
            ),
            (
                "ServerLicensingGetPolicyInformationW",
                ServerLicensingGetPolicyInformationW as *const (),
            ),
            (
                "ServerLicensingFreePolicyInformation",
                ServerLicensingFreePolicyInformation as *const (),
            ),
            ("WinStationRenameA", WinStationRenameA as *const ()),
            ("WinStationRenameW", WinStationRenameW as *const ()),
            ("WinStationCheckLoopBack", WinStationCheckLoopBack as *const ()),
            (
                "WinStationQueryUpdateRequired",
                WinStationQueryUpdateRequired as *const (),
            ),
            (
                "WinStationBroadcastSystemMessage",
                WinStationBroadcastSystemMessage as *const (),
            ),
            (
                "WinStationSendWindowMessage",
                WinStationSendWindowMessage as *const (),
            ),
            ("WinStationShadow", WinStationShadow as *const ()),
            ("WinStationShadowStop", WinStationShadowStop as *const ()),
            ("_WinStationShadowTarget", _WinStationShadowTarget as *const ()),
        ] {
            let ptr = crate::lookup("winsta.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }
    }

    #[test]
    fn server_licensing_full_lifecycle() {
        unsafe {
            // Remote server and non-pointer reserved value fail honestly.
            let remote_a = b"remote-lic.invalid\0";
            assert!(ServerLicensingOpenA(remote_a.as_ptr()).is_null());
            assert_eq!(get_last_error(), RPC_S_SERVER_UNAVAILABLE);

            let remote_w = to_wide_z("remote-lic.invalid");
            assert!(ServerLicensingOpenW(remote_w.as_ptr()).is_null());
            assert_eq!(get_last_error(), RPC_S_SERVER_UNAVAILABLE);
            assert!(ServerLicensingOpenW(1usize as LPCWSTR).is_null());
            assert_eq!(get_last_error(), RPC_S_SERVER_UNAVAILABLE);

            // Open local contexts (A & W).
            let h_a = ServerLicensingOpenA(b"localhost\0".as_ptr());
            assert!(!h_a.is_null());
            let h_w = ServerLicensingOpenW(std::ptr::null());
            assert!(!h_w.is_null());

            // Enumerate available policy IDs with unaligned out pointers.
            let mut raw_ids = [0u8; 16];
            let mut raw_cnt = [0u8; 8];
            let pp_ids = raw_ids.as_mut_ptr().add(1).cast::<*mut ULONG>();
            let p_cnt = raw_cnt.as_mut_ptr().add(1).cast::<ULONG>();
            assert_eq!(ServerLicensingGetAvailablePolicyIds(h_w, pp_ids, p_cnt), TRUE);
            let ids_ptr = pp_ids.read_unaligned();
            let count = p_cnt.read_unaligned();
            assert!(!ids_ptr.is_null());
            assert_eq!(count, 3);
            let ids: Vec<ULONG> = (0..count as usize)
                .map(|i| std::ptr::read_unaligned(ids_ptr.add(i)))
                .collect();
            assert!(ids.contains(&licensing::POLICY_ID_PER_DEVICE));
            assert!(ids.contains(&licensing::POLICY_ID_PER_USER));
            assert!(ids.contains(&licensing::POLICY_ID_NOT_CONFIGURED));
            assert!(crate::kernel32::memory::LocalFree(ids_ptr as HANDLE).is_null());

            // Set / Get / Deactivate policy.
            let mut status_raw = [0u8; 8];
            let p_status = status_raw.as_mut_ptr().add(1).cast::<ULONG>();
            assert_eq!(
                ServerLicensingSetPolicy(h_w, licensing::POLICY_ID_PER_USER, p_status),
                ERROR_SUCCESS
            );
            assert_eq!(p_status.read_unaligned(), ERROR_SUCCESS);

            let mut cur_policy = 0u32;
            assert_eq!(ServerLicensingGetPolicy(h_a, &mut cur_policy), TRUE);
            assert_eq!(cur_policy, licensing::POLICY_ID_PER_USER);

            // Unknown policy ID reports ERROR_INVALID_PARAMETER in PolicyValue without changing active policy.
            assert_eq!(ServerLicensingSetPolicy(h_w, 9999, p_status), ERROR_SUCCESS);
            assert_eq!(p_status.read_unaligned(), ERROR_INVALID_PARAMETER);
            assert_eq!(ServerLicensingGetPolicy(h_w, &mut cur_policy), TRUE);
            assert_eq!(cur_policy, licensing::POLICY_ID_PER_USER);

            // Policy information W & A with version clamping (5 -> 1) and free leaving caller slot intact.
            let mut ver_w = 5u32;
            let mut info_w: *mut LCPOLICYINFOGENERICW = std::ptr::null_mut();
            assert_eq!(
                ServerLicensingGetPolicyInformationW(
                    h_w,
                    licensing::POLICY_ID_PER_USER,
                    &mut ver_w,
                    &mut info_w,
                ),
                TRUE
            );
            assert_eq!(ver_w, 1);
            assert!(!info_w.is_null());
            let rec_w = std::ptr::read_unaligned(info_w);
            assert_eq!(rec_w.Version, 1);
            assert_eq!(from_wide(rec_w.Name), "Per User");
            assert!(!from_wide(rec_w.Value).is_empty());
            let saved_w = info_w;
            ServerLicensingFreePolicyInformation(&mut info_w);
            assert_eq!(info_w, saved_w); // caller slot is NOT cleared per phnt contract

            let mut ver_a = 0u32;
            let mut info_a: *mut LCPOLICYINFOGENERICA = std::ptr::null_mut();
            assert_eq!(
                ServerLicensingGetPolicyInformationA(
                    h_a,
                    licensing::POLICY_ID_PER_DEVICE,
                    &mut ver_a,
                    &mut info_a,
                ),
                TRUE
            );
            assert_eq!(ver_a, 1);
            assert!(!info_a.is_null());
            let rec_a = std::ptr::read_unaligned(info_a);
            assert_eq!(rec_a.Version, 1);
            assert_eq!(from_ansi(rec_a.Name), "Per Device");
            ServerLicensingFreePolicyInformation(
                (&mut info_a as *mut *mut LCPOLICYINFOGENERICA).cast(),
            );

            // Unknown policy info fails honestly.
            assert_eq!(
                ServerLicensingGetPolicyInformationW(h_w, 4242, &mut ver_w, &mut info_w),
                FALSE
            );
            assert_eq!(get_last_error(), ERROR_NOT_FOUND);
            assert!(info_w.is_null());

            // Deactivate active policy, then verify second deactivate fails and restore default.
            assert_eq!(ServerLicensingDeactivateCurrentPolicy(h_w), TRUE);
            assert_eq!(ServerLicensingGetPolicy(h_w, &mut cur_policy), TRUE);
            assert_eq!(cur_policy, licensing::POLICY_ID_NONE);
            assert_eq!(ServerLicensingDeactivateCurrentPolicy(h_w), FALSE);
            assert_eq!(get_last_error(), ERROR_NOT_FOUND);

            assert_eq!(
                ServerLicensingSetPolicy(h_w, licensing::POLICY_ID_NOT_CONFIGURED, p_status),
                ERROR_SUCCESS
            );
            assert_eq!(p_status.read_unaligned(), ERROR_SUCCESS);

            // Close and verify closed handle is rejected.
            ServerLicensingClose(h_a);
            ServerLicensingClose(h_w);
            assert_eq!(ServerLicensingGetPolicy(h_w, &mut cur_policy), FALSE);
            assert_eq!(get_last_error(), ERROR_INVALID_HANDLE);
            ServerLicensingClose(std::ptr::null_mut());
            ServerLicensingFreePolicyInformation(std::ptr::null_mut());
        }
    }

    #[test]
    fn rename_loopback_update_and_shadow_lifecycle() {
        unsafe {
            // 1. WinStationRenameW / WinStationRenameA roundtrip + restore
            let custom_w = to_wide_z("GuestStation1");
            assert_eq!(
                WinStationRenameW(SERVERNAME_CURRENT, LOGONID_CURRENT, custom_w.as_ptr()),
                TRUE
            );
            let mut out_w = [0u16; WINSTATIONNAME_LENGTH + 1];
            assert_eq!(
                WinStationNameFromLogonIdW(SERVERNAME_CURRENT, LOGONID_CURRENT, out_w.as_mut_ptr()),
                TRUE
            );
            assert_eq!(from_wide(out_w.as_ptr()), "GuestStation1");
            let mut lid = 999u32;
            assert_eq!(
                LogonIdFromWinStationNameW(SERVERNAME_CURRENT, custom_w.as_ptr(), &mut lid),
                TRUE
            );
            assert_eq!(lid, current_session_id());

            // Duplicate collision with Services (session 0) fails with ERROR_ALREADY_EXISTS.
            if current_session_id() != 0 {
                let dup = to_wide_z("Services");
                assert_eq!(
                    WinStationRenameW(SERVERNAME_CURRENT, LOGONID_CURRENT, dup.as_ptr()),
                    FALSE
                );
                assert_eq!(get_last_error(), ERROR_ALREADY_EXISTS);
            }
            // Empty or null name fails.
            assert_eq!(
                WinStationRenameA(SERVERNAME_CURRENT, LOGONID_CURRENT, b"\0".as_ptr()),
                FALSE
            );
            assert_eq!(get_last_error(), ERROR_INVALID_PARAMETER);
            // Restore via ANSI variant.
            assert_eq!(
                WinStationRenameA(SERVERNAME_CURRENT, LOGONID_CURRENT, b"Console\0".as_ptr()),
                TRUE
            );

            // 2. WinStationCheckLoopBack (unaligned PBOOLEAN)
            let mut lb_raw = [0xAAu8; 4];
            let lb_ptr = lb_raw.as_mut_ptr().add(1);
            assert_eq!(
                WinStationCheckLoopBack(
                    SERVERNAME_CURRENT,
                    LOGONID_CURRENT,
                    current_session_id(),
                    lb_ptr,
                ),
                TRUE
            );
            assert_eq!(*lb_ptr, 1);
            if current_session_id() != 0 {
                assert_eq!(
                    WinStationCheckLoopBack(SERVERNAME_CURRENT, current_session_id(), 0, lb_ptr),
                    TRUE
                );
                assert_eq!(*lb_ptr, 0);
            }
            assert_eq!(
                WinStationCheckLoopBack(SERVERNAME_CURRENT, 9999, 0, lb_ptr),
                FALSE
            );
            assert_eq!(get_last_error(), ERROR_CTX_WINSTATION_NOT_FOUND);

            // 3. WinStationQueryUpdateRequired (unaligned PBOOLEAN)
            let mut upd_raw = [0xBBu8; 4];
            let upd_ptr = upd_raw.as_mut_ptr().add(1);
            assert_eq!(WinStationQueryUpdateRequired(SERVERNAME_CURRENT, upd_ptr), TRUE);
            assert_eq!(*upd_ptr, 0);
            assert_eq!(
                WinStationQueryUpdateRequired(SERVERNAME_CURRENT, std::ptr::null_mut()),
                FALSE
            );
            assert_eq!(get_last_error(), ERROR_INVALID_PARAMETER);

            // 4. Shadow start / query WINSTATION_SHADOW_INFO / stop + _WinStationShadowTarget
            if current_session_id() != 0 {
                // Self-shadow fails with ERROR_CTX_SHADOW_INVALID.
                assert_eq!(
                    WinStationShadow(
                        SERVERNAME_CURRENT,
                        std::ptr::null(),
                        LOGONID_CURRENT,
                        0x6A,
                        station_ops::KBDCTRL,
                    ),
                    FALSE
                );
                assert_eq!(get_last_error(), station_ops::ERROR_CTX_SHADOW_INVALID);

                // Invalid modifiers fail.
                assert_eq!(
                    WinStationShadow(SERVERNAME_CURRENT, std::ptr::null(), 0, 0x6A, 0x0080),
                    FALSE
                );
                assert_eq!(get_last_error(), ERROR_INVALID_PARAMETER);

                // Start shadow of session 0 from console session.
                assert_eq!(
                    WinStationShadow(
                        SERVERNAME_CURRENT,
                        std::ptr::null(),
                        0,
                        0x6A,
                        station_ops::KBDCTRL,
                    ),
                    TRUE
                );
                let mut sh_console: WINSTATIONSHADOW = std::mem::zeroed();
                let mut ret_len = 0u32;
                assert_eq!(
                    WinStationQueryInformationW(
                        SERVERNAME_CURRENT,
                        LOGONID_CURRENT,
                        WINSTATION_SHADOW_INFO,
                        &mut sh_console as *mut _ as LPVOID,
                        std::mem::size_of::<WINSTATIONSHADOW>() as ULONG,
                        &mut ret_len,
                    ),
                    TRUE
                );
                assert_eq!(ret_len, 16);
                assert_eq!(sh_console.ShadowState, station_ops::STATE_SHADOWING);
                assert_eq!(sh_console.SessionId, 0);

                let mut sh_target: WINSTATIONSHADOW = std::mem::zeroed();
                assert_eq!(
                    WinStationQueryInformationW(
                        SERVERNAME_CURRENT,
                        0,
                        WINSTATION_SHADOW_INFO,
                        &mut sh_target as *mut _ as LPVOID,
                        std::mem::size_of::<WINSTATIONSHADOW>() as ULONG,
                        &mut ret_len,
                    ),
                    TRUE
                );
                assert_eq!(sh_target.ShadowState, station_ops::STATE_SHADOWED);
                assert_eq!(sh_target.SessionId, current_session_id());

                // Stop shadow and verify state resets + second stop fails.
                assert_eq!(WinStationShadowStop(SERVERNAME_CURRENT, LOGONID_CURRENT, 1), TRUE);
                assert_eq!(WinStationShadowStop(SERVERNAME_CURRENT, LOGONID_CURRENT, 1), FALSE);
                assert_eq!(get_last_error(), station_ops::ERROR_CTX_SHADOW_NOT_RUNNING);
            }

            // _WinStationShadowTarget with exact 0x28E8 config and 0x80 address buffers.
            let cfg = vec![0u8; station_ops::WINSTATIONCONFIG2W_LENGTH];
            let addr = [0u8; station_ops::STACK_ADDRESS_LENGTH];
            let client = to_wide_z("SHADOWCLIENT");
            assert_eq!(
                _WinStationShadowTarget(
                    SERVERNAME_CURRENT,
                    LOGONID_CURRENT,
                    std::ptr::null(),
                    addr.as_ptr(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                ),
                0xC000_000Du32 as i32
            );
            assert_eq!(
                _WinStationShadowTarget(
                    SERVERNAME_CURRENT,
                    LOGONID_CURRENT,
                    cfg.as_ptr(),
                    addr.as_ptr(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    client.as_ptr(),
                    client.len() as ULONG,
                ),
                0
            );
            assert_eq!(WinStationShadowStop(SERVERNAME_CURRENT, LOGONID_CURRENT, 0), TRUE);
        }
    }

    #[test]
    fn broadcast_and_send_window_message_validation() {
        unsafe {
            // BroadcastSystemMessage to session 0 (non-interactive) and local console (unaligned response).
            let mut resp_raw = [0u8; 8];
            let resp_ptr = resp_raw.as_mut_ptr().add(1).cast::<LONG>();
            let mut recips_raw = [0u8; 8];
            let recips_ptr = recips_raw.as_mut_ptr().add(1).cast::<ULONG>();
            recips_ptr.write_unaligned(0x8); // BSM_APPLICATIONS
            assert_eq!(
                WinStationBroadcastSystemMessage(
                    SERVERNAME_CURRENT,
                    0,
                    0,
                    100,
                    0,
                    recips_ptr,
                    26, // WM_SETTINGCHANGE
                    0,
                    0,
                    resp_ptr,
                ),
                TRUE
            );
            assert_eq!(resp_ptr.read_unaligned(), 1);

            // Unknown session fails honestly.
            assert_eq!(
                WinStationBroadcastSystemMessage(
                    SERVERNAME_CURRENT,
                    0,
                    9999,
                    100,
                    0,
                    recips_ptr,
                    26,
                    0,
                    0,
                    resp_ptr,
                ),
                FALSE
            );
            assert_eq!(get_last_error(), ERROR_CTX_WINSTATION_NOT_FOUND);

            // SendWindowMessage rejects null result, invalid HWND, and unknown session.
            assert_eq!(
                WinStationSendWindowMessage(
                    SERVERNAME_CURRENT,
                    LOGONID_CURRENT,
                    0x10040,
                    0,
                    26,
                    0,
                    0,
                    std::ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(get_last_error(), ERROR_INVALID_PARAMETER);

            let mut res_out = 0u32;
            assert_eq!(
                WinStationSendWindowMessage(
                    SERVERNAME_CURRENT,
                    LOGONID_CURRENT,
                    0,
                    0,
                    26,
                    0,
                    0,
                    &mut res_out,
                ),
                FALSE
            );
            assert_eq!(get_last_error(), ERROR_INVALID_WINDOW_HANDLE);

            assert_eq!(
                WinStationSendWindowMessage(
                    SERVERNAME_CURRENT,
                    9999,
                    0x10040,
                    0,
                    26,
                    0,
                    0,
                    &mut res_out,
                ),
                FALSE
            );
            assert_eq!(get_last_error(), ERROR_CTX_WINSTATION_NOT_FOUND);
        }
    }
}
