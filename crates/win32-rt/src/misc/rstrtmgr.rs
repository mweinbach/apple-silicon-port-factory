// Ported from Wine 11.23 dlls/rstrtmgr/ (LGPL-2.1-or-later)
//! `rstrtmgr.dll`: Windows Restart Manager API.
//!
//! Implements full stateful Restart Manager sessions (`RmStartSession`, `RmJoinSession`,
//! `RmEndSession`), resource registration (`RmRegisterResources`), filter management
//! (`RmAddFilter`, `RmRemoveFilter`, `RmGetFilterList`), affected-process reporting with exact
//! `RM_PROCESS_INFO` layout and `ERROR_MORE_DATA` buffering (`RmGetList`), cancellation
//! (`RmCancelCurrentTask`), and guest status callback dispatch (`RmShutdown`, `RmRestart`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::strings::from_wide;
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (restartmanager.h, Win64)
// ---------------------------------------------------------------------------

pub const RM_SESSION_KEY_LEN: usize = 16;
pub const CCH_RM_SESSION_KEY: usize = RM_SESSION_KEY_LEN * 2; // 32 hex chars (33 with NUL)
pub const CCH_RM_MAX_APP_NAME: usize = 255;
pub const CCH_RM_MAX_SVC_NAME: usize = 63;

pub const RM_MAX_SESSIONS: usize = 64;

// Win32 error codes used by Restart Manager
const ERROR_SEM_NOT_FOUND: u32 = 187;
const ERROR_MAX_SESSIONS_REACHED: u32 = 353;
const ERROR_CANCELLED: u32 = 1223;

// RM_APP_TYPE
pub const RM_UNKNOWN_APP: u32 = 0;
pub const RM_MAIN_WINDOW: u32 = 1;
pub const RM_OTHER_WINDOW: u32 = 2;
pub const RM_SERVICE: u32 = 3;
pub const RM_EXPLORER: u32 = 4;
pub const RM_CONSOLE: u32 = 5;
pub const RM_CRITICAL: u32 = 1000;

// RM_APP_STATUS
pub const RM_STATUS_UNKNOWN: u32 = 0x0;
pub const RM_STATUS_RUNNING: u32 = 0x1;
pub const RM_STATUS_STOPPED: u32 = 0x2;
pub const RM_STATUS_STOPPED_OTHER: u32 = 0x4;
pub const RM_STATUS_RESTARTED: u32 = 0x8;
pub const RM_STATUS_ERROR_ON_STOP: u32 = 0x10;
pub const RM_STATUS_ERROR_ON_RESTART: u32 = 0x20;
pub const RM_STATUS_SHUTDOWN_MASKED: u32 = 0x40;
pub const RM_STATUS_RESTART_MASKED: u32 = 0x80;

// RM_REBOOT_REASON
pub const RM_REBOOT_REASON_NONE: u32 = 0x0000;
pub const RM_REBOOT_REASON_PERMISSION_DENIED: u32 = 0x0001;
pub const RM_REBOOT_REASON_SESSION_MISMATCH: u32 = 0x0002;
pub const RM_REBOOT_REASON_CRITICAL_PROCESS: u32 = 0x0004;
pub const RM_REBOOT_REASON_CRITICAL_SERVICE: u32 = 0x0008;
pub const RM_REBOOT_REASON_DETECTED_SELF: u32 = 0x0010;

// RM_FILTER_ACTION
pub const RM_INVALID_FILTER_ACTION: u32 = 0x0000;
pub const RM_NO_RESTART: u32 = 0x0001;
pub const RM_NO_SHUTDOWN: u32 = 0x0002;

