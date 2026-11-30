// Ported from Wine 11.23 dlls/regapi/ (LGPL-2.1-or-later)
//! `regapi.dll`: Windows Terminal Services / Remote Desktop Services Registry Configuration API.
//!
//! Implements local server handle management (`RegOpenServerA/W`, `RegCloseServer`),
//! OS build & TS version queries (`RegBuildNumberQuery`, `RegGetTServerVersion`,
//! `RegIsTServer`, `RegIsMachineInHelpMode`, `RegIsMachinePolicyAllowHelp`,
//! `RegDenyTSConnectionsPolicy`, `RegQueryOEMId`), in-memory WinStation configuration
//! CRUD & numeric/string value store (`RegWinStationCreateA/W`, `RegWinStationDeleteA/W`,
//! `RegWinStationEnumerateA/W`, `RegWinStationQueryA/W`, `RegWinStationQueryEx`,
//! `RegWinStationQueryNumValueW`, `RegWinStationSetNumValueW`, `RegWinStationQueryValueW`,
//! `RegWinStationAccessCheck`), and the complete `regapi.spec` export surface.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::strings::{from_ansi, from_wide, to_wide};
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

const RPC_S_SERVER_UNAVAILABLE: DWORD = 1722;
const TS_VERSION_WIN10: DWORD = 0x000A_0000;

// ---------------------------------------------------------------------------
// Server Handle & In-Memory WinStation Registry Store
// ---------------------------------------------------------------------------

struct ServerHandle {
    _name: String,
}

#[derive(Clone, Default)]
struct WinStationRecord {
    name: String,
    comment: String,
    num_values: HashMap<String, DWORD>,
    str_values: HashMap<String, String>,
}

struct RegApiState {
    servers: HashMap<usize, ServerHandle>,
    winstations: BTreeMap<String, WinStationRecord>,
}

impl RegApiState {
    fn new() -> Self {
        let mut winstations = BTreeMap::new();
        let mut console = WinStationRecord {
            name: "Console".to_string(),
            comment: "Local Console".to_string(),
            num_values: HashMap::new(),
            str_values: HashMap::new(),
        };
        console.num_values.insert("fenablewinstation".to_string(), 1);
        console.num_values.insert("maxinstancecount".to_string(), 1);
        winstations.insert("console".to_string(), console);
        Self {
            servers: HashMap::new(),
            winstations,
        }
    }

    fn is_valid_server(&self, h: HANDLE) -> bool {
        h.is_null() || self.servers.contains_key(&(h as usize))
    }
}

static NEXT_SERVER_HANDLE: AtomicUsize = AtomicUsize::new(0x5247_0001);

fn state() -> &'static Mutex<RegApiState> {
    static STATE: OnceLock<Mutex<RegApiState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(RegApiState::new()))
}

fn is_local_server_name(name: &str) -> bool {
    let trimmed = name.trim().trim_start_matches('\\');
    trimmed.is_empty()
        || trimmed == "."
        || trimmed.eq_ignore_ascii_case("localhost")
        || trimmed == "127.0.0.1"
}

unsafe fn write_wide_trunc(dst: LPWSTR, cap: usize, text: &str) {
    if dst.is_null() || cap == 0 {
        return;
    }
    let units = to_wide(text);
    let n = units.len().min(cap.saturating_sub(1));
    for (i, &u) in units.iter().take(n).enumerate() {
        std::ptr::write_unaligned(dst.add(i), u);
    }
    std::ptr::write_unaligned(dst.add(n), 0);
}

unsafe fn write_ansi_trunc(dst: LPSTR, cap: usize, text: &str) {
    if dst.is_null() || cap == 0 {
        return;
    }
    let bytes = text.as_bytes();
    let n = bytes.len().min(cap.saturating_sub(1));
    if n > 0 {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, n);
    }
    std::ptr::write_unaligned(dst.add(n), 0);
}

// ---------------------------------------------------------------------------
// Server Handle & Local Query Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RegOpenServerW(pServerName: LPCWSTR) -> HANDLE {
    let name = if pServerName.is_null() {
        String::new()
    } else {
        from_wide(pServerName)
    };
    if !is_local_server_name(&name) {
        set_last_error(RPC_S_SERVER_UNAVAILABLE);
        return std::ptr::null_mut();
    }
    let h = NEXT_SERVER_HANDLE.fetch_add(1, Ordering::Relaxed);
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .servers
        .insert(h, ServerHandle { _name: name });
    h as HANDLE
}

