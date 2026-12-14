// Ported from Wine 11.23 dlls/wtsapi32/ (LGPL-2.1-or-later)
//! `wtsapi32.dll`: Windows Terminal Services / Remote Desktop Services session & process APIs.
//!
//! Provides real local-session enumeration ("Services" session 0 and active "Console" session 1),
//! process enumeration backed by the current process identity and real user SID, session property
//! queries (`WTSQuerySessionInformationA/W`), session notification tracking, user token
//! duplication, and WTS heap management. Remote-server and RDP-only operations fail honestly with
//! documented Win32 error codes.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::strings::{from_ansi, from_wide, to_wide_z};
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (wtsapi32.h, Win64)
// ---------------------------------------------------------------------------

pub const WTS_CURRENT_SERVER_HANDLE: HANDLE = std::ptr::null_mut();
pub const WTS_CURRENT_SESSION: u32 = u32::MAX;
pub const WTS_ANY_SESSION: u32 = 0xFFFF_FFFE;

pub const NOTIFY_FOR_THIS_SESSION: u32 = 0;
pub const NOTIFY_FOR_ALL_SESSIONS: u32 = 1;

pub const WTS_PROTOCOL_TYPE_CONSOLE: u16 = 0;

// Win32 error codes specific to WTS / RPC
const ERROR_INVALID_USER_BUFFER: u32 = 1784;
const ERROR_NO_TOKEN: u32 = 1008;
const RPC_S_SERVER_UNAVAILABLE: u32 = 1722;
const ERROR_CTX_WINSTATION_NOT_FOUND: u32 = 7022;

// WTS_CONNECTSTATE_CLASS
pub const WTS_ACTIVE: u32 = 0;
pub const WTS_CONNECTED: u32 = 1;
pub const WTS_CONNECT_QUERY: u32 = 2;
pub const WTS_SHADOW: u32 = 3;
pub const WTS_DISCONNECTED: u32 = 4;
pub const WTS_IDLE: u32 = 5;
pub const WTS_LISTEN: u32 = 6;
pub const WTS_RESET: u32 = 7;
pub const WTS_DOWN: u32 = 8;
pub const WTS_INIT: u32 = 9;

// WTS_INFO_CLASS
pub const WTS_INITIAL_PROGRAM: u32 = 0;
pub const WTS_APPLICATION_NAME: u32 = 1;
pub const WTS_WORKING_DIRECTORY: u32 = 2;
pub const WTS_OEM_ID: u32 = 3;
pub const WTS_SESSION_ID: u32 = 4;
pub const WTS_USER_NAME: u32 = 5;
pub const WTS_WIN_STATION_NAME: u32 = 6;
pub const WTS_DOMAIN_NAME: u32 = 7;
pub const WTS_CONNECT_STATE: u32 = 8;
pub const WTS_CLIENT_BUILD_NUMBER: u32 = 9;
pub const WTS_CLIENT_NAME: u32 = 10;
pub const WTS_CLIENT_DIRECTORY: u32 = 11;
pub const WTS_CLIENT_PRODUCT_ID: u32 = 12;
pub const WTS_CLIENT_HARDWARE_ID: u32 = 13;
pub const WTS_CLIENT_ADDRESS: u32 = 14;
pub const WTS_CLIENT_DISPLAY: u32 = 15;
pub const WTS_CLIENT_PROTOCOL_TYPE: u32 = 16;
pub const WTS_IDLE_TIME: u32 = 17;
pub const WTS_LOGON_TIME: u32 = 18;
pub const WTS_INCOMING_BYTES: u32 = 19;
pub const WTS_OUTGOING_BYTES: u32 = 20;
pub const WTS_INCOMING_FRAMES: u32 = 21;
pub const WTS_OUTGOING_FRAMES: u32 = 22;
pub const WTS_CLIENT_INFO: u32 = 23;
pub const WTS_SESSION_INFO: u32 = 24;
pub const WTS_SESSION_INFO_EX: u32 = 25;
pub const WTS_CONFIG_INFO: u32 = 26;
pub const WTS_VALIDATION_INFO: u32 = 27;
pub const WTS_SESSION_ADDRESS_V4: u32 = 28;
pub const WTS_IS_REMOTE_SESSION: u32 = 29;

// WTS_TYPE_CLASS
pub const WTS_TYPE_PROCESS_INFO_LEVEL0: u32 = 0;
pub const WTS_TYPE_PROCESS_INFO_LEVEL1: u32 = 1;
pub const WTS_TYPE_SESSION_INFO_LEVEL1: u32 = 2;