// RM_FILTER_TRIGGER
pub const RM_FILTER_TRIGGER_INVALID: u32 = 0;
pub const RM_FILTER_TRIGGER_FILE: u32 = 1;
pub const RM_FILTER_TRIGGER_PROCESS: u32 = 2;
pub const RM_FILTER_TRIGGER_SERVICE: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct RM_UNIQUE_PROCESS {
    pub dwProcessId: u32,
    pub ProcessStartTime: FILETIME,
}
impl PartialEq for RM_UNIQUE_PROCESS {
    fn eq(&self, other: &Self) -> bool {
        self.dwProcessId == other.dwProcessId
            && self.ProcessStartTime.to_u64() == other.ProcessStartTime.to_u64()
    }
}
impl Eq for RM_UNIQUE_PROCESS {}
const _: () = assert!(std::mem::size_of::<RM_UNIQUE_PROCESS>() == 12);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RM_PROCESS_INFO {
    pub Process: RM_UNIQUE_PROCESS,
    pub strAppName: [u16; CCH_RM_MAX_APP_NAME + 1],
    pub strServiceShortName: [u16; CCH_RM_MAX_SVC_NAME + 1],
    pub ApplicationType: u32,
    pub AppStatus: u32,
    pub TSSessionID: u32,
    pub bRestartable: BOOL,
}
const _: () = assert!(std::mem::size_of::<RM_PROCESS_INFO>() == 668);

#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct RM_FILTER_INFO {
    pub FilterAction: u32,
    pub FilterTrigger: u32,
    pub cbNextOffset: u32,
    pub _pad0: u32,
    pub payload: [u8; 16], // union { LPWSTR strFilename; RM_UNIQUE_PROCESS Process; LPWSTR strServiceShortName; }
}
const _: () = assert!(std::mem::size_of::<RM_FILTER_INFO>() == 32);
const _: () = assert!(std::mem::offset_of!(RM_FILTER_INFO, payload) == 16);

// ---------------------------------------------------------------------------
// Internal Restart Manager session state
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
enum RmFilterTarget {
    File(String),
    Process(u32, u64),
    Service(String),
}

#[derive(Clone, Debug)]
struct RmFilterEntry {
    target: RmFilterTarget,
    action: u32,
}

#[derive(Default)]
struct RmSessionData {
    key: String,
    files: Vec<String>,
    processes: Vec<RM_UNIQUE_PROCESS>,
    services: Vec<String>,
    filters: Vec<RmFilterEntry>,
    shutdown_done: bool,
    cancelled: AtomicBool,
}

struct RmHandleEntry {
    data: Arc<Mutex<RmSessionData>>,
    is_primary: bool,
}

#[derive(Default)]
struct RmState {
    handles: HashMap<u32, RmHandleEntry>,
    by_key: HashMap<String, Arc<Mutex<RmSessionData>>>,
}

static NEXT_SESSION_HANDLE: AtomicU32 = AtomicU32::new(1);

fn rm_state() -> &'static Mutex<RmState> {
    static STATE: OnceLock<Mutex<RmState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(RmState::default()))
}

fn generate_session_key() -> String {
    let g = crate::misc::new_guid();
    let mut s = String::with_capacity(CCH_RM_SESSION_KEY);
    for b in g {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02X}");
    }
    s
}

fn write_wide_fixed<const N: usize>(src: &str) -> [u16; N] {
    let mut out = [0u16; N];
    if N == 0 {
        return out;
    }
    for (i, ch) in src.encode_utf16().take(N - 1).enumerate() {
        out[i] = ch;
    }
    out
}

fn get_session(handle: u32) -> Option<Arc<Mutex<RmSessionData>>> {
    let st = rm_state().lock().unwrap_or_else(|e| e.into_inner());
    st.handles.get(&handle).map(|e| Arc::clone(&e.data))
}