pub unsafe extern "win64" fn RegOpenServerA(pServerName: LPCSTR) -> HANDLE {
    let name = if pServerName.is_null() {
        String::new()
    } else {
        from_ansi(pServerName)
    };
    if !is_local_server_name(&name) {
        set_last_error(RPC_S_SERVER_UNAVAILABLE);
        return std::ptr::null_mut();
    }
    let h = NEXT_SERVER_HANDLE.fetch_add(1, Ordering::Relaxed);
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .servers
        .insert(h, ServerHandle { _name: name });
    h as HANDLE
}

pub unsafe extern "win64" fn RegCloseServer(hServer: HANDLE) -> BOOL {
    if hServer.is_null() {
        return TRUE;
    }
    let removed = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .servers
        .remove(&(hServer as usize))
        .is_some();
    if removed {
        TRUE
    } else {
        set_last_error(ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn RegBuildNumberQuery(pBuildNumber: *mut DWORD) -> DWORD {
    if pBuildNumber.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(pBuildNumber, crate::teb::OS_BUILD);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegGetTServerVersion(hServer: HANDLE, pVersion: *mut DWORD) -> BOOL {
    if pVersion.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_valid_server(hServer)
    {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    std::ptr::write_unaligned(pVersion, TS_VERSION_WIN10);
    TRUE
}

pub unsafe extern "win64" fn RegIsTServer(_pServerName: LPCWSTR) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn RegIsMachineInHelpMode() -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn RegIsMachinePolicyAllowHelp(pAllow: *mut BOOL) -> DWORD {
    if pAllow.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(pAllow, FALSE);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegDenyTSConnectionsPolicy() -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn RegQueryOEMId(pOemId: LPWSTR, cchMax: DWORD) -> DWORD {
    if pOemId.is_null() || cchMax == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(pOemId, 0);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegFreeUtilityCommandList(pList: LPVOID) {
    if !pList.is_null() {
        crate::heap::free(pList);
    }
}

// ---------------------------------------------------------------------------
// WinStation Configuration Store Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RegWinStationCreateW(
    hServer: HANDLE,
    pWinStationName: LPCWSTR,
    bCreate: BOOL,
    _pWinStationConfig: LPVOID,
    _cbConfig: DWORD,
    _pComment: LPCWSTR,
) -> DWORD {
    if pWinStationName.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = from_wide(pWinStationName);
    if name.is_empty() {
        return ERROR_INVALID_NAME;
    }
    let key = name.to_ascii_lowercase();
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if !guard.is_valid_server(hServer) {
        return ERROR_INVALID_HANDLE;
    }
    if bCreate != 0 && guard.winstations.contains_key(&key) {
        return ERROR_ALREADY_EXISTS;
    }
    let entry = guard
        .winstations
        .entry(key)
        .or_insert_with(|| WinStationRecord {
            name: name.clone(),
            ..Default::default()
        });
    entry.name = name;
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegWinStationCreateA(
    hServer: HANDLE,
    pWinStationName: LPCSTR,
    bCreate: BOOL,
    _pWinStationConfig: LPVOID,
    _cbConfig: DWORD,
    _pComment: LPCSTR,
) -> DWORD {
    if pWinStationName.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = from_ansi(pWinStationName);
    let wide = crate::strings::to_wide_z(&name);
    RegWinStationCreateW(
        hServer,
        wide.as_ptr(),
        bCreate,
        std::ptr::null_mut(),
        0,
        std::ptr::null(),
    )
}

pub unsafe extern "win64" fn RegWinStationDeleteW(
    hServer: HANDLE,
    pWinStationName: LPCWSTR,
) -> DWORD {
    if pWinStationName.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let key = from_wide(pWinStationName).to_ascii_lowercase();
    if key == "console" {
        return ERROR_ACCESS_DENIED;
    }
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if !guard.is_valid_server(hServer) {
        return ERROR_INVALID_HANDLE;
    }
    if guard.winstations.remove(&key).is_some() {
        ERROR_SUCCESS
    } else {
        ERROR_FILE_NOT_FOUND
    }
}

pub unsafe extern "win64" fn RegWinStationDeleteA(
    hServer: HANDLE,
    pWinStationName: LPCSTR,
) -> DWORD {
    if pWinStationName.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let wide = crate::strings::to_wide_z(&from_ansi(pWinStationName));
    RegWinStationDeleteW(hServer, wide.as_ptr())
}

pub unsafe extern "win64" fn RegWinStationEnumerateW(
    hServer: HANDLE,
    pIndex: *mut DWORD,
    pEntries: *mut DWORD,
    pBuffer: LPWSTR,
    pByteCount: *mut DWORD,
) -> DWORD {
    if pIndex.is_null() || pEntries.is_null() || pByteCount.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if !guard.is_valid_server(hServer) {
        return ERROR_INVALID_HANDLE;
    }
    let idx = std::ptr::read_unaligned(pIndex) as usize;
    let names: Vec<String> = guard.winstations.values().map(|w| w.name.clone()).collect();
    drop(guard);
    if idx >= names.len() {
        std::ptr::write_unaligned(pEntries, 0);
        return ERROR_NO_MORE_ITEMS;
    }
    let cap_bytes = std::ptr::read_unaligned(pByteCount) as usize;
    let name = &names[idx];
    let needed = (to_wide(name).len() + 1) * 2;
    if pBuffer.is_null() || cap_bytes < needed {
        std::ptr::write_unaligned(pByteCount, needed as DWORD);
        std::ptr::write_unaligned(pEntries, 0);
        return ERROR_INSUFFICIENT_BUFFER;
    }
    write_wide_trunc(pBuffer, cap_bytes / 2, name);
    std::ptr::write_unaligned(pIndex, (idx + 1) as DWORD);
    std::ptr::write_unaligned(pEntries, 1);
    std::ptr::write_unaligned(pByteCount, needed as DWORD);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegWinStationEnumerateA(
    hServer: HANDLE,
    pIndex: *mut DWORD,
    pEntries: *mut DWORD,
    pBuffer: LPSTR,
    pByteCount: *mut DWORD,
) -> DWORD {
    if pIndex.is_null() || pEntries.is_null() || pByteCount.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if !guard.is_valid_server(hServer) {
        return ERROR_INVALID_HANDLE;
    }
    let idx = std::ptr::read_unaligned(pIndex) as usize;
    let names: Vec<String> = guard.winstations.values().map(|w| w.name.clone()).collect();
    drop(guard);
    if idx >= names.len() {
        std::ptr::write_unaligned(pEntries, 0);
        return ERROR_NO_MORE_ITEMS;
    }
    let cap_bytes = std::ptr::read_unaligned(pByteCount) as usize;
    let name = &names[idx];
    let needed = name.len() + 1;
    if pBuffer.is_null() || cap_bytes < needed {
        std::ptr::write_unaligned(pByteCount, needed as DWORD);
        std::ptr::write_unaligned(pEntries, 0);
        return ERROR_INSUFFICIENT_BUFFER;
    }
    write_ansi_trunc(pBuffer, cap_bytes, name);
    std::ptr::write_unaligned(pIndex, (idx + 1) as DWORD);
    std::ptr::write_unaligned(pEntries, 1);
    std::ptr::write_unaligned(pByteCount, needed as DWORD);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegWinStationQueryNumValueW(
    hServer: HANDLE,
    pWinStationName: LPCWSTR,
    pValueName: LPCWSTR,
    pValue: *mut DWORD,
) -> DWORD {
    if pWinStationName.is_null() || pValueName.is_null() || pValue.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st_key = from_wide(pWinStationName).to_ascii_lowercase();
    let val_key = from_wide(pValueName).to_ascii_lowercase();
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if !guard.is_valid_server(hServer) {
        return ERROR_INVALID_HANDLE;
    }
    let Some(ws) = guard.winstations.get(&st_key) else {
        return ERROR_FILE_NOT_FOUND;
    };
    let Some(&val) = ws.num_values.get(&val_key) else {
        return ERROR_FILE_NOT_FOUND;
    };
    drop(guard);
    std::ptr::write_unaligned(pValue, val);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegWinStationSetNumValueW(
    hServer: HANDLE,
    pWinStationName: LPCWSTR,
    pValueName: LPCWSTR,
    dwValue: DWORD,
) -> DWORD {
    if pWinStationName.is_null() || pValueName.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st_key = from_wide(pWinStationName).to_ascii_lowercase();
    let val_key = from_wide(pValueName).to_ascii_lowercase();
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if !guard.is_valid_server(hServer) {
        return ERROR_INVALID_HANDLE;
    }
    let Some(ws) = guard.winstations.get_mut(&st_key) else {
        return ERROR_FILE_NOT_FOUND;
    };
    ws.num_values.insert(val_key, dwValue);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegWinStationQueryValueW(
    hServer: HANDLE,
    pWinStationName: LPCWSTR,
    pValueName: LPCWSTR,
    pValueData: LPVOID,
    cbValueSize: DWORD,
    pcbReturnSize: *mut DWORD,
) -> DWORD {
    if pWinStationName.is_null() || pValueName.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st_key = from_wide(pWinStationName).to_ascii_lowercase();
    let val_key = from_wide(pValueName).to_ascii_lowercase();
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if !guard.is_valid_server(hServer) {
        return ERROR_INVALID_HANDLE;
    }
    let Some(ws) = guard.winstations.get(&st_key) else {
        return ERROR_FILE_NOT_FOUND;
    };
    if let Some(&num) = ws.num_values.get(&val_key) {
        drop(guard);
        if !pcbReturnSize.is_null() {
            std::ptr::write_unaligned(pcbReturnSize, 4);
        }
        if pValueData.is_null() || cbValueSize < 4 {
            return ERROR_INSUFFICIENT_BUFFER;
        }
        std::ptr::write_unaligned(pValueData as *mut DWORD, num);
        return ERROR_SUCCESS;
    }
    if let Some(s) = ws.str_values.get(&val_key).cloned() {
        drop(guard);
        let units = crate::strings::to_wide_z(&s);
        let needed = (units.len() * 2) as DWORD;
        if !pcbReturnSize.is_null() {
            std::ptr::write_unaligned(pcbReturnSize, needed);
        }
        if pValueData.is_null() || cbValueSize < needed {
            return ERROR_INSUFFICIENT_BUFFER;
        }
        for (i, &u) in units.iter().enumerate() {
            std::ptr::write_unaligned((pValueData as *mut u16).add(i), u);
        }
        return ERROR_SUCCESS;
    }
    ERROR_FILE_NOT_FOUND
}

pub unsafe extern "win64" fn RegWinStationQueryW(
    hServer: HANDLE,
    pWinStationName: LPCWSTR,
    pConfig: LPVOID,
    cbConfig: DWORD,
    pComment: LPWSTR,
    cchComment: DWORD,
) -> DWORD {
    if pWinStationName.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st_key = from_wide(pWinStationName).to_ascii_lowercase();
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if !guard.is_valid_server(hServer) {
        return ERROR_INVALID_HANDLE;
    }
    let Some(ws) = guard.winstations.get(&st_key) else {
        return ERROR_FILE_NOT_FOUND;
    };
    let comment = ws.comment.clone();
    drop(guard);
    if !pConfig.is_null() && cbConfig > 0 {
        std::ptr::write_bytes(pConfig as *mut u8, 0, cbConfig as usize);
    }
    if !pComment.is_null() && cchComment > 0 {
        write_wide_trunc(pComment, cchComment as usize, &comment);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegWinStationQueryA(
    hServer: HANDLE,
    pWinStationName: LPCSTR,
    pConfig: LPVOID,
    cbConfig: DWORD,
    pComment: LPSTR,
    cchComment: DWORD,
) -> DWORD {
    if pWinStationName.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st_key = from_ansi(pWinStationName).to_ascii_lowercase();
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if !guard.is_valid_server(hServer) {
        return ERROR_INVALID_HANDLE;
    }
    let Some(ws) = guard.winstations.get(&st_key) else {
        return ERROR_FILE_NOT_FOUND;
    };
    let comment = ws.comment.clone();
    drop(guard);
    if !pConfig.is_null() && cbConfig > 0 {
        std::ptr::write_bytes(pConfig as *mut u8, 0, cbConfig as usize);
    }
    if !pComment.is_null() && cchComment > 0 {
        write_ansi_trunc(pComment, cchComment as usize, &comment);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RegWinStationQueryEx(
    hServer: HANDLE,
    pWinStationName: LPCWSTR,
    pConfig: LPVOID,
    cbConfig: DWORD,
    pComment: LPWSTR,
    cchComment: DWORD,
) -> DWORD {
    RegWinStationQueryW(
        hServer,
        pWinStationName,
        pConfig,
        cbConfig,
        pComment,
        cchComment,
    )
}

pub unsafe extern "win64" fn RegWinStationAccessCheck(
    hServer: HANDLE,
    _pWinStationName: LPCWSTR,
    _desiredAccess: DWORD,
) -> DWORD {
    if state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_valid_server(hServer)
    {
        ERROR_SUCCESS
    } else {
        ERROR_INVALID_HANDLE
    }
}

// ---------------------------------------------------------------------------
// Remaining regapi.spec exports (honest Win32 unsupported errors)
// ---------------------------------------------------------------------------

macro_rules! regapi_err_exports {
    ($($name:ident => $code:expr),* $(,)?) => {
        $(
            pub unsafe extern "win64" fn $name() -> DWORD {
                set_last_error($code);
                $code
            }
        )*
    };
}

// @exports RegCdCreateA RegCdCreateW RegCdDeleteA RegCdDeleteW RegCdEnumerateA RegCdEnumerateW RegCdQueryA RegCdQueryW
// @exports RegConsoleShadowQueryA RegConsoleShadowQueryW RegDefaultUserConfigQueryA RegDefaultUserConfigQueryW
// @exports RegGetMachinePolicy RegGetMachinePolicyEx RegGetUserConfigFromUserParameters RegGetUserPolicy
// @exports RegMergeUserConfigWithUserParameters RegPdCreateA RegPdCreateW RegPdDeleteA RegPdDeleteW
// @exports RegPdEnumerateA RegPdEnumerateW RegPdQueryA RegPdQueryW RegQueryUtilityCommandList RegSAMUserConfig
// @exports RegUserConfigDelete RegUserConfigQuery RegUserConfigRename RegUserConfigSet
// @exports RegWdCreateA RegWdCreateW RegWdDeleteA RegWdDeleteW RegWdEnumerateA RegWdEnumerateW RegWdQueryA RegWdQueryW
// @exports RegWinStationQueryDefaultSecurity RegWinStationQuerySecurityA RegWinStationQuerySecurityW
// @exports RegWinStationSetSecurityA RegWinStationSetSecurityW WaitForTSConnectionsPolicyChanges
regapi_err_exports!(
    RegCdCreateA => ERROR_CALL_NOT_IMPLEMENTED,
    RegCdCreateW => ERROR_CALL_NOT_IMPLEMENTED,
    RegCdDeleteA => ERROR_CALL_NOT_IMPLEMENTED,
    RegCdDeleteW => ERROR_CALL_NOT_IMPLEMENTED,
    RegCdEnumerateA => ERROR_NO_MORE_ITEMS,
    RegCdEnumerateW => ERROR_NO_MORE_ITEMS,
    RegCdQueryA => ERROR_FILE_NOT_FOUND,
    RegCdQueryW => ERROR_FILE_NOT_FOUND,
    RegConsoleShadowQueryA => ERROR_NOT_SUPPORTED,
    RegConsoleShadowQueryW => ERROR_NOT_SUPPORTED,
    RegDefaultUserConfigQueryA => ERROR_FILE_NOT_FOUND,
    RegDefaultUserConfigQueryW => ERROR_FILE_NOT_FOUND,
    RegGetMachinePolicy => ERROR_NOT_SUPPORTED,
    RegGetMachinePolicyEx => ERROR_NOT_SUPPORTED,
    RegGetUserConfigFromUserParameters => ERROR_NOT_SUPPORTED,
    RegGetUserPolicy => ERROR_NOT_SUPPORTED,
    RegMergeUserConfigWithUserParameters => ERROR_NOT_SUPPORTED,
    RegPdCreateA => ERROR_CALL_NOT_IMPLEMENTED,
    RegPdCreateW => ERROR_CALL_NOT_IMPLEMENTED,
    RegPdDeleteA => ERROR_CALL_NOT_IMPLEMENTED,
    RegPdDeleteW => ERROR_CALL_NOT_IMPLEMENTED,
    RegPdEnumerateA => ERROR_NO_MORE_ITEMS,
    RegPdEnumerateW => ERROR_NO_MORE_ITEMS,
    RegPdQueryA => ERROR_FILE_NOT_FOUND,
    RegPdQueryW => ERROR_FILE_NOT_FOUND,
    RegQueryUtilityCommandList => ERROR_FILE_NOT_FOUND,
    RegSAMUserConfig => ERROR_NOT_SUPPORTED,
    RegUserConfigDelete => ERROR_NOT_SUPPORTED,
    RegUserConfigQuery => ERROR_FILE_NOT_FOUND,
    RegUserConfigRename => ERROR_NOT_SUPPORTED,
    RegUserConfigSet => ERROR_NOT_SUPPORTED,
    RegWdCreateA => ERROR_CALL_NOT_IMPLEMENTED,
    RegWdCreateW => ERROR_CALL_NOT_IMPLEMENTED,
    RegWdDeleteA => ERROR_CALL_NOT_IMPLEMENTED,
    RegWdDeleteW => ERROR_CALL_NOT_IMPLEMENTED,
    RegWdEnumerateA => ERROR_NO_MORE_ITEMS,
    RegWdEnumerateW => ERROR_NO_MORE_ITEMS,
    RegWdQueryA => ERROR_FILE_NOT_FOUND,
    RegWdQueryW => ERROR_FILE_NOT_FOUND,
    RegWinStationQueryDefaultSecurity => ERROR_NOT_SUPPORTED,
    RegWinStationQuerySecurityA => ERROR_NOT_SUPPORTED,
    RegWinStationQuerySecurityW => ERROR_NOT_SUPPORTED,
    RegWinStationSetSecurityA => ERROR_NOT_SUPPORTED,
    RegWinStationSetSecurityW => ERROR_NOT_SUPPORTED,
    WaitForTSConnectionsPolicyChanges => ERROR_NOT_SUPPORTED,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regapi_server_build_and_winstation_store() {
        unsafe {
            let mut build = 0u32;
            assert_eq!(RegBuildNumberQuery(&mut build), ERROR_SUCCESS);
            assert_eq!(build, crate::teb::OS_BUILD);
            assert_eq!(RegBuildNumberQuery(std::ptr::null_mut()), ERROR_INVALID_PARAMETER);

            // Open local server & reject remote server
            let hs = RegOpenServerW(std::ptr::null());
            assert!(!hs.is_null());
            let remote = crate::strings::to_wide_z("\\\\REMOTE-HOST-999");
            assert!(RegOpenServerW(remote.as_ptr()).is_null());

            let mut ver = 0u32;
            assert_eq!(RegGetTServerVersion(hs, &mut ver), TRUE);
            assert_eq!(ver, TS_VERSION_WIN10);
            assert_eq!(RegIsTServer(std::ptr::null()), FALSE);
            assert_eq!(RegDenyTSConnectionsPolicy(), TRUE);

            // Create, query, set/get numeric value, enumerate, and delete a WinStation
            let ws_name = crate::strings::to_wide_z("TestStation");
            let val_name = crate::strings::to_wide_z("MaxIdleTime");
            assert_eq!(
                RegWinStationCreateW(
                    hs,
                    ws_name.as_ptr(),
                    TRUE,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null(),
                ),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegWinStationSetNumValueW(hs, ws_name.as_ptr(), val_name.as_ptr(), 42),
                ERROR_SUCCESS
            );
            let mut got = 0u32;
            assert_eq!(
                RegWinStationQueryNumValueW(hs, ws_name.as_ptr(), val_name.as_ptr(), &mut got),
                ERROR_SUCCESS
            );
            assert_eq!(got, 42);

            let mut idx = 0u32;
            let mut entries = 0u32;
            let mut buf = [0u16; 64];
            let mut bytes = (buf.len() * 2) as u32;
            assert_eq!(
                RegWinStationEnumerateW(hs, &mut idx, &mut entries, buf.as_mut_ptr(), &mut bytes),
                ERROR_SUCCESS
            );
            assert_eq!(entries, 1);

            assert_eq!(RegWinStationDeleteW(hs, ws_name.as_ptr()), ERROR_SUCCESS);
            assert_eq!(RegWinStationDeleteW(hs, ws_name.as_ptr()), ERROR_FILE_NOT_FOUND);

            // Console station cannot be deleted
            let console = crate::strings::to_wide_z("Console");
            assert_eq!(RegWinStationDeleteW(hs, console.as_ptr()), ERROR_ACCESS_DENIED);

            assert_eq!(RegCloseServer(hs), TRUE);
            assert_eq!(RegCloseServer(hs), FALSE);
        }
    }

    #[test]
    fn regapi_exports_present() {
        for sym in [
            "RegOpenServerA",
            "RegOpenServerW",
            "RegCloseServer",
            "RegBuildNumberQuery",
            "RegGetTServerVersion",
            "RegIsTServer",
            "RegWinStationCreateW",
            "RegWinStationDeleteW",
            "RegWinStationEnumerateW",
            "RegWinStationQueryW",
            "RegWinStationQueryNumValueW",
            "RegWinStationSetNumValueW",
            "RegWinStationQueryValueW",
            "WaitForTSConnectionsPolicyChanges",
        ] {
            assert!(
                crate::lookup("regapi.dll", sym).is_some(),
                "missing export regapi.dll!{sym}"
            );
        }
    }
}