const WINSTATIONNAME_LENGTH: usize = 32;
const USERNAME_LENGTH: usize = 20;
const DOMAIN_LENGTH: usize = 17;
const MAX_PATH_WTS: usize = 260;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WTS_PROCESS_INFOA {
    pub SessionId: u32,
    pub ProcessId: u32,
    pub pProcessName: LPSTR,
    pub pUserSid: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<WTS_PROCESS_INFOA>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WTS_PROCESS_INFOW {
    pub SessionId: u32,
    pub ProcessId: u32,
    pub pProcessName: LPWSTR,
    pub pUserSid: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<WTS_PROCESS_INFOW>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WTS_PROCESS_INFO_EXA {
    pub SessionId: u32,
    pub ProcessId: u32,
    pub pProcessName: LPSTR,
    pub pUserSid: *mut c_void,
    pub NumberOfThreads: u32,
    pub HandleCount: u32,
    pub PagefileUsage: u32,
    pub PeakPagefileUsage: u32,
    pub WorkingSetSize: u32,
    pub PeakWorkingSetSize: u32,
    pub UserTime: i64,
    pub KernelTime: i64,
}
const _: () = assert!(std::mem::size_of::<WTS_PROCESS_INFO_EXA>() == 64);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WTS_PROCESS_INFO_EXW {
    pub SessionId: u32,
    pub ProcessId: u32,
    pub pProcessName: LPWSTR,
    pub pUserSid: *mut c_void,
    pub NumberOfThreads: u32,
    pub HandleCount: u32,
    pub PagefileUsage: u32,
    pub PeakPagefileUsage: u32,
    pub WorkingSetSize: u32,
    pub PeakWorkingSetSize: u32,
    pub UserTime: i64,
    pub KernelTime: i64,
}
const _: () = assert!(std::mem::size_of::<WTS_PROCESS_INFO_EXW>() == 64);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WTS_SESSION_INFOA {
    pub SessionId: u32,
    pub pWinStationName: LPSTR,
    pub State: u32,
}
const _: () = assert!(std::mem::size_of::<WTS_SESSION_INFOA>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WTS_SESSION_INFOW {
    pub SessionId: u32,
    pub pWinStationName: LPWSTR,
    pub State: u32,
}
const _: () = assert!(std::mem::size_of::<WTS_SESSION_INFOW>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WTS_SESSION_INFO_1A {
    pub ExecEnvId: u32,
    pub State: u32,
    pub SessionId: u32,
    pub pSessionName: LPSTR,
    pub pHostName: LPSTR,
    pub pUserName: LPSTR,
    pub pDomainName: LPSTR,
    pub pFarmName: LPSTR,
}
const _: () = assert!(std::mem::size_of::<WTS_SESSION_INFO_1A>() == 56);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WTS_SESSION_INFO_1W {
    pub ExecEnvId: u32,
    pub State: u32,
    pub SessionId: u32,
    pub pSessionName: LPWSTR,
    pub pHostName: LPWSTR,
    pub pUserName: LPWSTR,
    pub pDomainName: LPWSTR,
    pub pFarmName: LPWSTR,
}
const _: () = assert!(std::mem::size_of::<WTS_SESSION_INFO_1W>() == 56);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WTSINFOA {
    pub State: u32,
    pub SessionId: u32,
    pub IncomingBytes: u32,
    pub OutgoingBytes: u32,
    pub IncomingFrames: u32,
    pub OutgoingFrames: u32,
    pub IncomingCompressedBytes: u32,
    pub OutgoingCompressedBytes: u32,
    pub WinStationName: [u8; WINSTATIONNAME_LENGTH],
    pub Domain: [u8; DOMAIN_LENGTH],
    pub UserName: [u8; USERNAME_LENGTH + 1],
    pub ConnectTime: i64,
    pub DisconnectTime: i64,
    pub LastInputTime: i64,
    pub LogonTime: i64,
    pub CurrentTime: i64,
}
const _: () = assert!(std::mem::size_of::<WTSINFOA>() == 144);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WTSINFOW {
    pub State: u32,
    pub SessionId: u32,
    pub IncomingBytes: u32,
    pub OutgoingBytes: u32,
    pub IncomingFrames: u32,
    pub OutgoingFrames: u32,
    pub IncomingCompressedBytes: u32,
    pub OutgoingCompressedBytes: u32,
    pub WinStationName: [u16; WINSTATIONNAME_LENGTH],
    pub Domain: [u16; DOMAIN_LENGTH],
    pub UserName: [u16; USERNAME_LENGTH + 1],
    pub ConnectTime: i64,
    pub DisconnectTime: i64,
    pub LastInputTime: i64,
    pub LogonTime: i64,
    pub CurrentTime: i64,
}
const _: () = assert!(std::mem::size_of::<WTSINFOW>() == 216);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WTS_CLIENT_ADDRESS {
    pub AddressFamily: u32,
    pub Address: [u8; 20],
}
const _: () = assert!(std::mem::size_of::<WTS_CLIENT_ADDRESS>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WTS_CLIENT_DISPLAY {
    pub HorizontalResolution: u32,
    pub VerticalResolution: u32,
    pub ColorDepth: u32,
}
const _: () = assert!(std::mem::size_of::<WTS_CLIENT_DISPLAY>() == 12);

/// `WTSCONFIGINFOW` (`wtsapi32.h`, Win64 1668 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WTSCONFIGINFOW {
    pub version: u32,
    pub fConnectClientDrivesAtLogon: u32,
    pub fConnectPrinterAtLogon: u32,
    pub fDisablePrinterRedirection: u32,
    pub fDisableDefaultMainClientPrinter: u32,
    pub ShadowSettings: u32,
    pub LogonUserName: [u16; USERNAME_LENGTH + 1],
    pub LogonDomain: [u16; DOMAIN_LENGTH + 1],
    pub WorkDirectory: [u16; MAX_PATH_WTS + 1],
    pub InitialProgram: [u16; MAX_PATH_WTS + 1],
    pub ApplicationName: [u16; MAX_PATH_WTS + 1],
}
const _: () = {
    assert!(std::mem::size_of::<WTSCONFIGINFOW>() == 1668);
    assert!(std::mem::offset_of!(WTSCONFIGINFOW, LogonUserName) == 24);
    assert!(std::mem::offset_of!(WTSCONFIGINFOW, LogonDomain) == 66);
    assert!(std::mem::offset_of!(WTSCONFIGINFOW, WorkDirectory) == 102);
    assert!(std::mem::offset_of!(WTSCONFIGINFOW, InitialProgram) == 624);
    assert!(std::mem::offset_of!(WTSCONFIGINFOW, ApplicationName) == 1146);
};

/// `WTSCONFIGINFOA` (`wtsapi32.h`, Win64 848 bytes with explicit trailing zero pad).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WTSCONFIGINFOA {
    pub version: u32,
    pub fConnectClientDrivesAtLogon: u32,
    pub fConnectPrinterAtLogon: u32,
    pub fDisablePrinterRedirection: u32,
    pub fDisableDefaultMainClientPrinter: u32,
    pub ShadowSettings: u32,
    pub LogonUserName: [u8; USERNAME_LENGTH + 1],
    pub LogonDomain: [u8; DOMAIN_LENGTH + 1],
    pub WorkDirectory: [u8; MAX_PATH_WTS + 1],
    pub InitialProgram: [u8; MAX_PATH_WTS + 1],
    pub ApplicationName: [u8; MAX_PATH_WTS + 1],
    pub _pad0: [u8; 2],
}
const _: () = {
    assert!(std::mem::size_of::<WTSCONFIGINFOA>() == 848);
    assert!(std::mem::offset_of!(WTSCONFIGINFOA, LogonUserName) == 24);
    assert!(std::mem::offset_of!(WTSCONFIGINFOA, LogonDomain) == 45);
    assert!(std::mem::offset_of!(WTSCONFIGINFOA, WorkDirectory) == 63);
    assert!(std::mem::offset_of!(WTSCONFIGINFOA, InitialProgram) == 324);
    assert!(std::mem::offset_of!(WTSCONFIGINFOA, ApplicationName) == 585);
};

// ---------------------------------------------------------------------------
// Internal state (opened servers, per-session properties & notifications)
// ---------------------------------------------------------------------------

struct WtsServerEntry {
    _name: String,
    is_local: bool,
}

#[derive(Clone, Default)]
struct WtsSessionProps {
    initial_program: String,
    application_name: String,
    working_directory: String,
    oem_id: String,
    client_name: String,
    client_directory: String,
    client_display: Option<WTS_CLIENT_DISPLAY>,
    config_version: u32,
    connect_client_drives: u32,
    connect_printer: u32,
    disable_printer_redirection: u32,
    disable_default_main_printer: u32,
    shadow_settings: u32,
    logon_user_name: Option<String>,
    logon_domain: Option<String>,
}

#[derive(Default)]
struct WtsState {
    servers: HashMap<usize, WtsServerEntry>,
    notifications: HashMap<usize, u32>,
    session_props: HashMap<u32, WtsSessionProps>,
    child_sessions_enabled: bool,
    boot_filetime: u64,
}

static NEXT_SERVER_HANDLE: AtomicUsize = AtomicUsize::new(0x5754_0001);

fn wts_state() -> &'static Mutex<WtsState> {
    static STATE: OnceLock<Mutex<WtsState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(WtsState {
            servers: HashMap::new(),
            notifications: HashMap::new(),
            session_props: HashMap::new(),
            child_sessions_enabled: false,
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
        // GetUserNameW includes the trailing NUL in len.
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

/// Validates a server handle (`WTS_CURRENT_SERVER_HANDLE` is always valid & local).
fn validate_server(server: HANDLE) -> Result<(), u32> {
    if server.is_null() {
        return Ok(());
    }
    let st = wts_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.servers.get(&(server as usize)) {
        Some(entry) if entry.is_local => Ok(()),
        Some(_) => Err(RPC_S_SERVER_UNAVAILABLE),
        None => Err(ERROR_INVALID_HANDLE),
    }
}

fn open_server_inner(name: String) -> HANDLE {
    let is_local = is_local_server_name(&name);
    let id = NEXT_SERVER_HANDLE.fetch_add(4, Ordering::Relaxed);
    let mut st = wts_state().lock().unwrap_or_else(|e| e.into_inner());
    st.servers.insert(id, WtsServerEntry { _name: name, is_local });
    id as HANDLE
}

/// Resolve `session_id` to `(resolved_id, winstation_name, connect_state)`.
/// Queries live guest-local WinStation names from `misc::winsta` outside `wts_state()` lock.
fn resolve_session(session_id: u32) -> Result<(u32, String, u32), u32> {
    let console_id = current_session_id();
    let effective = if session_id == WTS_CURRENT_SESSION {
        console_id
    } else {
        session_id
    };
    if effective == console_id {
        let name = super::winsta::session_name_for_id(console_id)
            .unwrap_or_else(|| "Console".to_string());
        Ok((console_id, name, WTS_ACTIVE))
    } else if effective == 0 {
        let name =
            super::winsta::session_name_for_id(0).unwrap_or_else(|| "Services".to_string());
        Ok((0, name, WTS_DISCONNECTED))
    } else {
        Err(ERROR_CTX_WINSTATION_NOT_FOUND)
    }
}

fn read_session_props(sid: u32) -> WtsSessionProps {
    wts_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .session_props
        .get(&sid)
        .cloned()
        .unwrap_or_default()
}

fn decode_wide_slice(units: &[u16]) -> String {
    let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

fn decode_ansi_slice(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn alloc_wts_bytes(bytes: &[u8]) -> Option<*mut u8> {
    let p = unsafe { crate::heap::alloc(bytes.len().max(1), true) } as *mut u8;
    if p.is_null() {
        return None;
    }
    if !bytes.is_empty() {
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len()) };
    }
    Some(p)
}

fn alloc_wts_wide_str(s: &str) -> Option<(*mut u16, u32)> {
    let w = to_wide_z(s);
    let byte_len = w.len() * 2;
    let p = unsafe { crate::heap::alloc(byte_len, true) } as *mut u16;
    if p.is_null() {
        return None;
    }
    unsafe { std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len()) };
    Some((p, byte_len as u32))
}

fn alloc_wts_ansi_str(s: &str) -> Option<(*mut u8, u32)> {
    let mut b = s.as_bytes().to_vec();
    b.push(0);
    let len = b.len() as u32;
    alloc_wts_bytes(&b).map(|p| (p, len))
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

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WTSGetActiveConsoleSessionId() -> u32 {
    crate::kernel32::process::WTSGetActiveConsoleSessionId()
}

pub unsafe extern "win64" fn WTSOpenServerA(pServerName: LPSTR) -> HANDLE {
    let name = if pServerName.is_null() {
        String::new()
    } else {
        from_ansi(pServerName)
    };
    open_server_inner(name)
}

pub unsafe extern "win64" fn WTSOpenServerW(pServerName: LPWSTR) -> HANDLE {
    let name = if pServerName.is_null() {
        String::new()
    } else {
        from_wide(pServerName)
    };
    open_server_inner(name)
}

pub unsafe extern "win64" fn WTSOpenServerExA(pServerName: LPSTR) -> HANDLE {
    WTSOpenServerA(pServerName)
}

pub unsafe extern "win64" fn WTSOpenServerExW(pServerName: LPWSTR) -> HANDLE {
    WTSOpenServerW(pServerName)
}

pub unsafe extern "win64" fn WTSCloseServer(hServer: HANDLE) {
    if hServer.is_null() {
        return;
    }
    let mut st = wts_state().lock().unwrap_or_else(|e| e.into_inner());
    st.servers.remove(&(hServer as usize));
}

pub unsafe extern "win64" fn WTSFreeMemory(pMemory: LPVOID) {
    if !pMemory.is_null() {
        crate::heap::free(pMemory);
    }
}

pub unsafe extern "win64" fn WTSFreeMemoryExA(_wts_type: u32, pMemory: LPVOID, _count: u32) -> BOOL {
    if !pMemory.is_null() {
        crate::heap::free(pMemory);
    }
    TRUE
}

pub unsafe extern "win64" fn WTSFreeMemoryExW(_wts_type: u32, pMemory: LPVOID, _count: u32) -> BOOL {
    if !pMemory.is_null() {
        crate::heap::free(pMemory);
    }
    TRUE
}

pub unsafe extern "win64" fn WTSQuerySessionInformationW(
    hServer: HANDLE,
    SessionId: u32,
    WTSInfoClass: u32,
    ppBuffer: *mut LPWSTR,
    pBytesReturned: *mut u32,
) -> BOOL {
    if ppBuffer.is_null() || pBytesReturned.is_null() {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    if let Err(e) = validate_server(hServer) {
        std::ptr::write_unaligned(ppBuffer, std::ptr::null_mut());
        std::ptr::write_unaligned(pBytesReturned, 0);
        set_last_error(e);
        return FALSE;
    }
    let (sid, winstation, state) = match resolve_session(SessionId) {
        Ok(v) => v,
        Err(e) => {
            std::ptr::write_unaligned(ppBuffer, std::ptr::null_mut());
            std::ptr::write_unaligned(pBytesReturned, 0);
            set_last_error(e);
            return FALSE;
        }
    };

    match WTSInfoClass {
        WTS_INITIAL_PROGRAM | WTS_APPLICATION_NAME | WTS_WORKING_DIRECTORY | WTS_OEM_ID
        | WTS_CLIENT_NAME | WTS_CLIENT_DIRECTORY => {
            let props = read_session_props(sid);
            let value = match WTSInfoClass {
                WTS_INITIAL_PROGRAM => props.initial_program,
                WTS_APPLICATION_NAME => props.application_name,
                WTS_WORKING_DIRECTORY => props.working_directory,
                WTS_OEM_ID => props.oem_id,
                WTS_CLIENT_NAME => props.client_name,
                WTS_CLIENT_DIRECTORY => props.client_directory,
                _ => String::new(),
            };
            let Some((p, bytes)) = alloc_wts_wide_str(&value) else {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            };
            std::ptr::write_unaligned(ppBuffer, p);
            std::ptr::write_unaligned(pBytesReturned, bytes);
            TRUE
        }
        WTS_SESSION_ID => {
            let Some(p) = alloc_wts_bytes(&sid.to_le_bytes()) else {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            };
            std::ptr::write_unaligned(ppBuffer, p as LPWSTR);
            std::ptr::write_unaligned(pBytesReturned, 4);
            TRUE
        }
        WTS_USER_NAME => {
            let user = if sid == 0 { String::new() } else { current_user_name() };
            let Some((p, bytes)) = alloc_wts_wide_str(&user) else {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            };
            std::ptr::write_unaligned(ppBuffer, p);
            std::ptr::write_unaligned(pBytesReturned, bytes);
            TRUE
        }
        WTS_WIN_STATION_NAME => {
            let Some((p, bytes)) = alloc_wts_wide_str(&winstation) else {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            };
            std::ptr::write_unaligned(ppBuffer, p);
            std::ptr::write_unaligned(pBytesReturned, bytes);
            TRUE
        }
        WTS_DOMAIN_NAME => {
            let domain = current_computer_name();
            let Some((p, bytes)) = alloc_wts_wide_str(&domain) else {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            };
            std::ptr::write_unaligned(ppBuffer, p);
            std::ptr::write_unaligned(pBytesReturned, bytes);
            TRUE
        }
        WTS_CONNECT_STATE => {
            let Some(p) = alloc_wts_bytes(&state.to_le_bytes()) else {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            };
            std::ptr::write_unaligned(ppBuffer, p as LPWSTR);
            std::ptr::write_unaligned(pBytesReturned, 4);
            TRUE
        }
        WTS_CLIENT_BUILD_NUMBER | WTS_CLIENT_HARDWARE_ID => {
            let Some(p) = alloc_wts_bytes(&0u32.to_le_bytes()) else {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            };
            std::ptr::write_unaligned(ppBuffer, p as LPWSTR);
            std::ptr::write_unaligned(pBytesReturned, 4);
            TRUE
        }
        WTS_CLIENT_PRODUCT_ID | WTS_CLIENT_PROTOCOL_TYPE => {
            let Some(p) = alloc_wts_bytes(&WTS_PROTOCOL_TYPE_CONSOLE.to_le_bytes()) else {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            };
            std::ptr::write_unaligned(ppBuffer, p as LPWSTR);
            std::ptr::write_unaligned(pBytesReturned, 2);
            TRUE
        }
        WTS_CLIENT_ADDRESS => {
            let addr = WTS_CLIENT_ADDRESS {
                AddressFamily: 0, // AF_UNSPEC (console)
                Address: [0u8; 20],
            };
            let raw = std::slice::from_raw_parts(
                (&addr as *const WTS_CLIENT_ADDRESS) as *const u8,
                std::mem::size_of::<WTS_CLIENT_ADDRESS>(),
            );
            let Some(p) = alloc_wts_bytes(raw) else {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            };
            std::ptr::write_unaligned(ppBuffer, p as LPWSTR);
            std::ptr::write_unaligned(pBytesReturned, raw.len() as u32);
            TRUE
        }
        WTS_CLIENT_DISPLAY => {
            let disp = read_session_props(sid)
                .client_display
                .unwrap_or(WTS_CLIENT_DISPLAY {
                    HorizontalResolution: 0,
                    VerticalResolution: 0,
                    ColorDepth: 0,
                });
            let raw = std::slice::from_raw_parts(
                (&disp as *const WTS_CLIENT_DISPLAY) as *const u8,
                std::mem::size_of::<WTS_CLIENT_DISPLAY>(),
            );
            let Some(p) = alloc_wts_bytes(raw) else {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            };
            std::ptr::write_unaligned(ppBuffer, p as LPWSTR);
            std::ptr::write_unaligned(pBytesReturned, raw.len() as u32);
            TRUE
        }
        WTS_CONFIG_INFO => {
            let props = read_session_props(sid);
            let def_user = if sid == 0 { String::new() } else { current_user_name() };
            let def_dom = current_computer_name();
            let cfg = WTSCONFIGINFOW {
                version: if props.config_version == 0 { 1 } else { props.config_version },
                fConnectClientDrivesAtLogon: props.connect_client_drives,
                fConnectPrinterAtLogon: props.connect_printer,
                fDisablePrinterRedirection: props.disable_printer_redirection,
                fDisableDefaultMainClientPrinter: props.disable_default_main_printer,
                ShadowSettings: props.shadow_settings,
                LogonUserName: copy_wide_fixed(props.logon_user_name.as_deref().unwrap_or(&def_user)),
                LogonDomain: copy_wide_fixed(props.logon_domain.as_deref().unwrap_or(&def_dom)),
                WorkDirectory: copy_wide_fixed(&props.working_directory),
                InitialProgram: copy_wide_fixed(&props.initial_program),
                ApplicationName: copy_wide_fixed(&props.application_name),
            };
            let p = crate::heap::alloc(std::mem::size_of::<WTSCONFIGINFOW>(), true)
                as *mut WTSCONFIGINFOW;
            if p.is_null() {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            }
            std::ptr::write_unaligned(p, cfg);
            std::ptr::write_unaligned(ppBuffer, p as LPWSTR);
            std::ptr::write_unaligned(pBytesReturned, std::mem::size_of::<WTSCONFIGINFOW>() as u32);
            TRUE
        }
        WTS_SESSION_INFO => {
            let boot_ft = wts_state().lock().unwrap_or_else(|e| e.into_inner()).boot_filetime as i64;
            let now_ft = now_filetime() as i64;
            let domain = current_computer_name();
            let user = if sid == 0 { String::new() } else { current_user_name() };
            let info = WTSINFOW {
                State: state,
                SessionId: sid,
                IncomingBytes: 0,
                OutgoingBytes: 0,
                IncomingFrames: 0,
                OutgoingFrames: 0,
                IncomingCompressedBytes: 0,
                OutgoingCompressedBytes: 0,
                WinStationName: copy_wide_fixed(&winstation),
                Domain: copy_wide_fixed(&domain),
                UserName: copy_wide_fixed(&user),
                ConnectTime: boot_ft,
                DisconnectTime: 0,
                LastInputTime: now_ft,
                LogonTime: boot_ft,
                CurrentTime: now_ft,
            };
            let p = crate::heap::alloc(std::mem::size_of::<WTSINFOW>(), true) as *mut WTSINFOW;
            if p.is_null() {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            }
            std::ptr::write_unaligned(p, info);
            std::ptr::write_unaligned(ppBuffer, p as LPWSTR);
            std::ptr::write_unaligned(pBytesReturned, std::mem::size_of::<WTSINFOW>() as u32);
            TRUE
        }
        WTS_IS_REMOTE_SESSION => {
            let Some(p) = alloc_wts_bytes(&[0u8]) else {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            };
            std::ptr::write_unaligned(ppBuffer, p as LPWSTR);
            std::ptr::write_unaligned(pBytesReturned, 1);
            TRUE
        }
        _ => {
            log::debug!("wtsapi32!WTSQuerySessionInformationW: unsupported class {WTSInfoClass}");
            std::ptr::write_unaligned(ppBuffer, std::ptr::null_mut());
            std::ptr::write_unaligned(pBytesReturned, 0);
            set_last_error(ERROR_NOT_SUPPORTED);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn WTSQuerySessionInformationA(
    hServer: HANDLE,
    SessionId: u32,
    WTSInfoClass: u32,
    ppBuffer: *mut LPSTR,
    pBytesReturned: *mut u32,
) -> BOOL {
    if ppBuffer.is_null() || pBytesReturned.is_null() {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    if let Err(e) = validate_server(hServer) {
        std::ptr::write_unaligned(ppBuffer, std::ptr::null_mut());
        std::ptr::write_unaligned(pBytesReturned, 0);
        set_last_error(e);
        return FALSE;
    }
    let (sid, winstation, state) = match resolve_session(SessionId) {
        Ok(v) => v,
        Err(e) => {
            std::ptr::write_unaligned(ppBuffer, std::ptr::null_mut());
            std::ptr::write_unaligned(pBytesReturned, 0);
            set_last_error(e);
            return FALSE;
        }
    };

    match WTSInfoClass {
        // Non-string binary classes are identical between A and W.
        WTS_SESSION_ID
        | WTS_CONNECT_STATE
        | WTS_CLIENT_BUILD_NUMBER
        | WTS_CLIENT_PRODUCT_ID
        | WTS_CLIENT_HARDWARE_ID
        | WTS_CLIENT_ADDRESS
        | WTS_CLIENT_DISPLAY
        | WTS_CLIENT_PROTOCOL_TYPE
        | WTS_IS_REMOTE_SESSION => {
            WTSQuerySessionInformationW(hServer, SessionId, WTSInfoClass, ppBuffer as *mut LPWSTR, pBytesReturned)
        }
        WTS_INITIAL_PROGRAM | WTS_APPLICATION_NAME | WTS_WORKING_DIRECTORY | WTS_OEM_ID
        | WTS_CLIENT_NAME | WTS_CLIENT_DIRECTORY => {
            let props = read_session_props(sid);
            let value = match WTSInfoClass {
                WTS_INITIAL_PROGRAM => props.initial_program,
                WTS_APPLICATION_NAME => props.application_name,
                WTS_WORKING_DIRECTORY => props.working_directory,
                WTS_OEM_ID => props.oem_id,
                WTS_CLIENT_NAME => props.client_name,
                WTS_CLIENT_DIRECTORY => props.client_directory,
                _ => String::new(),
            };
            let Some((p, bytes)) = alloc_wts_ansi_str(&value) else {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            };
            std::ptr::write_unaligned(ppBuffer, p);
            std::ptr::write_unaligned(pBytesReturned, bytes);
            TRUE
        }
        WTS_USER_NAME => {
            let user = if sid == 0 { String::new() } else { current_user_name() };
            let Some((p, bytes)) = alloc_wts_ansi_str(&user) else {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            };
            std::ptr::write_unaligned(ppBuffer, p);
            std::ptr::write_unaligned(pBytesReturned, bytes);
            TRUE
        }
        WTS_WIN_STATION_NAME => {
            let Some((p, bytes)) = alloc_wts_ansi_str(&winstation) else {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            };
            std::ptr::write_unaligned(ppBuffer, p);
            std::ptr::write_unaligned(pBytesReturned, bytes);
            TRUE
        }
        WTS_DOMAIN_NAME => {
            let domain = current_computer_name();
            let Some((p, bytes)) = alloc_wts_ansi_str(&domain) else {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            };
            std::ptr::write_unaligned(ppBuffer, p);
            std::ptr::write_unaligned(pBytesReturned, bytes);
            TRUE
        }
        WTS_CONFIG_INFO => {
            let props = read_session_props(sid);
            let def_user = if sid == 0 { String::new() } else { current_user_name() };
            let def_dom = current_computer_name();
            let cfg = WTSCONFIGINFOA {
                version: if props.config_version == 0 { 1 } else { props.config_version },
                fConnectClientDrivesAtLogon: props.connect_client_drives,
                fConnectPrinterAtLogon: props.connect_printer,
                fDisablePrinterRedirection: props.disable_printer_redirection,
                fDisableDefaultMainClientPrinter: props.disable_default_main_printer,
                ShadowSettings: props.shadow_settings,
                LogonUserName: copy_ansi_fixed(props.logon_user_name.as_deref().unwrap_or(&def_user)),
                LogonDomain: copy_ansi_fixed(props.logon_domain.as_deref().unwrap_or(&def_dom)),
                WorkDirectory: copy_ansi_fixed(&props.working_directory),
                InitialProgram: copy_ansi_fixed(&props.initial_program),
                ApplicationName: copy_ansi_fixed(&props.application_name),
                _pad0: [0; 2],
            };
            let p = crate::heap::alloc(std::mem::size_of::<WTSCONFIGINFOA>(), true)
                as *mut WTSCONFIGINFOA;
            if p.is_null() {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            }
            std::ptr::write_unaligned(p, cfg);
            std::ptr::write_unaligned(ppBuffer, p as LPSTR);
            std::ptr::write_unaligned(pBytesReturned, std::mem::size_of::<WTSCONFIGINFOA>() as u32);
            TRUE
        }
        WTS_SESSION_INFO => {
            let boot_ft = wts_state().lock().unwrap_or_else(|e| e.into_inner()).boot_filetime as i64;
            let now_ft = now_filetime() as i64;
            let domain = current_computer_name();
            let user = if sid == 0 { String::new() } else { current_user_name() };
            let info = WTSINFOA {
                State: state,
                SessionId: sid,
                IncomingBytes: 0,
                OutgoingBytes: 0,
                IncomingFrames: 0,
                OutgoingFrames: 0,
                IncomingCompressedBytes: 0,
                OutgoingCompressedBytes: 0,
                WinStationName: copy_ansi_fixed(&winstation),
                Domain: copy_ansi_fixed(&domain),
                UserName: copy_ansi_fixed(&user),
                ConnectTime: boot_ft,
                DisconnectTime: 0,
                LastInputTime: now_ft,
                LogonTime: boot_ft,
                CurrentTime: now_ft,
            };
            let p = crate::heap::alloc(std::mem::size_of::<WTSINFOA>(), true) as *mut WTSINFOA;
            if p.is_null() {
                set_last_error(ERROR_OUTOFMEMORY);
                return FALSE;
            }
            std::ptr::write_unaligned(p, info);
            std::ptr::write_unaligned(ppBuffer, p as LPSTR);
            std::ptr::write_unaligned(pBytesReturned, std::mem::size_of::<WTSINFOA>() as u32);
            TRUE
        }
        _ => {
            log::debug!("wtsapi32!WTSQuerySessionInformationA: unsupported class {WTSInfoClass}");
            std::ptr::write_unaligned(ppBuffer, std::ptr::null_mut());
            std::ptr::write_unaligned(pBytesReturned, 0);
            set_last_error(ERROR_NOT_SUPPORTED);
            FALSE
        }
    }
}

/// Sets guest-local session metadata (`mingw-w64` `wtsapi32.def` `WTSSetSessionInformationW@20`).
/// Supports writable session properties (`WTSInitialProgram`, `WTSApplicationName`,
/// `WTSWorkingDirectory`, `WTSOEMId`, `WTSClientName`, `WTSClientDirectory`, `WTSClientDisplay`,
/// `WTSConfigInfo`) reflected immediately in `WTSQuerySessionInformationW/A`.
/// Read-only/unsupported classes fail with `ERROR_NOT_SUPPORTED`.
pub unsafe extern "win64" fn WTSSetSessionInformationW(
    hServer: HANDLE,
    SessionId: u32,
    WTSInfoClass: u32,
    pBuffer: LPWSTR,
    DataLength: u32,
) -> BOOL {
    if let Err(e) = validate_server(hServer) {
        set_last_error(e);
        return FALSE;
    }
    let (sid, _, _) = match resolve_session(SessionId) {
        Ok(v) => v,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    if pBuffer.is_null() {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    let byte_len = DataLength as usize;
    if byte_len == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !crate::user32::guest::valid(pBuffer as usize, byte_len, false) {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }

    match WTSInfoClass {
        WTS_INITIAL_PROGRAM | WTS_APPLICATION_NAME | WTS_WORKING_DIRECTORY | WTS_OEM_ID
        | WTS_CLIENT_NAME | WTS_CLIENT_DIRECTORY => {
            if byte_len < 2 || byte_len % 2 != 0 || byte_len > (MAX_PATH_WTS + 1) * 2 {
                set_last_error(ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            let units_len = byte_len / 2;
            let mut units = Vec::with_capacity(units_len);
            for i in 0..units_len {
                units.push(std::ptr::read_unaligned(pBuffer.add(i)));
            }
            let val = decode_wide_slice(&units);
            let mut st = wts_state().lock().unwrap_or_else(|e| e.into_inner());
            let entry = st.session_props.entry(sid).or_default();
            match WTSInfoClass {
                WTS_INITIAL_PROGRAM => entry.initial_program = val,
                WTS_APPLICATION_NAME => entry.application_name = val,
                WTS_WORKING_DIRECTORY => entry.working_directory = val,
                WTS_OEM_ID => entry.oem_id = val,
                WTS_CLIENT_NAME => entry.client_name = val,
                WTS_CLIENT_DIRECTORY => entry.client_directory = val,
                _ => unreachable!(),
            }
            set_last_error(ERROR_SUCCESS);
            TRUE
        }
        WTS_CLIENT_DISPLAY => {
            if byte_len < std::mem::size_of::<WTS_CLIENT_DISPLAY>() {
                set_last_error(ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            let disp = std::ptr::read_unaligned(pBuffer as *const WTS_CLIENT_DISPLAY);
            let mut st = wts_state().lock().unwrap_or_else(|e| e.into_inner());
            st.session_props.entry(sid).or_default().client_display = Some(disp);
            set_last_error(ERROR_SUCCESS);
            TRUE
        }
        WTS_CONFIG_INFO => {
            if byte_len < std::mem::size_of::<WTSCONFIGINFOW>() {
                set_last_error(ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            let cfg = std::ptr::read_unaligned(pBuffer as *const WTSCONFIGINFOW);
            let mut st = wts_state().lock().unwrap_or_else(|e| e.into_inner());
            let entry = st.session_props.entry(sid).or_default();
            entry.config_version = if cfg.version == 0 { 1 } else { cfg.version };
            entry.connect_client_drives = cfg.fConnectClientDrivesAtLogon;
            entry.connect_printer = cfg.fConnectPrinterAtLogon;
            entry.disable_printer_redirection = cfg.fDisablePrinterRedirection;
            entry.disable_default_main_printer = cfg.fDisableDefaultMainClientPrinter;
            entry.shadow_settings = cfg.ShadowSettings;
            let user = decode_wide_slice(&cfg.LogonUserName);
            let dom = decode_wide_slice(&cfg.LogonDomain);
            // None means never configured. An explicit empty name on logoff
            // must not fall back to the default logged-in identity.
            entry.logon_user_name = Some(user);
            entry.logon_domain = Some(dom);
            entry.working_directory = decode_wide_slice(&cfg.WorkDirectory);
            entry.initial_program = decode_wide_slice(&cfg.InitialProgram);
            entry.application_name = decode_wide_slice(&cfg.ApplicationName);
            set_last_error(ERROR_SUCCESS);
            TRUE
        }
        _ => {
            set_last_error(ERROR_NOT_SUPPORTED);
            FALSE
        }
    }
}

/// ANSI counterpart of `WTSSetSessionInformationW` (`mingw-w64` `WTSSetSessionInformationA@20`).
pub unsafe extern "win64" fn WTSSetSessionInformationA(
    hServer: HANDLE,
    SessionId: u32,
    WTSInfoClass: u32,
    pBuffer: LPSTR,
    DataLength: u32,
) -> BOOL {
    if let Err(e) = validate_server(hServer) {
        set_last_error(e);
        return FALSE;
    }
    let (sid, _, _) = match resolve_session(SessionId) {
        Ok(v) => v,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    if pBuffer.is_null() {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    let byte_len = DataLength as usize;
    if byte_len == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !crate::user32::guest::valid(pBuffer as usize, byte_len, false) {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }

    match WTSInfoClass {
        WTS_CLIENT_DISPLAY => {
            WTSSetSessionInformationW(hServer, SessionId, WTSInfoClass, pBuffer as LPWSTR, DataLength)
        }
        WTS_INITIAL_PROGRAM | WTS_APPLICATION_NAME | WTS_WORKING_DIRECTORY | WTS_OEM_ID
        | WTS_CLIENT_NAME | WTS_CLIENT_DIRECTORY => {
            if byte_len > MAX_PATH_WTS + 1 {
                set_last_error(ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            let bytes = std::slice::from_raw_parts(pBuffer, byte_len);
            let val = decode_ansi_slice(bytes);
            let mut st = wts_state().lock().unwrap_or_else(|e| e.into_inner());
            let entry = st.session_props.entry(sid).or_default();
            match WTSInfoClass {
                WTS_INITIAL_PROGRAM => entry.initial_program = val,
                WTS_APPLICATION_NAME => entry.application_name = val,
                WTS_WORKING_DIRECTORY => entry.working_directory = val,
                WTS_OEM_ID => entry.oem_id = val,
                WTS_CLIENT_NAME => entry.client_name = val,
                WTS_CLIENT_DIRECTORY => entry.client_directory = val,
                _ => unreachable!(),
            }
            set_last_error(ERROR_SUCCESS);
            TRUE
        }
        WTS_CONFIG_INFO => {
            if byte_len < std::mem::size_of::<WTSCONFIGINFOA>() {
                set_last_error(ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            let cfg = std::ptr::read_unaligned(pBuffer as *const WTSCONFIGINFOA);
            let mut st = wts_state().lock().unwrap_or_else(|e| e.into_inner());
            let entry = st.session_props.entry(sid).or_default();
            entry.config_version = if cfg.version == 0 { 1 } else { cfg.version };
            entry.connect_client_drives = cfg.fConnectClientDrivesAtLogon;
            entry.connect_printer = cfg.fConnectPrinterAtLogon;
            entry.disable_printer_redirection = cfg.fDisablePrinterRedirection;
            entry.disable_default_main_printer = cfg.fDisableDefaultMainClientPrinter;
            entry.shadow_settings = cfg.ShadowSettings;
            let user = decode_ansi_slice(&cfg.LogonUserName);
            let dom = decode_ansi_slice(&cfg.LogonDomain);
            entry.logon_user_name = Some(user);
            entry.logon_domain = Some(dom);
            entry.working_directory = decode_ansi_slice(&cfg.WorkDirectory);
            entry.initial_program = decode_ansi_slice(&cfg.InitialProgram);
            entry.application_name = decode_ansi_slice(&cfg.ApplicationName);
            set_last_error(ERROR_SUCCESS);
            TRUE
        }
        _ => {
            set_last_error(ERROR_NOT_SUPPORTED);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn WTSEnumerateSessionsW(
    hServer: HANDLE,
    Reserved: u32,
    Version: u32,
    ppSessionInfo: *mut *mut WTS_SESSION_INFOW,
    pCount: *mut u32,
) -> BOOL {
    if Reserved != 0 || Version != 1 || ppSessionInfo.is_null() || pCount.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_server(hServer) {
        set_last_error(e);
        return FALSE;
    }

    let console_id = current_session_id();
    let svc_name =
        super::winsta::session_name_for_id(0).unwrap_or_else(|| "Services".to_string());
    let con_name = super::winsta::session_name_for_id(console_id)
        .unwrap_or_else(|| "Console".to_string());
    let sessions: [(u32, &str, u32); 2] = [
        (0, &svc_name, WTS_DISCONNECTED),
        (console_id, &con_name, WTS_ACTIVE),
    ];

    let wide_names: Vec<Vec<u16>> = sessions.iter().map(|(_, n, _)| to_wide_z(n)).collect();
    let hdr_bytes = sessions.len() * std::mem::size_of::<WTS_SESSION_INFOW>();
    let str_bytes: usize = wide_names.iter().map(|w| w.len() * 2).sum();
    let base = crate::heap::alloc(hdr_bytes + str_bytes, true) as *mut u8;
    if base.is_null() {
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    }

    let arr = base as *mut WTS_SESSION_INFOW;
    let mut cursor = base.add(hdr_bytes) as *mut u16;
    for (i, ((sid, _, state), w)) in sessions.iter().zip(wide_names.iter()).enumerate() {
        std::ptr::copy_nonoverlapping(w.as_ptr(), cursor, w.len());
        std::ptr::write_unaligned(
            arr.add(i),
            WTS_SESSION_INFOW {
                SessionId: *sid,
                pWinStationName: cursor,
                State: *state,
            },
        );
        cursor = cursor.add(w.len());
    }

    std::ptr::write_unaligned(ppSessionInfo, arr);
    std::ptr::write_unaligned(pCount, sessions.len() as u32);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn WTSEnumerateSessionsA(
    hServer: HANDLE,
    Reserved: u32,
    Version: u32,
    ppSessionInfo: *mut *mut WTS_SESSION_INFOA,
    pCount: *mut u32,
) -> BOOL {
    if Reserved != 0 || Version != 1 || ppSessionInfo.is_null() || pCount.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_server(hServer) {
        set_last_error(e);
        return FALSE;
    }

    let console_id = current_session_id();
    let svc_name =
        super::winsta::session_name_for_id(0).unwrap_or_else(|| "Services".to_string());
    let con_name = super::winsta::session_name_for_id(console_id)
        .unwrap_or_else(|| "Console".to_string());
    let sessions: [(u32, &str, u32); 2] = [
        (0, &svc_name, WTS_DISCONNECTED),
        (console_id, &con_name, WTS_ACTIVE),
    ];

    let hdr_bytes = sessions.len() * std::mem::size_of::<WTS_SESSION_INFOA>();
    let str_bytes: usize = sessions.iter().map(|(_, n, _)| n.len() + 1).sum();
    let base = crate::heap::alloc(hdr_bytes + str_bytes, true) as *mut u8;
    if base.is_null() {
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    }

    let arr = base as *mut WTS_SESSION_INFOA;
    let mut cursor = base.add(hdr_bytes);
    for (i, (sid, name, state)) in sessions.iter().enumerate() {
        let bytes = name.as_bytes();
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), cursor, bytes.len());
        *cursor.add(bytes.len()) = 0;
        std::ptr::write_unaligned(
            arr.add(i),
            WTS_SESSION_INFOA {
                SessionId: *sid,
                pWinStationName: cursor,
                State: *state,
            },
        );
        cursor = cursor.add(bytes.len() + 1);
    }

    std::ptr::write_unaligned(ppSessionInfo, arr);
    std::ptr::write_unaligned(pCount, sessions.len() as u32);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn WTSEnumerateSessionsExW(
    hServer: HANDLE,
    pLevel: *mut u32,
    Filter: u32,
    ppSessionInfo: *mut *mut WTS_SESSION_INFO_1W,
    pCount: *mut u32,
) -> BOOL {
    if pLevel.is_null() || Filter != 0 || ppSessionInfo.is_null() || pCount.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if std::ptr::read_unaligned(pLevel) != 1 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_server(hServer) {
        set_last_error(e);
        return FALSE;
    }

    let console_id = current_session_id();
    let svc_name =
        super::winsta::session_name_for_id(0).unwrap_or_else(|| "Services".to_string());
    let con_name = super::winsta::session_name_for_id(console_id)
        .unwrap_or_else(|| "Console".to_string());
    let host = current_computer_name();
    let user = current_user_name();
    let entries: [(u32, u32, &str, &str, &str); 2] = [
        (0, WTS_DISCONNECTED, &svc_name, "", ""),
        (console_id, WTS_ACTIVE, &con_name, &user, &host),
    ];

    let mut string_pool: Vec<Vec<u16>> = Vec::new();
    for &(_, _, sname, uname, dname) in &entries {
        string_pool.push(to_wide_z(sname));
        string_pool.push(to_wide_z(&host));
        string_pool.push(to_wide_z(uname));
        string_pool.push(to_wide_z(dname));
    }

    let hdr_bytes = entries.len() * std::mem::size_of::<WTS_SESSION_INFO_1W>();
    let str_bytes: usize = string_pool.iter().map(|w| w.len() * 2).sum();
    let base = crate::heap::alloc(hdr_bytes + str_bytes, true) as *mut u8;
    if base.is_null() {
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    }

    let arr = base as *mut WTS_SESSION_INFO_1W;
    let mut cursor = base.add(hdr_bytes) as *mut u16;
    let mut put = |w: &[u16]| -> LPWSTR {
        let p = cursor;
        std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
        cursor = cursor.add(w.len());
        p
    };

    for (i, &(sid, state, _, uname, dname)) in entries.iter().enumerate() {
        let p_sess = put(&string_pool[i * 4]);
        let p_host = put(&string_pool[i * 4 + 1]);
        let p_user = if uname.is_empty() {
            std::ptr::null_mut()
        } else {
            put(&string_pool[i * 4 + 2])
        };
        let p_dom = if dname.is_empty() {
            std::ptr::null_mut()
        } else {
            put(&string_pool[i * 4 + 3])
        };
        std::ptr::write_unaligned(
            arr.add(i),
            WTS_SESSION_INFO_1W {
                ExecEnvId: 0,
                State: state,
                SessionId: sid,
                pSessionName: p_sess,
                pHostName: p_host,
                pUserName: p_user,
                pDomainName: p_dom,
                pFarmName: std::ptr::null_mut(),
            },
        );
    }

    std::ptr::write_unaligned(ppSessionInfo, arr);
    std::ptr::write_unaligned(pCount, entries.len() as u32);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn WTSEnumerateSessionsExA(
    hServer: HANDLE,
    pLevel: *mut u32,
    Filter: u32,
    ppSessionInfo: *mut *mut WTS_SESSION_INFO_1A,
    pCount: *mut u32,
) -> BOOL {
    if pLevel.is_null() || Filter != 0 || ppSessionInfo.is_null() || pCount.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if std::ptr::read_unaligned(pLevel) != 1 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_server(hServer) {
        set_last_error(e);
        return FALSE;
    }

    let console_id = current_session_id();
    let svc_name =
        super::winsta::session_name_for_id(0).unwrap_or_else(|| "Services".to_string());
    let con_name = super::winsta::session_name_for_id(console_id)
        .unwrap_or_else(|| "Console".to_string());
    let host = current_computer_name();
    let user = current_user_name();
    let entries: [(u32, u32, &str, &str, &str); 2] = [
        (0, WTS_DISCONNECTED, &svc_name, "", ""),
        (console_id, WTS_ACTIVE, &con_name, &user, &host),
    ];

    let hdr_bytes = entries.len() * std::mem::size_of::<WTS_SESSION_INFO_1A>();
    let str_bytes: usize = entries
        .iter()
        .map(|(_, _, s, u, d)| s.len() + 1 + host.len() + 1 + u.len() + 1 + d.len() + 1)
        .sum();
    let base = crate::heap::alloc(hdr_bytes + str_bytes, true) as *mut u8;
    if base.is_null() {
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    }

    let arr = base as *mut WTS_SESSION_INFO_1A;
    let mut cursor = base.add(hdr_bytes);
    let mut put = |s: &str| -> LPSTR {
        let p = cursor;
        std::ptr::copy_nonoverlapping(s.as_bytes().as_ptr(), p, s.len());
        *p.add(s.len()) = 0;
        cursor = cursor.add(s.len() + 1);
        p
    };

    for (i, &(sid, state, sname, uname, dname)) in entries.iter().enumerate() {
        let p_sess = put(sname);
        let p_host = put(&host);
        let p_user = if uname.is_empty() { std::ptr::null_mut() } else { put(uname) };
        let p_dom = if dname.is_empty() { std::ptr::null_mut() } else { put(dname) };
        std::ptr::write_unaligned(
            arr.add(i),
            WTS_SESSION_INFO_1A {
                ExecEnvId: 0,
                State: state,
                SessionId: sid,
                pSessionName: p_sess,
                pHostName: p_host,
                pUserName: p_user,
                pDomainName: p_dom,
                pFarmName: std::ptr::null_mut(),
            },
        );
    }

    std::ptr::write_unaligned(ppSessionInfo, arr);
    std::ptr::write_unaligned(pCount, entries.len() as u32);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

fn session_matches(filter: u32, proc_sid: u32) -> bool {
    filter == WTS_ANY_SESSION || filter == WTS_CURRENT_SESSION || filter == proc_sid
}

pub unsafe extern "win64" fn WTSEnumerateProcessesExW(
    hServer: HANDLE,
    pLevel: *mut u32,
    SessionId: u32,
    ppProcessInfo: *mut LPWSTR,
    pCount: *mut u32,
) -> BOOL {
    if pLevel.is_null() || ppProcessInfo.is_null() || pCount.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let level = std::ptr::read_unaligned(pLevel);
    if level > 1 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_server(hServer) {
        set_last_error(e);
        return FALSE;
    }

    let pid = crate::kernel32::process::GetCurrentProcessId();
    let sid = current_session_id();
    if !session_matches(SessionId, sid) {
        std::ptr::write_unaligned(ppProcessInfo, std::ptr::null_mut());
        std::ptr::write_unaligned(pCount, 0);
        set_last_error(ERROR_SUCCESS);
        return TRUE;
    }

    let name_w = to_wide_z(&current_process_basename());
    let user_sid = current_user_sid_bytes();
    let sid_len = user_sid.as_ref().map_or(0, |v| v.len());
    let entry_size = if level == 0 {
        std::mem::size_of::<WTS_PROCESS_INFOW>()
    } else {
        std::mem::size_of::<WTS_PROCESS_INFO_EXW>()
    };
    let name_bytes = name_w.len() * 2;
    let sid_off = (entry_size + name_bytes + 7) & !7;
    let total = sid_off + sid_len;
    let base = crate::heap::alloc(total, true) as *mut u8;
    if base.is_null() {
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    }

    let name_ptr = base.add(entry_size) as *mut u16;
    std::ptr::copy_nonoverlapping(name_w.as_ptr(), name_ptr, name_w.len());
    let sid_ptr = if let Some(ref sb) = user_sid {
        let sp = base.add(sid_off);
        std::ptr::copy_nonoverlapping(sb.as_ptr(), sp, sb.len());
        sp as *mut c_void
    } else {
        std::ptr::null_mut()
    };

    if level == 0 {
        std::ptr::write_unaligned(
            base as *mut WTS_PROCESS_INFOW,
            WTS_PROCESS_INFOW {
                SessionId: sid,
                ProcessId: pid,
                pProcessName: name_ptr,
                pUserSid: sid_ptr,
            },
        );
    } else {
        let threads = crate::thread::all_threads().len().max(1) as u32;
        let handles = crate::handles::live_count();
        std::ptr::write_unaligned(
            base as *mut WTS_PROCESS_INFO_EXW,
            WTS_PROCESS_INFO_EXW {
                SessionId: sid,
                ProcessId: pid,
                pProcessName: name_ptr,
                pUserSid: sid_ptr,
                NumberOfThreads: threads,
                HandleCount: handles,
                PagefileUsage: 0,
                PeakPagefileUsage: 0,
                WorkingSetSize: 0,
                PeakWorkingSetSize: 0,
                UserTime: 0,
                KernelTime: 0,
            },
        );
    }

    std::ptr::write_unaligned(ppProcessInfo, base as LPWSTR);
    std::ptr::write_unaligned(pCount, 1);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn WTSEnumerateProcessesExA(
    hServer: HANDLE,
    pLevel: *mut u32,
    SessionId: u32,
    ppProcessInfo: *mut LPSTR,
    pCount: *mut u32,
) -> BOOL {
    if pLevel.is_null() || ppProcessInfo.is_null() || pCount.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let level = std::ptr::read_unaligned(pLevel);
    if level > 1 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_server(hServer) {
        set_last_error(e);
        return FALSE;
    }

    let pid = crate::kernel32::process::GetCurrentProcessId();
    let sid = current_session_id();
    if !session_matches(SessionId, sid) {
        std::ptr::write_unaligned(ppProcessInfo, std::ptr::null_mut());
        std::ptr::write_unaligned(pCount, 0);
        set_last_error(ERROR_SUCCESS);
        return TRUE;
    }

    let name = current_process_basename();
    let user_sid = current_user_sid_bytes();
    let sid_len = user_sid.as_ref().map_or(0, |v| v.len());
    let entry_size = if level == 0 {
        std::mem::size_of::<WTS_PROCESS_INFOA>()
    } else {
        std::mem::size_of::<WTS_PROCESS_INFO_EXA>()
    };
    let name_bytes = name.len() + 1;
    let sid_off = (entry_size + name_bytes + 7) & !7;
    let total = sid_off + sid_len;
    let base = crate::heap::alloc(total, true) as *mut u8;
    if base.is_null() {
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    }

    let name_ptr = base.add(entry_size);
    std::ptr::copy_nonoverlapping(name.as_bytes().as_ptr(), name_ptr, name.len());
    *name_ptr.add(name.len()) = 0;
    let sid_ptr = if let Some(ref sb) = user_sid {
        let sp = base.add(sid_off);
        std::ptr::copy_nonoverlapping(sb.as_ptr(), sp, sb.len());
        sp as *mut c_void
    } else {
        std::ptr::null_mut()
    };

    if level == 0 {
        std::ptr::write_unaligned(
            base as *mut WTS_PROCESS_INFOA,
            WTS_PROCESS_INFOA {
                SessionId: sid,
                ProcessId: pid,
                pProcessName: name_ptr,
                pUserSid: sid_ptr,
            },
        );
    } else {
        let threads = crate::thread::all_threads().len().max(1) as u32;
        let handles = crate::handles::live_count();
        std::ptr::write_unaligned(
            base as *mut WTS_PROCESS_INFO_EXA,
            WTS_PROCESS_INFO_EXA {
                SessionId: sid,
                ProcessId: pid,
                pProcessName: name_ptr,
                pUserSid: sid_ptr,
                NumberOfThreads: threads,
                HandleCount: handles,
                PagefileUsage: 0,
                PeakPagefileUsage: 0,
                WorkingSetSize: 0,
                PeakWorkingSetSize: 0,
                UserTime: 0,
                KernelTime: 0,
            },
        );
    }

    std::ptr::write_unaligned(ppProcessInfo, base as LPSTR);
    std::ptr::write_unaligned(pCount, 1);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn WTSEnumerateProcessesW(
    hServer: HANDLE,
    Reserved: u32,
    Version: u32,
    ppProcessInfo: *mut *mut WTS_PROCESS_INFOW,
    pCount: *mut u32,
) -> BOOL {
    if Reserved != 0 || Version != 1 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut level = 0u32;
    WTSEnumerateProcessesExW(hServer, &mut level, WTS_ANY_SESSION, ppProcessInfo as *mut LPWSTR, pCount)
}

pub unsafe extern "win64" fn WTSEnumerateProcessesA(
    hServer: HANDLE,
    Reserved: u32,
    Version: u32,
    ppProcessInfo: *mut *mut WTS_PROCESS_INFOA,
    pCount: *mut u32,
) -> BOOL {
    if Reserved != 0 || Version != 1 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut level = 0u32;
    WTSEnumerateProcessesExA(hServer, &mut level, WTS_ANY_SESSION, ppProcessInfo as *mut LPSTR, pCount)
}

pub unsafe extern "win64" fn WTSRegisterSessionNotification(hWnd: HWND, dwFlags: u32) -> BOOL {
    WTSRegisterSessionNotificationEx(WTS_CURRENT_SERVER_HANDLE, hWnd, dwFlags)
}

pub unsafe extern "win64" fn WTSRegisterSessionNotificationEx(
    hServer: HANDLE,
    hWnd: HWND,
    dwFlags: u32,
) -> BOOL {
    if let Err(e) = validate_server(hServer) {
        set_last_error(e);
        return FALSE;
    }
    if hWnd.is_null() {
        set_last_error(ERROR_INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    if dwFlags != NOTIFY_FOR_THIS_SESSION && dwFlags != NOTIFY_FOR_ALL_SESSIONS {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut st = wts_state().lock().unwrap_or_else(|e| e.into_inner());
    st.notifications.insert(hWnd as usize, dwFlags);
    TRUE
}

pub unsafe extern "win64" fn WTSUnRegisterSessionNotification(hWnd: HWND) -> BOOL {
    WTSUnRegisterSessionNotificationEx(WTS_CURRENT_SERVER_HANDLE, hWnd)
}

pub unsafe extern "win64" fn WTSUnRegisterSessionNotificationEx(
    hServer: HANDLE,
    hWnd: HWND,
) -> BOOL {
    if let Err(e) = validate_server(hServer) {
        set_last_error(e);
        return FALSE;
    }
    if hWnd.is_null() {
        set_last_error(ERROR_INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    let mut st = wts_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.notifications.remove(&(hWnd as usize)).is_some() {
        TRUE
    } else {
        set_last_error(ERROR_NOT_FOUND);
        FALSE
    }
}

pub unsafe extern "win64" fn WTSQueryUserToken(SessionId: u32, phToken: *mut HANDLE) -> BOOL {
    if phToken.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let console_id = current_session_id();
    if SessionId != WTS_CURRENT_SESSION && SessionId != console_id {
        std::ptr::write_unaligned(phToken, std::ptr::null_mut());
        set_last_error(ERROR_NO_TOKEN);
        return FALSE;
    }
    // TOKEN_ALL_ACCESS = 0x000F_01FF
    crate::advapi32::OpenProcessToken(
        crate::kernel32::process::GetCurrentProcess(),
        0x000F_01FF,
        phToken,
    )
}

pub unsafe extern "win64" fn WTSEnumerateServersW(
    _pDomainName: LPWSTR,
    Reserved: u32,
    Version: u32,
    ppServerInfo: *mut *mut LPWSTR,
    pCount: *mut u32,
) -> BOOL {
    if Reserved != 0 || Version != 1 || ppServerInfo.is_null() || pCount.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let name_w = to_wide_z(&current_computer_name());
    let ptr_sz = std::mem::size_of::<LPWSTR>();
    let base = crate::heap::alloc(ptr_sz + name_w.len() * 2, true) as *mut u8;
    if base.is_null() {
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    }
    let str_ptr = base.add(ptr_sz) as *mut u16;
    std::ptr::copy_nonoverlapping(name_w.as_ptr(), str_ptr, name_w.len());
    std::ptr::write_unaligned(base as *mut LPWSTR, str_ptr);
    std::ptr::write_unaligned(ppServerInfo, base as *mut LPWSTR);
    std::ptr::write_unaligned(pCount, 1);
    TRUE
}

pub unsafe extern "win64" fn WTSEnumerateServersA(
    _pDomainName: LPSTR,
    Reserved: u32,
    Version: u32,
    ppServerInfo: *mut *mut LPSTR,
    pCount: *mut u32,
) -> BOOL {
    if Reserved != 0 || Version != 1 || ppServerInfo.is_null() || pCount.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let name = current_computer_name();
    let ptr_sz = std::mem::size_of::<LPSTR>();
    let base = crate::heap::alloc(ptr_sz + name.len() + 1, true) as *mut u8;
    if base.is_null() {
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    }
    let str_ptr = base.add(ptr_sz);
    std::ptr::copy_nonoverlapping(name.as_bytes().as_ptr(), str_ptr, name.len());
    *str_ptr.add(name.len()) = 0;
    std::ptr::write_unaligned(base as *mut LPSTR, str_ptr);
    std::ptr::write_unaligned(ppServerInfo, base as *mut LPSTR);
    std::ptr::write_unaligned(pCount, 1);
    TRUE
}

pub unsafe extern "win64" fn WTSEnableChildSessions(bEnable: BOOL) -> BOOL {
    let mut st = wts_state().lock().unwrap_or_else(|e| e.into_inner());
    st.child_sessions_enabled = bEnable != FALSE;
    TRUE
}

pub unsafe extern "win64" fn WTSConnectSessionA(
    _LogonId: u32,
    _TargetLogonId: u32,
    _pPassword: LPSTR,
    _bWait: BOOL,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WTSConnectSessionW(
    _LogonId: u32,
    _TargetLogonId: u32,
    _pPassword: LPWSTR,
    _bWait: BOOL,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WTSDisconnectSession(
    hServer: HANDLE,
    _SessionId: u32,
    _bWait: BOOL,
) -> BOOL {
    if let Err(e) = validate_server(hServer) {
        set_last_error(e);
        return FALSE;
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WTSLogoffSession(
    hServer: HANDLE,
    _SessionId: u32,
    _bWait: BOOL,
) -> BOOL {
    if let Err(e) = validate_server(hServer) {
        set_last_error(e);
        return FALSE;
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WTSQueryUserConfigA(
    _pServerName: LPSTR,
    _pUserName: LPSTR,
    _WTSConfigClass: u32,
    ppBuffer: *mut LPSTR,
    pBytesReturned: *mut u32,
) -> BOOL {
    if !ppBuffer.is_null() {
        std::ptr::write_unaligned(ppBuffer, std::ptr::null_mut());
    }
    if !pBytesReturned.is_null() {
        std::ptr::write_unaligned(pBytesReturned, 0);
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WTSQueryUserConfigW(
    _pServerName: LPWSTR,
    _pUserName: LPWSTR,
    _WTSConfigClass: u32,
    ppBuffer: *mut LPWSTR,
    pBytesReturned: *mut u32,
) -> BOOL {
    if !ppBuffer.is_null() {
        std::ptr::write_unaligned(ppBuffer, std::ptr::null_mut());
    }
    if !pBytesReturned.is_null() {
        std::ptr::write_unaligned(pBytesReturned, 0);
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WTSSetUserConfigA(
    _pServerName: LPSTR,
    _pUserName: LPSTR,
    _WTSConfigClass: u32,
    _pBuffer: LPSTR,
    _DataLength: u32,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WTSSetUserConfigW(
    _pServerName: LPWSTR,
    _pUserName: LPWSTR,
    _WTSConfigClass: u32,
    _pBuffer: LPWSTR,
    _DataLength: u32,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WTSSendMessageA(
    hServer: HANDLE,
    _SessionId: u32,
    _pTitle: LPSTR,
    _TitleLength: u32,
    _pMessage: LPSTR,
    _MessageLength: u32,
    _Style: u32,
    _Timeout: u32,
    _pResponse: *mut u32,
    _bWait: BOOL,
) -> BOOL {
    if let Err(e) = validate_server(hServer) {
        set_last_error(e);
        return FALSE;
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WTSSendMessageW(
    hServer: HANDLE,
    _SessionId: u32,
    _pTitle: LPWSTR,
    _TitleLength: u32,
    _pMessage: LPWSTR,
    _MessageLength: u32,
    _Style: u32,
    _Timeout: u32,
    _pResponse: *mut u32,
    _bWait: BOOL,
) -> BOOL {
    if let Err(e) = validate_server(hServer) {
        set_last_error(e);
        return FALSE;
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WTSShutdownSystem(hServer: HANDLE, _ShutdownFlag: u32) -> BOOL {
    if let Err(e) = validate_server(hServer) {
        set_last_error(e);
        return FALSE;
    }
    set_last_error(ERROR_ACCESS_DENIED);
    FALSE
}

pub unsafe extern "win64" fn WTSStartRemoteControlSessionA(
    _pTargetServerName: LPSTR,
    _TargetLogonId: u32,
    _HotkeyVk: u8,
    _HotkeyModifiers: u16,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WTSStartRemoteControlSessionW(
    _pTargetServerName: LPWSTR,
    _TargetLogonId: u32,
    _HotkeyVk: u8,
    _HotkeyModifiers: u16,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WTSStopRemoteControlSession(_LogonId: u32) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn WTSTerminateProcess(
    hServer: HANDLE,
    ProcessId: u32,
    _ExitCode: u32,
) -> BOOL {
    if let Err(e) = validate_server(hServer) {
        set_last_error(e);
        return FALSE;
    }
    if ProcessId == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    set_last_error(ERROR_ACCESS_DENIED);
    FALSE
}

pub unsafe extern "win64" fn WTSVirtualChannelOpen(
    hServer: HANDLE,
    _SessionId: u32,
    _pVirtualName: LPSTR,
) -> HANDLE {
    if let Err(e) = validate_server(hServer) {
        set_last_error(e);
        return std::ptr::null_mut();
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn WTSVirtualChannelOpenEx(
    _SessionId: u32,
    _pVirtualName: LPSTR,
    _flags: u32,
) -> HANDLE {
    set_last_error(ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn WTSVirtualChannelClose(_hChannelHandle: HANDLE) -> BOOL {
    set_last_error(ERROR_INVALID_HANDLE);
    FALSE
}

pub unsafe extern "win64" fn WTSVirtualChannelPurgeInput(_hChannelHandle: HANDLE) -> BOOL {
    set_last_error(ERROR_INVALID_HANDLE);
    FALSE
}

pub unsafe extern "win64" fn WTSVirtualChannelPurgeOutput(_hChannelHandle: HANDLE) -> BOOL {
    set_last_error(ERROR_INVALID_HANDLE);
    FALSE
}

pub unsafe extern "win64" fn WTSVirtualChannelQuery(
    _hChannelHandle: HANDLE,
    _WtsVirtualClass: u32,
    _ppBuffer: *mut LPVOID,
    _pBytesReturned: *mut u32,
) -> BOOL {
    set_last_error(ERROR_INVALID_HANDLE);
    FALSE
}

pub unsafe extern "win64" fn WTSVirtualChannelRead(
    _hChannelHandle: HANDLE,
    _TimeOut: u32,
    _Buffer: LPSTR,
    _BufferSize: u32,
    _pBytesRead: *mut u32,
) -> BOOL {
    set_last_error(ERROR_INVALID_HANDLE);
    FALSE
}

pub unsafe extern "win64" fn WTSVirtualChannelWrite(
    _hChannelHandle: HANDLE,
    _Buffer: LPSTR,
    _Length: u32,
    _pBytesWritten: *mut u32,
) -> BOOL {
    set_last_error(ERROR_INVALID_HANDLE);
    FALSE
}

pub unsafe extern "win64" fn WTSWaitSystemEvent(
    hServer: HANDLE,
    _EventMask: u32,
    pEventFlags: *mut u32,
) -> BOOL {
    if let Err(e) = validate_server(hServer) {
        set_last_error(e);
        return FALSE;
    }
    if !pEventFlags.is_null() {
        std::ptr::write_unaligned(pEventFlags, 0);
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error;

    #[test]
    fn exports_present_in_wtsapi32_table() {
        for sym in [
            "WTSQuerySessionInformationA",
            "WTSQuerySessionInformationW",
            "WTSFreeMemory",
            "WTSFreeMemoryExA",
            "WTSFreeMemoryExW",
            "WTSEnumerateSessionsA",
            "WTSEnumerateSessionsW",
            "WTSEnumerateProcessesA",
            "WTSEnumerateProcessesW",
            "WTSGetActiveConsoleSessionId",
            "WTSRegisterSessionNotification",
            "WTSRegisterSessionNotificationEx",
            "WTSUnRegisterSessionNotification",
            "WTSUnRegisterSessionNotificationEx",
            "WTSQueryUserToken",
            "WTSOpenServerA",
            "WTSOpenServerW",
            "WTSCloseServer",
        ] {
            assert!(
                crate::lookup("wtsapi32.dll", sym).is_some(),
                "missing wtsapi32.dll!{sym}"
            );
        }
    }

    #[test]
    fn open_close_server_and_remote_error() {
        unsafe {
            assert_eq!(WTSGetActiveConsoleSessionId(), 1);

            let local_w = to_wide_z("localhost");
            let h_local = WTSOpenServerW(local_w.as_ptr() as LPWSTR);
            assert!(!h_local.is_null());

            let mut buf: LPWSTR = std::ptr::null_mut();
            let mut bytes = 0u32;
            assert_eq!(
                WTSQuerySessionInformationW(h_local, WTS_CURRENT_SESSION, WTS_CONNECT_STATE, &mut buf, &mut bytes),
                TRUE
            );
            assert_eq!(bytes, 4);
            assert_eq!(std::ptr::read_unaligned(buf as *const u32), WTS_ACTIVE);
            WTSFreeMemory(buf as LPVOID);
            WTSCloseServer(h_local);

            // Closed handle must now fail with ERROR_INVALID_HANDLE.
            assert_eq!(
                WTSQuerySessionInformationW(h_local, WTS_CURRENT_SESSION, WTS_CONNECT_STATE, &mut buf, &mut bytes),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            // Remote server fails honestly with RPC_S_SERVER_UNAVAILABLE.
            let h_remote = WTSOpenServerA(c"nonexistent-remote-host".as_ptr() as LPSTR);
            assert!(!h_remote.is_null());
            assert_eq!(
                WTSQuerySessionInformationA(h_remote, WTS_CURRENT_SESSION, WTS_CONNECT_STATE, &mut (buf as LPSTR), &mut bytes),
                FALSE
            );
            assert_eq!(last_error(), RPC_S_SERVER_UNAVAILABLE);
            WTSCloseServer(h_remote);
        }
    }

    #[test]
    fn query_session_information_w_and_a() {
        unsafe {
            // Null checks -> ERROR_INVALID_USER_BUFFER
            let mut bytes = 0u32;
            assert_eq!(
                WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_USER_NAME, std::ptr::null_mut(), &mut bytes),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_USER_BUFFER);

            let mut buf_w: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_USER_NAME, &mut buf_w, std::ptr::null_mut()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_USER_BUFFER);

            // UserName W + A
            assert_eq!(
                WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_USER_NAME, &mut buf_w, &mut bytes),
                TRUE
            );
            let user_w = from_wide(buf_w);
            assert!(!user_w.is_empty());
            assert_eq!(bytes as usize, (user_w.encode_utf16().count() + 1) * 2);
            WTSFreeMemory(buf_w as LPVOID);

            let mut buf_a: LPSTR = std::ptr::null_mut();
            assert_eq!(
                WTSQuerySessionInformationA(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_USER_NAME, &mut buf_a, &mut bytes),
                TRUE
            );
            let user_a = from_ansi(buf_a);
            assert_eq!(user_a, user_w);
            assert_eq!(bytes as usize, user_a.len() + 1);
            WTSFreeMemory(buf_a as LPVOID);

            // DomainName W + A
            assert_eq!(
                WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_DOMAIN_NAME, &mut buf_w, &mut bytes),
                TRUE
            );
            let dom_w = from_wide(buf_w);
            assert!(!dom_w.is_empty());
            WTSFreeMemory(buf_w as LPVOID);

            assert_eq!(
                WTSQuerySessionInformationA(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_DOMAIN_NAME, &mut buf_a, &mut bytes),
                TRUE
            );
            assert_eq!(from_ansi(buf_a), dom_w);
            WTSFreeMemory(buf_a as LPVOID);

            // ClientProtocolType (u16 = 0) and IsRemoteSession (u8 = 0)
            assert_eq!(
                WTSQuerySessionInformationA(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_CLIENT_PROTOCOL_TYPE, &mut buf_a, &mut bytes),
                TRUE
            );
            assert_eq!(bytes, 2);
            assert_eq!(std::ptr::read_unaligned(buf_a as *const u16), 0);
            WTSFreeMemory(buf_a as LPVOID);

            assert_eq!(
                WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_IS_REMOTE_SESSION, &mut buf_w, &mut bytes),
                TRUE
            );
            assert_eq!(bytes, 1);
            assert_eq!(std::ptr::read_unaligned(buf_w as *const u8), 0);
            WTSFreeMemory(buf_w as LPVOID);

            // WTSSessionInfo W + A
            let t1 = now_filetime() as i64;
            assert_eq!(
                WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSION_INFO, &mut buf_w, &mut bytes),
                TRUE
            );
            let t2 = now_filetime() as i64;
            assert_eq!(bytes as usize, std::mem::size_of::<WTSINFOW>());
            let info_w = std::ptr::read_unaligned(buf_w as *const WTSINFOW);
            assert_eq!(info_w.State, WTS_ACTIVE);
            assert_eq!(info_w.SessionId, 1);
            assert_eq!(from_wide(info_w.WinStationName.as_ptr()), "Console");
            assert!(t1 <= info_w.CurrentTime && info_w.CurrentTime <= t2);
            WTSFreeMemory(buf_w as LPVOID);

            assert_eq!(
                WTSQuerySessionInformationA(WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSION_INFO, &mut buf_a, &mut bytes),
                TRUE
            );
            assert_eq!(bytes as usize, std::mem::size_of::<WTSINFOA>());
            let info_a = std::ptr::read_unaligned(buf_a as *const WTSINFOA);
            assert_eq!(info_a.State, WTS_ACTIVE);
            assert_eq!(from_ansi(info_a.WinStationName.as_ptr()), "Console");
            WTSFreeMemory(buf_a as LPVOID);

            // Unknown session ID fails honestly
            assert_eq!(
                WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, 9999, WTS_CONNECT_STATE, &mut buf_w, &mut bytes),
                FALSE
            );
            assert_eq!(last_error(), ERROR_CTX_WINSTATION_NOT_FOUND);
        }
    }

    #[test]
    fn enumerate_sessions_and_processes() {
        unsafe {
            let mut sess_w: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
            let mut count = 0u32;
            assert_eq!(WTSEnumerateSessionsW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut sess_w, &mut count), TRUE);
            assert_eq!(count, 2);
            let s0 = std::ptr::read_unaligned(sess_w);
            let s1 = std::ptr::read_unaligned(sess_w.add(1));
            assert_eq!(s0.SessionId, 0);
            assert_eq!(s0.State, WTS_DISCONNECTED);
            assert_eq!(from_wide(s0.pWinStationName), "Services");
            assert_eq!(s1.SessionId, 1);
            assert_eq!(s1.State, WTS_ACTIVE);
            assert_eq!(from_wide(s1.pWinStationName), "Console");
            WTSFreeMemory(sess_w as LPVOID);

            let mut sess_a: *mut WTS_SESSION_INFOA = std::ptr::null_mut();
            assert_eq!(WTSEnumerateSessionsA(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut sess_a, &mut count), TRUE);
            assert_eq!(count, 2);
            assert_eq!(from_ansi((*sess_a).pWinStationName), "Services");
            assert_eq!(from_ansi((*sess_a.add(1)).pWinStationName), "Console");
            WTSFreeMemory(sess_a as LPVOID);

            // Invalid version/reserved
            assert_eq!(WTSEnumerateProcessesW(WTS_CURRENT_SERVER_HANDLE, 1, 1, std::ptr::null_mut(), &mut count), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            let mut proc_w: *mut WTS_PROCESS_INFOW = std::ptr::null_mut();
            assert_eq!(WTSEnumerateProcessesW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut proc_w, &mut count), TRUE);
            assert_eq!(last_error(), 0);
            assert_eq!(count, 1);
            let p0 = std::ptr::read_unaligned(proc_w);
            assert_eq!(p0.SessionId, 1);
            assert_eq!(p0.ProcessId, crate::kernel32::process::GetCurrentProcessId());
            assert!(!from_wide(p0.pProcessName).is_empty());
            assert!(!p0.pUserSid.is_null());
            assert_eq!(WTSFreeMemoryExW(WTS_TYPE_PROCESS_INFO_LEVEL0, proc_w as LPVOID, count), TRUE);

            let mut proc_a: *mut WTS_PROCESS_INFOA = std::ptr::null_mut();
            assert_eq!(WTSEnumerateProcessesA(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut proc_a, &mut count), TRUE);
            assert_eq!(count, 1);
            assert!(!from_ansi((*proc_a).pProcessName).is_empty());
            assert_eq!(WTSFreeMemoryExA(WTS_TYPE_PROCESS_INFO_LEVEL0, proc_a as LPVOID, count), TRUE);

            // Ex level 1 sessions & processes
            let mut level = 1u32;
            let mut sess1_w: *mut WTS_SESSION_INFO_1W = std::ptr::null_mut();
            assert_eq!(WTSEnumerateSessionsExW(WTS_CURRENT_SERVER_HANDLE, &mut level, 0, &mut sess1_w, &mut count), TRUE);
            assert_eq!(count, 2);
            assert_eq!(from_wide((*sess1_w.add(1)).pSessionName), "Console");
            assert_eq!(WTSFreeMemoryExW(WTS_TYPE_SESSION_INFO_LEVEL1, sess1_w as LPVOID, count), TRUE);

            let mut proc1_w: LPWSTR = std::ptr::null_mut();
            assert_eq!(WTSEnumerateProcessesExW(WTS_CURRENT_SERVER_HANDLE, &mut level, WTS_ANY_SESSION, &mut proc1_w, &mut count), TRUE);
            assert_eq!(count, 1);
            let ex = std::ptr::read_unaligned(proc1_w as *const WTS_PROCESS_INFO_EXW);
            assert!(ex.NumberOfThreads >= 1);
            assert_eq!(WTSFreeMemoryExW(WTS_TYPE_PROCESS_INFO_LEVEL1, proc1_w as LPVOID, count), TRUE);
        }
    }

    #[test]
    fn session_notifications_and_user_token() {
        unsafe {
            assert_eq!(WTSRegisterSessionNotification(std::ptr::null_mut(), NOTIFY_FOR_THIS_SESSION), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_WINDOW_HANDLE);

            let fake_hwnd = 0x1234_5678usize as HWND;
            assert_eq!(WTSRegisterSessionNotification(fake_hwnd, 99), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            assert_eq!(WTSRegisterSessionNotification(fake_hwnd, NOTIFY_FOR_THIS_SESSION), TRUE);
            assert_eq!(WTSUnRegisterSessionNotification(fake_hwnd), TRUE);
            assert_eq!(WTSUnRegisterSessionNotification(fake_hwnd), FALSE);
            assert_eq!(last_error(), ERROR_NOT_FOUND);

            // User token
            assert_eq!(WTSQueryUserToken(WTS_CURRENT_SESSION, std::ptr::null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            let mut tok: HANDLE = std::ptr::null_mut();
            assert_eq!(WTSQueryUserToken(WTS_CURRENT_SESSION, &mut tok), TRUE);
            assert!(!tok.is_null());
            assert!(crate::handles::close(tok));

            assert_eq!(WTSQueryUserToken(42, &mut tok), FALSE);
            assert_eq!(last_error(), ERROR_NO_TOKEN);
        }
    }

    #[test]
    fn set_session_information_w_and_a_roundtrip() {
        for (name, expected) in [
            ("WTSSetSessionInformationW", WTSSetSessionInformationW as *const ()),
            ("WTSSetSessionInformationA", WTSSetSessionInformationA as *const ()),
        ] {
            let ptr = crate::lookup("wtsapi32.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }

        unsafe {
            // Negative checks: null buffer, zero length, unknown session, invalid/remote server, read-only class
            assert_eq!(
                WTSSetSessionInformationW(
                    WTS_CURRENT_SERVER_HANDLE,
                    WTS_CURRENT_SESSION,
                    WTS_INITIAL_PROGRAM,
                    std::ptr::null_mut(),
                    4,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_USER_BUFFER);

            let prog_w = to_wide_z("C:\\App\\launcher.exe");
            assert_eq!(
                WTSSetSessionInformationW(
                    WTS_CURRENT_SERVER_HANDLE,
                    WTS_CURRENT_SESSION,
                    WTS_INITIAL_PROGRAM,
                    prog_w.as_ptr() as LPWSTR,
                    0,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            assert_eq!(
                WTSSetSessionInformationW(
                    WTS_CURRENT_SERVER_HANDLE,
                    9999,
                    WTS_INITIAL_PROGRAM,
                    prog_w.as_ptr() as LPWSTR,
                    (prog_w.len() * 2) as u32,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_CTX_WINSTATION_NOT_FOUND);

            let mut dummy_sid = 1u32;
            assert_eq!(
                WTSSetSessionInformationW(
                    WTS_CURRENT_SERVER_HANDLE,
                    WTS_CURRENT_SESSION,
                    WTS_SESSION_ID,
                    (&mut dummy_sid as *mut u32).cast(),
                    4,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_NOT_SUPPORTED);

            let h_remote = WTSOpenServerA(c"remote-set.invalid".as_ptr() as LPSTR);
            assert!(!h_remote.is_null());
            assert_eq!(
                WTSSetSessionInformationW(
                    h_remote,
                    WTS_CURRENT_SESSION,
                    WTS_INITIAL_PROGRAM,
                    prog_w.as_ptr() as LPWSTR,
                    (prog_w.len() * 2) as u32,
                ),
                FALSE
            );
            assert_eq!(last_error(), RPC_S_SERVER_UNAVAILABLE);
            WTSCloseServer(h_remote);

            // Set InitialProgram via W (unaligned buffer) and read back via W and A.
            let mut odd_prog = vec![0xA5u8; prog_w.len() * 2 + 2];
            std::ptr::copy_nonoverlapping(
                prog_w.as_ptr() as *const u8,
                odd_prog.as_mut_ptr().add(1),
                prog_w.len() * 2,
            );
            assert_eq!(
                WTSSetSessionInformationW(
                    WTS_CURRENT_SERVER_HANDLE,
                    WTS_CURRENT_SESSION,
                    WTS_INITIAL_PROGRAM,
                    odd_prog.as_mut_ptr().add(1).cast(),
                    (prog_w.len() * 2) as u32,
                ),
                TRUE
            );

            let mut buf_w: LPWSTR = std::ptr::null_mut();
            let mut bytes = 0u32;
            assert_eq!(
                WTSQuerySessionInformationW(
                    WTS_CURRENT_SERVER_HANDLE,
                    WTS_CURRENT_SESSION,
                    WTS_INITIAL_PROGRAM,
                    &mut buf_w,
                    &mut bytes,
                ),
                TRUE
            );
            assert_eq!(from_wide(buf_w), "C:\\App\\launcher.exe");
            WTSFreeMemory(buf_w as LPVOID);

            let mut buf_a: LPSTR = std::ptr::null_mut();
            assert_eq!(
                WTSQuerySessionInformationA(
                    WTS_CURRENT_SERVER_HANDLE,
                    WTS_CURRENT_SESSION,
                    WTS_INITIAL_PROGRAM,
                    &mut buf_a,
                    &mut bytes,
                ),
                TRUE
            );
            assert_eq!(from_ansi(buf_a), "C:\\App\\launcher.exe");
            WTSFreeMemory(buf_a as LPVOID);

            // Set WorkingDirectory via A and read back via W.
            let wd_a = b"C:\\WorkDir\0";
            assert_eq!(
                WTSSetSessionInformationA(
                    WTS_CURRENT_SERVER_HANDLE,
                    WTS_CURRENT_SESSION,
                    WTS_WORKING_DIRECTORY,
                    wd_a.as_ptr() as LPSTR,
                    wd_a.len() as u32,
                ),
                TRUE
            );
            assert_eq!(
                WTSQuerySessionInformationW(
                    WTS_CURRENT_SERVER_HANDLE,
                    WTS_CURRENT_SESSION,
                    WTS_WORKING_DIRECTORY,
                    &mut buf_w,
                    &mut bytes,
                ),
                TRUE
            );
            assert_eq!(from_wide(buf_w), "C:\\WorkDir");
            WTSFreeMemory(buf_w as LPVOID);

            // Set WTSClientDisplay (unaligned) and read back.
            let disp = WTS_CLIENT_DISPLAY {
                HorizontalResolution: 1920,
                VerticalResolution: 1080,
                ColorDepth: 32,
            };
            let mut odd_disp = [0u8; 16];
            std::ptr::write_unaligned(odd_disp.as_mut_ptr().add(1).cast(), disp);
            assert_eq!(
                WTSSetSessionInformationA(
                    WTS_CURRENT_SERVER_HANDLE,
                    WTS_CURRENT_SESSION,
                    WTS_CLIENT_DISPLAY,
                    odd_disp.as_mut_ptr().add(1),
                    std::mem::size_of::<WTS_CLIENT_DISPLAY>() as u32,
                ),
                TRUE
            );
            assert_eq!(
                WTSQuerySessionInformationW(
                    WTS_CURRENT_SERVER_HANDLE,
                    WTS_CURRENT_SESSION,
                    WTS_CLIENT_DISPLAY,
                    &mut buf_w,
                    &mut bytes,
                ),
                TRUE
            );
            assert_eq!(bytes as usize, std::mem::size_of::<WTS_CLIENT_DISPLAY>());
            let got_disp = std::ptr::read_unaligned(buf_w as *const WTS_CLIENT_DISPLAY);
            assert_eq!(got_disp.HorizontalResolution, 1920);
            assert_eq!(got_disp.VerticalResolution, 1080);
            assert_eq!(got_disp.ColorDepth, 32);
            WTSFreeMemory(buf_w as LPVOID);

            // Set WTSConfigInfo via W and query via A & W.
            let mut cfg_w: WTSCONFIGINFOW = std::mem::zeroed();
            cfg_w.version = 1;
            cfg_w.fConnectClientDrivesAtLogon = 1;
            cfg_w.ShadowSettings = 2;
            cfg_w.ApplicationName = copy_wide_fixed("StudioApp");
            cfg_w.WorkDirectory = copy_wide_fixed("C:\\Studio");
            cfg_w.InitialProgram = copy_wide_fixed("C:\\Studio\\app.exe");
            assert_eq!(
                WTSSetSessionInformationW(
                    WTS_CURRENT_SERVER_HANDLE,
                    WTS_CURRENT_SESSION,
                    WTS_CONFIG_INFO,
                    (&mut cfg_w as *mut WTSCONFIGINFOW).cast(),
                    std::mem::size_of::<WTSCONFIGINFOW>() as u32,
                ),
                TRUE
            );
            assert_eq!(
                WTSQuerySessionInformationA(
                    WTS_CURRENT_SERVER_HANDLE,
                    WTS_CURRENT_SESSION,
                    WTS_CONFIG_INFO,
                    &mut buf_a,
                    &mut bytes,
                ),
                TRUE
            );
            assert_eq!(bytes as usize, std::mem::size_of::<WTSCONFIGINFOA>());
            let got_cfg_a = std::ptr::read_unaligned(buf_a as *const WTSCONFIGINFOA);
            assert_eq!(got_cfg_a.version, 1);
            assert_eq!(got_cfg_a.fConnectClientDrivesAtLogon, 1);
            assert_eq!(got_cfg_a.ShadowSettings, 2);
            assert_eq!(decode_ansi_slice(&got_cfg_a.ApplicationName), "StudioApp");
            assert_eq!(decode_ansi_slice(&got_cfg_a.WorkDirectory), "C:\\Studio");
            assert_eq!(decode_ansi_slice(&got_cfg_a.InitialProgram), "C:\\Studio\\app.exe");
            WTSFreeMemory(buf_a as LPVOID);

            // Reset session props to empty defaults so other tests observe clean initial state.
            let empty_w = [0u16; 1];
            for cls in [WTS_INITIAL_PROGRAM, WTS_APPLICATION_NAME, WTS_WORKING_DIRECTORY] {
                assert_eq!(
                    WTSSetSessionInformationW(
                        WTS_CURRENT_SERVER_HANDLE,
                        WTS_CURRENT_SESSION,
                        cls,
                        empty_w.as_ptr() as LPWSTR,
                        2,
                    ),
                    TRUE
                );
            }
            let zero_disp = WTS_CLIENT_DISPLAY {
                HorizontalResolution: 0,
                VerticalResolution: 0,
                ColorDepth: 0,
            };
            assert_eq!(
                WTSSetSessionInformationW(
                    WTS_CURRENT_SERVER_HANDLE,
                    WTS_CURRENT_SESSION,
                    WTS_CLIENT_DISPLAY,
                    (&zero_disp as *const WTS_CLIENT_DISPLAY).cast_mut().cast(),
                    std::mem::size_of::<WTS_CLIENT_DISPLAY>() as u32,
                ),
                TRUE
            );
        }
    }
}