unsafe fn parse_filter_target(
    filename: LPCWSTR,
    process: *const RM_UNIQUE_PROCESS,
    service: LPCWSTR,
) -> Result<RmFilterTarget, u32> {
    let count = (!filename.is_null()) as u8 + (!process.is_null()) as u8 + (!service.is_null()) as u8;
    if count != 1 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !filename.is_null() {
        let s = from_wide(filename);
        if s.is_empty() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        Ok(RmFilterTarget::File(s))
    } else if !process.is_null() {
        let p = std::ptr::read_unaligned(process);
        Ok(RmFilterTarget::Process(p.dwProcessId, p.ProcessStartTime.to_u64()))
    } else {
        let s = from_wide(service);
        if s.is_empty() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        Ok(RmFilterTarget::Service(s))
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RmStartSession(
    pSessionHandle: *mut u32,
    dwSessionFlags: u32,
    strSessionKey: LPWSTR,
) -> u32 {
    if pSessionHandle.is_null() || strSessionKey.is_null() || dwSessionFlags != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let mut st = rm_state().lock().unwrap_or_else(|e| e.into_inner());
    let primary_count = st.handles.values().filter(|e| e.is_primary).count();
    if primary_count >= RM_MAX_SESSIONS {
        return ERROR_MAX_SESSIONS_REACHED;
    }

    let key = generate_session_key();
    let handle = NEXT_SESSION_HANDLE.fetch_add(1, Ordering::Relaxed);
    let data = Arc::new(Mutex::new(RmSessionData {
        key: key.clone(),
        ..Default::default()
    }));
    st.by_key.insert(key.to_ascii_uppercase(), Arc::clone(&data));
    st.handles.insert(handle, RmHandleEntry { data, is_primary: true });
    drop(st);

    for (i, ch) in key.encode_utf16().enumerate() {
        std::ptr::write_unaligned(strSessionKey.add(i), ch);
    }
    std::ptr::write_unaligned(strSessionKey.add(CCH_RM_SESSION_KEY), 0);
    std::ptr::write_unaligned(pSessionHandle, handle);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RmJoinSession(
    pSessionHandle: *mut u32,
    strSessionKey: LPCWSTR,
) -> u32 {
    if pSessionHandle.is_null() || strSessionKey.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let key = from_wide(strSessionKey);
    if key.len() != CCH_RM_SESSION_KEY {
        return ERROR_INVALID_PARAMETER;
    }
    let mut st = rm_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(data) = st.by_key.get(&key.to_ascii_uppercase()).cloned() else {
        return ERROR_SEM_NOT_FOUND;
    };
    let handle = NEXT_SESSION_HANDLE.fetch_add(1, Ordering::Relaxed);
    st.handles.insert(handle, RmHandleEntry { data, is_primary: false });
    drop(st);

    std::ptr::write_unaligned(pSessionHandle, handle);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RmEndSession(dwSessionHandle: u32) -> u32 {
    let mut st = rm_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = st.handles.remove(&dwSessionHandle) else {
        return ERROR_INVALID_HANDLE;
    };
    if entry.is_primary {
        let key = entry.data.lock().unwrap_or_else(|e| e.into_inner()).key.clone();
        st.by_key.remove(&key.to_ascii_uppercase());
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RmRegisterResources(
    dwSessionHandle: u32,
    nFiles: u32,
    rgsFileNames: *const LPCWSTR,
    nApplications: u32,
    rgApplications: *const RM_UNIQUE_PROCESS,
    nServices: u32,
    rgsServiceNames: *const LPCWSTR,
) -> u32 {
    let Some(session) = get_session(dwSessionHandle) else {
        return ERROR_INVALID_HANDLE;
    };
    if (nFiles > 0 && rgsFileNames.is_null())
        || (nApplications > 0 && rgApplications.is_null())
        || (nServices > 0 && rgsServiceNames.is_null())
    {
        return ERROR_INVALID_PARAMETER;
    }

    let mut new_files = Vec::with_capacity(nFiles as usize);
    for i in 0..nFiles as usize {
        let p = std::ptr::read_unaligned(rgsFileNames.add(i));
        if p.is_null() {
            return ERROR_INVALID_PARAMETER;
        }
        new_files.push(from_wide(p));
    }

    let mut new_procs = Vec::with_capacity(nApplications as usize);
    for i in 0..nApplications as usize {
        new_procs.push(std::ptr::read_unaligned(rgApplications.add(i)));
    }

    let mut new_svcs = Vec::with_capacity(nServices as usize);
    for i in 0..nServices as usize {
        let p = std::ptr::read_unaligned(rgsServiceNames.add(i));
        if p.is_null() {
            return ERROR_INVALID_PARAMETER;
        }
        new_svcs.push(from_wide(p));
    }

    let mut data = session.lock().unwrap_or_else(|e| e.into_inner());
    for f in new_files {
        if !data.files.iter().any(|e| e.eq_ignore_ascii_case(&f)) {
            data.files.push(f);
        }
    }
    for p in new_procs {
        if !data.processes.contains(&p) {
            data.processes.push(p);
        }
    }
    for s in new_svcs {
        if !data.services.iter().any(|e| e.eq_ignore_ascii_case(&s)) {
            data.services.push(s);
        }
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RmGetList(
    dwSessionHandle: u32,
    pnProcInfoNeeded: *mut u32,
    pnProcInfo: *mut u32,
    rgAffectedApps: *mut RM_PROCESS_INFO,
    lpdwRebootReasons: *mut u32,
) -> u32 {
    if pnProcInfoNeeded.is_null() || pnProcInfo.is_null() || lpdwRebootReasons.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(session) = get_session(dwSessionHandle) else {
        return ERROR_INVALID_HANDLE;
    };
    let data = session.lock().unwrap_or_else(|e| e.into_inner());
    let self_pid = crate::kernel32::process::GetCurrentProcessId();
    let self_sid = crate::kernel32::process::WTSGetActiveConsoleSessionId();

    let mut reboot_reasons = RM_REBOOT_REASON_NONE;
    let mut affected: Vec<RM_PROCESS_INFO> = Vec::new();

    for &proc_entry in &data.processes {
        let mut status = if data.shutdown_done { RM_STATUS_STOPPED } else { RM_STATUS_RUNNING };
        for flt in &data.filters {
            if let RmFilterTarget::Process(pid, ts) = flt.target {
                if pid == proc_entry.dwProcessId && ts == proc_entry.ProcessStartTime.to_u64() {
                    if flt.action == RM_NO_SHUTDOWN {
                        status |= RM_STATUS_SHUTDOWN_MASKED;
                    } else if flt.action == RM_NO_RESTART {
                        status |= RM_STATUS_RESTART_MASKED;
                    }
                }
            }
        }
        let is_self = proc_entry.dwProcessId == self_pid;
        if is_self {
            reboot_reasons |= RM_REBOOT_REASON_DETECTED_SELF;
        }
        let app_name = if is_self {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
                .unwrap_or_else(|| "CurrentProcess".to_string())
        } else {
            format!("Process {}", proc_entry.dwProcessId)
        };
        affected.push(RM_PROCESS_INFO {
            Process: proc_entry,
            strAppName: write_wide_fixed(&app_name),
            strServiceShortName: [0u16; CCH_RM_MAX_SVC_NAME + 1],
            ApplicationType: if is_self { RM_MAIN_WINDOW } else { RM_UNKNOWN_APP },
            AppStatus: status,
            TSSessionID: self_sid,
            bRestartable: TRUE,
        });
    }
    drop(data);

    let needed = affected.len() as u32;
    let capacity = std::ptr::read_unaligned(pnProcInfo);
    std::ptr::write_unaligned(pnProcInfoNeeded, needed);
    std::ptr::write_unaligned(lpdwRebootReasons, reboot_reasons);

    if needed == 0 {
        std::ptr::write_unaligned(pnProcInfo, 0);
        return ERROR_SUCCESS;
    }
    if rgAffectedApps.is_null() || capacity < needed {
        std::ptr::write_unaligned(pnProcInfo, 0);
        return ERROR_MORE_DATA;
    }

    for (i, item) in affected.into_iter().enumerate() {
        std::ptr::write_unaligned(rgAffectedApps.add(i), item);
    }
    std::ptr::write_unaligned(pnProcInfo, needed);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RmShutdown(
    dwSessionHandle: u32,
    _lActionFlags: u32,
    fnStatus: LPVOID,
) -> u32 {
    let Some(session) = get_session(dwSessionHandle) else {
        return ERROR_INVALID_HANDLE;
    };
    {
        let mut data = session.lock().unwrap_or_else(|e| e.into_inner());
        if data.cancelled.swap(false, Ordering::AcqRel) {
            return ERROR_CANCELLED;
        }
        data.shutdown_done = true;
    }
    if !fnStatus.is_null() {
        crate::call_guest8(fnStatus as usize, 0, 0, 0, 0, 0, 0, 0, 0);
        crate::call_guest8(fnStatus as usize, 100, 0, 0, 0, 0, 0, 0, 0);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RmRestart(
    dwSessionHandle: u32,
    dwRestartFlags: u32,
    fnStatus: LPVOID,
) -> u32 {
    if dwRestartFlags != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(session) = get_session(dwSessionHandle) else {
        return ERROR_INVALID_HANDLE;
    };
    {
        let mut data = session.lock().unwrap_or_else(|e| e.into_inner());
        if data.cancelled.swap(false, Ordering::AcqRel) {
            return ERROR_CANCELLED;
        }
        data.shutdown_done = false;
    }
    if !fnStatus.is_null() {
        crate::call_guest8(fnStatus as usize, 0, 0, 0, 0, 0, 0, 0, 0);
        crate::call_guest8(fnStatus as usize, 100, 0, 0, 0, 0, 0, 0, 0);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RmCancelCurrentTask(dwSessionHandle: u32) -> u32 {
    let Some(session) = get_session(dwSessionHandle) else {
        return ERROR_INVALID_HANDLE;
    };
    let data = session.lock().unwrap_or_else(|e| e.into_inner());
    data.cancelled.store(true, Ordering::Release);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RmAddFilter(
    dwSessionHandle: u32,
    strModuleName: LPCWSTR,
    pProcess: *const RM_UNIQUE_PROCESS,
    strServiceShortName: LPCWSTR,
    FilterAction: u32,
) -> u32 {
    if FilterAction != RM_NO_RESTART && FilterAction != RM_NO_SHUTDOWN {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(session) = get_session(dwSessionHandle) else {
        return ERROR_INVALID_HANDLE;
    };
    let target = match parse_filter_target(strModuleName, pProcess, strServiceShortName) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let mut data = session.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = data.filters.iter_mut().find(|f| f.target == target) {
        existing.action = FilterAction;
    } else {
        data.filters.push(RmFilterEntry { target, action: FilterAction });
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RmRemoveFilter(
    dwSessionHandle: u32,
    strModuleName: LPCWSTR,
    pProcess: *const RM_UNIQUE_PROCESS,
    strServiceShortName: LPCWSTR,
) -> u32 {
    let Some(session) = get_session(dwSessionHandle) else {
        return ERROR_INVALID_HANDLE;
    };
    let target = match parse_filter_target(strModuleName, pProcess, strServiceShortName) {
        Ok(t) => t,
        Err(e) => return e,
    };
    let mut data = session.lock().unwrap_or_else(|e| e.into_inner());
    data.filters.retain(|f| f.target != target);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RmGetFilterList(
    dwSessionHandle: u32,
    pbFilterBuf: *mut u8,
    cbFilterBuf: u32,
    cbFilterBufNeeded: *mut u32,
) -> u32 {
    if cbFilterBufNeeded.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(session) = get_session(dwSessionHandle) else {
        return ERROR_INVALID_HANDLE;
    };
    let filters = session.lock().unwrap_or_else(|e| e.into_inner()).filters.clone();

    let mut needed = 0usize;
    let info_sz = std::mem::size_of::<RM_FILTER_INFO>();
    for f in &filters {
        let extra = match &f.target {
            RmFilterTarget::File(s) | RmFilterTarget::Service(s) => (s.encode_utf16().count() + 1) * 2,
            RmFilterTarget::Process(_, _) => 0,
        };
        let entry_sz = (info_sz + extra + 7) & !7;
        needed += entry_sz;
    }

    std::ptr::write_unaligned(cbFilterBufNeeded, needed as u32);
    if needed == 0 {
        return ERROR_SUCCESS;
    }
    if pbFilterBuf.is_null() || (cbFilterBuf as usize) < needed {
        return ERROR_MORE_DATA;
    }

    let mut offset = 0usize;
    for (idx, f) in filters.iter().enumerate() {
        let (trigger, wide_opt) = match &f.target {
            RmFilterTarget::File(s) => (RM_FILTER_TRIGGER_FILE, Some(crate::strings::to_wide_z(s))),
            RmFilterTarget::Process(_, _) => (RM_FILTER_TRIGGER_PROCESS, None),
            RmFilterTarget::Service(s) => (RM_FILTER_TRIGGER_SERVICE, Some(crate::strings::to_wide_z(s))),
        };
        let extra = wide_opt.as_ref().map_or(0, |w| w.len() * 2);
        let entry_sz = (info_sz + extra + 7) & !7;
        let next_off = if idx + 1 < filters.len() { entry_sz as u32 } else { 0 };
        let entry_ptr = pbFilterBuf.add(offset);
        std::ptr::write_bytes(entry_ptr, 0, entry_sz);

        let mut payload = [0u8; 16];
        match (&f.target, wide_opt) {
            (RmFilterTarget::Process(pid, ft), None) => {
                let up = RM_UNIQUE_PROCESS {
                    dwProcessId: *pid,
                    ProcessStartTime: FILETIME::from_u64(*ft),
                };
                std::ptr::copy_nonoverlapping(
                    (&up as *const RM_UNIQUE_PROCESS) as *const u8,
                    payload.as_mut_ptr(),
                    std::mem::size_of::<RM_UNIQUE_PROCESS>(),
                );
            }
            (_, Some(w)) => {
                let str_dst = entry_ptr.add(info_sz);
                std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, str_dst, w.len() * 2);
                payload[..8].copy_from_slice(&(str_dst as usize as u64).to_le_bytes());
            }
            _ => {}
        }

        std::ptr::write_unaligned(
            entry_ptr as *mut RM_FILTER_INFO,
            RM_FILTER_INFO {
                FilterAction: f.action,
                FilterTrigger: trigger,
                cbNextOffset: next_off,
                _pad0: 0,
                payload,
            },
        );
        offset += entry_sz;
    }
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::sync::atomic::AtomicU32 as TestAtomicU32;

    static CALLBACK_LAST_PCT: TestAtomicU32 = TestAtomicU32::new(0);
    static CALLBACK_CALLS: TestAtomicU32 = TestAtomicU32::new(0);

    extern "C" fn test_status_cb(pct: u32) {
        CALLBACK_CALLS.fetch_add(1, Ordering::SeqCst);
        CALLBACK_LAST_PCT.store(pct, Ordering::SeqCst);
    }

    #[test]
    fn exports_present_in_rstrtmgr_table() {
        for sym in [
            "RmStartSession",
            "RmEndSession",
            "RmRegisterResources",
            "RmGetList",
            "RmShutdown",
            "RmRestart",
            "RmJoinSession",
            "RmCancelCurrentTask",
            "RmAddFilter",
            "RmRemoveFilter",
            "RmGetFilterList",
        ] {
            assert!(crate::lookup("rstrtmgr.dll", sym).is_some(), "missing rstrtmgr.dll!{sym}");
        }
    }

    #[test]
    fn session_lifecycle_join_resources_list_filters_and_callbacks() {
        unsafe {
            let mut handle = 0u32;
            let mut key = [0u16; CCH_RM_SESSION_KEY + 1];

            assert_eq!(RmStartSession(std::ptr::null_mut(), 0, key.as_mut_ptr()), ERROR_INVALID_PARAMETER);
            assert_eq!(RmStartSession(&mut handle, 1, key.as_mut_ptr()), ERROR_INVALID_PARAMETER);
            assert_eq!(RmStartSession(&mut handle, 0, key.as_mut_ptr()), ERROR_SUCCESS);
            assert_ne!(handle, 0);
            let key_str = from_wide(key.as_ptr());
            assert_eq!(key_str.len(), CCH_RM_SESSION_KEY);

            // Join the session from a secondary handle
            let mut joined = 0u32;
            let bad_key = to_wide_z("00000000000000000000000000000000");
            assert_eq!(RmJoinSession(&mut joined, bad_key.as_ptr()), ERROR_SEM_NOT_FOUND);
            assert_eq!(RmJoinSession(&mut joined, key.as_ptr()), ERROR_SUCCESS);
            assert_ne!(joined, handle);

            // Register a file + current process
            let f1 = to_wide_z("C:\\App\\update.dll");
            let files = [f1.as_ptr()];
            let my_proc = RM_UNIQUE_PROCESS {
                dwProcessId: crate::kernel32::process::GetCurrentProcessId(),
                ProcessStartTime: FILETIME::from_u64(123456),
            };
            assert_eq!(
                RmRegisterResources(handle, 1, files.as_ptr(), 1, &my_proc, 0, std::ptr::null()),
                ERROR_SUCCESS
            );

            // Add a filter on our process
            assert_eq!(
                RmAddFilter(handle, std::ptr::null(), &my_proc, std::ptr::null(), RM_NO_SHUTDOWN),
                ERROR_SUCCESS
            );

            // Query via the joined handle — first with 0 capacity -> ERROR_MORE_DATA
            let mut needed = 0u32;
            let mut count = 0u32;
            let mut reasons = 0u32;
            assert_eq!(
                RmGetList(joined, &mut needed, &mut count, std::ptr::null_mut(), &mut reasons),
                ERROR_MORE_DATA
            );
            assert_eq!(needed, 1);
            assert_eq!(count, 0);
            assert_ne!(reasons & RM_REBOOT_REASON_DETECTED_SELF, 0);

            let mut info: RM_PROCESS_INFO = std::mem::zeroed();
            count = 1;
            assert_eq!(RmGetList(joined, &mut needed, &mut count, &mut info, &mut reasons), ERROR_SUCCESS);
            assert_eq!(count, 1);
            assert_eq!(info.Process.dwProcessId, my_proc.dwProcessId);
            assert_ne!(info.AppStatus & RM_STATUS_SHUTDOWN_MASKED, 0);

            // Filter list serialization
            let mut flt_need = 0u32;
            assert_eq!(RmGetFilterList(handle, std::ptr::null_mut(), 0, &mut flt_need), ERROR_MORE_DATA);
            assert!(flt_need >= std::mem::size_of::<RM_FILTER_INFO>() as u32);
            let mut flt_buf = vec![0u8; flt_need as usize];
            assert_eq!(RmGetFilterList(handle, flt_buf.as_mut_ptr(), flt_need, &mut flt_need), ERROR_SUCCESS);
            let fi = std::ptr::read_unaligned(flt_buf.as_ptr() as *const RM_FILTER_INFO);
            assert_eq!(fi.FilterAction, RM_NO_SHUTDOWN);
            assert_eq!(fi.FilterTrigger, RM_FILTER_TRIGGER_PROCESS);

            // Cancel + Shutdown/Restart + status callback
            assert_eq!(RmCancelCurrentTask(handle), ERROR_SUCCESS);
            assert_eq!(RmShutdown(handle, 0, std::ptr::null_mut()), ERROR_CANCELLED);

            CALLBACK_CALLS.store(0, Ordering::SeqCst);
            CALLBACK_LAST_PCT.store(0, Ordering::SeqCst);
            assert_eq!(RmShutdown(handle, 0, test_status_cb as *const () as LPVOID), ERROR_SUCCESS);
            assert_eq!(CALLBACK_CALLS.load(Ordering::SeqCst), 2);
            assert_eq!(CALLBACK_LAST_PCT.load(Ordering::SeqCst), 100);
            assert_eq!(RmRestart(handle, 0, test_status_cb as *const () as LPVOID), ERROR_SUCCESS);
            assert_eq!(CALLBACK_CALLS.load(Ordering::SeqCst), 4);

            // End secondary + primary sessions
            assert_eq!(RmEndSession(joined), ERROR_SUCCESS);
            assert_eq!(RmEndSession(handle), ERROR_SUCCESS);
            assert_eq!(RmEndSession(handle), ERROR_INVALID_HANDLE);
            assert_eq!(RmJoinSession(&mut joined, key.as_ptr()), ERROR_SEM_NOT_FOUND);
        }
    }

    #[test]
    fn filter_list_win64_layout_and_odd_aligned_buffer() {
        unsafe {
            assert_eq!(std::mem::size_of::<RM_FILTER_INFO>(), 32);
            assert_eq!(std::mem::offset_of!(RM_FILTER_INFO, payload), 16);

            let mut handle = 0u32;
            let mut key = [0u16; CCH_RM_SESSION_KEY + 1];
            assert_eq!(RmStartSession(&mut handle, 0, key.as_mut_ptr()), ERROR_SUCCESS);

            let mod_name = to_wide_z("C:\\App\\module.dll");
            let svc_name = to_wide_z("MyUpdaterSvc");
            assert_eq!(
                RmAddFilter(handle, mod_name.as_ptr(), std::ptr::null(), std::ptr::null(), RM_NO_SHUTDOWN),
                ERROR_SUCCESS
            );
            assert_eq!(
                RmAddFilter(handle, std::ptr::null(), std::ptr::null(), svc_name.as_ptr(), RM_NO_RESTART),
                ERROR_SUCCESS
            );

            let mut needed = 0u32;
            assert_eq!(RmGetFilterList(handle, std::ptr::null_mut(), 0, &mut needed), ERROR_MORE_DATA);
            // Allocate +1 byte so we can pass an odd-aligned guest buffer.
            let mut raw = vec![0xAAu8; needed as usize + 1];
            let unaligned_ptr = raw.as_mut_ptr().add(1);
            assert_eq!((unaligned_ptr as usize) & 1, 1);
            assert_eq!(RmGetFilterList(handle, unaligned_ptr, needed, &mut needed), ERROR_SUCCESS);

            let fi0 = std::ptr::read_unaligned(unaligned_ptr as *const RM_FILTER_INFO);
            assert_eq!(fi0.FilterAction, RM_NO_SHUTDOWN);
            assert_eq!(fi0.FilterTrigger, RM_FILTER_TRIGGER_FILE);
            assert_eq!(fi0._pad0, 0);
            assert!(fi0.cbNextOffset >= 32);
            // The string pointer sits at offset 16 (payload[0..8]), and bytes 24..32 (payload[8..16])
            // must stay zero and not be overwritten by the appended wide string starting at offset 32.
            let str0_addr = u64::from_le_bytes(fi0.payload[0..8].try_into().unwrap()) as usize;
            assert_eq!(str0_addr, unaligned_ptr as usize + 32);
            assert_eq!(&fi0.payload[8..16], &[0u8; 8]);
            assert_eq!(from_wide(str0_addr as *const u16), "C:\\App\\module.dll");

            let entry1_ptr = unaligned_ptr.add(fi0.cbNextOffset as usize);
            let fi1 = std::ptr::read_unaligned(entry1_ptr as *const RM_FILTER_INFO);
            assert_eq!(fi1.FilterAction, RM_NO_RESTART);
            assert_eq!(fi1.FilterTrigger, RM_FILTER_TRIGGER_SERVICE);
            assert_eq!(fi1.cbNextOffset, 0);
            let str1_addr = u64::from_le_bytes(fi1.payload[0..8].try_into().unwrap()) as usize;
            assert_eq!(str1_addr, entry1_ptr as usize + 32);
            assert_eq!(&fi1.payload[8..16], &[0u8; 8]);
            assert_eq!(from_wide(str1_addr as *const u16), "MyUpdaterSvc");

            assert_eq!(RmEndSession(handle), ERROR_SUCCESS);
        }
    }
}
