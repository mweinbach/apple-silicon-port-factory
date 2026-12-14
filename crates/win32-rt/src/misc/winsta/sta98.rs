//! Guest-local `winsta.dll` query, session management, and console notification
//! providers replacing Wine 12 stub rows in `db/wine12_exports.tsv`:
//!
//! - `WinStationEnumerate_IndexedW` / `WinStationEnumerate_IndexedA`
//! - `WinStationGetLanAdapterNameW` / `WinStationGetLanAdapterNameA`
//! - `_WinStationNotifyLogon` / `_WinStationNotifyLogoff`
//! - `_WinStationUpdateUserConfig`
//! - `_WinStationReadRegistry` / `_WinStationUpdateSettings`
//!
//! # Static factual ABI evidence
//! Modern Windows 10+ (`10.0.10240.16384` x64 `winsta.dll`, MSDL `559F3D8558000`,
//! SHA-256 `117aeec2c7ae6c7dbacbb77a67e1bf59ac8087784aebd72b3dd566288be9d371`) and
//! Windows 7 SP1 (`6.1.7601.17514` x64 `winsta.dll`, MSDL `4CE7CA3C3d000`, SHA-256
//! `9827b43dabbec39ab2e2294408d9c5304ef27a684903c5234c6070387723d49e`) retired most
//! legacy `winsta.dll` entry points to `ERROR_INVALID_FUNCTION` stubs (keeping
//! `_WinStationWaitForConnect` active at Win7 RVA `0x066b0` and Win10 RVA `0x10060`).
//! Full client + server RPC behavior was verified statically via read-only disassembly
//! and official Microsoft PDBs from:
//! - Windows Server 2003 SP2 (`5.2.3790.3959`, NT 5.2 — shared codebase with XP x64):
//!   - `winsta.dll` (MSDL `45D70ACE11000`, SHA-256
//!     `6a37f62fdf1271e57d006e25bb9194bde57aa0deac29fb654d83e3200b10e4ee`, PDB
//!     `21B4089683BD4AE49D8451648175FE102`, SHA-256
//!     `845157ee78219de293d6e7142f6e1fdf0e80354b9a38bb6bb281bc5785fb8957`)
//!   - `termsrv.dll` (MSDL `45D70AC347000`, SHA-256
//!     `6b9a35ac223de8b83a3df4bc74ac94b0acfa60eaca267a9fc30a3cb59a6350cb`, PDB
//!     `6C868D82CF0C408AA2E63775CF443E3B1`, SHA-256
//!     `e7046a3d90edc5a4419f768d16da97836654d04a9e0423c9f53319498b88afa5`)
//! - Windows XP SP3 (`5.1.2600.5512`):
//!   - `winsta.dll` (MSDL `4802A12910000`, SHA-256
//!     `48066566edc18654095ead7f4449cd42b44ad758465a6b36a42b489f32c7e64b`, PDB
//!     `EA238871C95A4EE992E87DC1CA71ECAF2`, SHA-256
//!     `d038f644a912e72860c2846c38987e9e5e07ef1fd93b9a1528a62699ae4b70c5`)
//!   - `termsrv.dll` (MSDL `4802A11C53000`, SHA-256
//!     `d6246521539ba4acd022d26983182f5e323d2ef1ea7c54265a248c43a1ce5202`, PDB
//!     `880ADE6DDC6C4D7AB2AB3B498229390B1`, SHA-256
//!     `1dc0f52b6d27c58af94b248e56f11785bd29b9a0598eecf85b3bf5a099aa70a5`)
//!
//! Verified RVAs (Server 2003 SP2 `winsta.dll` / XP SP3 `winsta.dll` / Server 2003 `termsrv.dll`):
//! - `WinStationEnumerate_IndexedW`: `0x06629` / `0x05231` / `0x0f227` (`_WinStationEnumerateWorker` `0x084f2`).
//!   `BOOLEAN (HANDLE, PULONG pEntries, PSESSIONIDW pSessionId, PULONG pByteCount, PULONG pIndex)`.
//!   Writes 76-byte `SESSIONIDW` entries (zero pointers, identical x86/x64) into caller-owned
//!   buffer starting at `*pIndex`; returns `FALSE` with `ERROR_NO_MORE_ITEMS` (`259`) when
//!   exhausted and `ERROR_INVALID_USER_BUFFER` (`1784`) on NULL/invalid output pointers.
//! - `WinStationEnumerate_IndexedA`: `0x0a043` / `0x09bf9`.
//!   ANSI counterpart writing 44-byte `SESSIONIDA` entries (zero pointers, identical x86/x64)
//!   into caller-owned buffer with strict byte-bound checks.
//! - `WinStationGetLanAdapterNameW` / `A`: `0x06825` / `0x06aa9` and `0x068e9` / `0x06b71` /
//!   `termsrv!_RpcWinStationGetLanAdapterName` `0x15c9b`.
//!   `BOOLEAN (HANDLE, ULONG LanaId, ULONG PdNameLen, LPCWSTR/LPCSTR pPdName, PULONG pLength, LPWSTR*/LPSTR* ppName)`.
//!   Output buffer is process-heap allocated (freed via `WinStationFreeMemory` / `LocalFree`).
//!   `LanaId == 0` returns `RT_STRING 0x104` (`"All network adapters configured with this protocol"`);
//!   `LanaId >= 1` validates protocol (`tcp`, `netbios`, `ipx`, `spx`) and resolves 1-based guest
//!   adapter from `iphlpapi::network_location_adapters()`, returning `ERROR_GEN_FAILURE` (`31`)
//!   if not found.
//! - `_WinStationNotifyLogon` / `_WinStationNotifyLogoff`:
//!   `0x04a2f` (8 args, NT 5.2 x64 ABI; `termsrv` `0x1671d` / `0x11e88`, `USERCONFIGW` = `0x9E8`
//!   bytes, zero pointers) and `0x085b9` / `0x08a39` (`termsrv` `0x167d0` / `0x12c95`).
//!   Synchronizes guest WTS `WTSCONFIGINFOW`, stops shadows on logoff (`0x12cfa`), and delivers
//!   `WM_WTSSESSION_CHANGE` (`0x02B1`, `WTS_SESSION_LOGON = 5` / `WTS_SESSION_LOGOFF = 6`,
//!   `lParam = SessionId`; `termsrv!_NotifyConsole` `0x21cff`, `_SendNotificationToHwnd` `0x21357`)
//!   to live registered console notification windows with lock-free callback revalidation.
//! - `_WinStationUpdateUserConfig`: `0x0498b` / `0x03c35` (`termsrv` `0x139f0`).
//!   `BOOLEAN (HANDLE hToken)`. Validates token handle via `advapi32::GetTokenInformation` and
//!   merges guest per-user policy from `HKCU\Software\Policies\Microsoft\Windows NT\Terminal Services`
//!   into guest WTS session config.
//! - `_WinStationReadRegistry` / `_WinStationUpdateSettings`:
//!   `0x08281` / `0x08701` (`termsrv` `0x166ad`) and `0x08331` / `0x087b1` (`termsrv` `0x1055d`).
//!   Reloads guest `HKLM\SYSTEM\CurrentControlSet\Control\Terminal Server\WinStations\Console`
//!   settings (`SettingsClass == 0`) into guest WTS session config, rejects session-directory
//!   refresh (`SettingsClass == 1`), and rejects unknown classes with `ERROR_INVALID_PARAMETER`.
//!
//! # Excluded exports (left unwired)
//! - `WinStationGetMachinePolicy`: `POLICY_TS_MACHINE` grew from `0x0E44` (XP) to `0x1650`
//!   (Server 2003 x86) with no `cbSize` parameter and unverified x64 layout padding.
//! - `ServerQueryInetConnectorInformationA/W`: already stubbed to `ERROR_CALL_NOT_IMPLEMENTED`
//!   in both XP SP3 (`0x0b6c1`) and Server 2003 SP2 (`0x0bc79`).
//! - `WinStationNtsdDebug`, `_WinStationBreakPoint`, `_WinStationCheckForApplicationName`,
//!   `_WinStationGetApplicationInfo`: all four raise `STATUS_NOT_IMPLEMENTED` in `termsrv.dll`
//!   (`0x12ea2`).
//! - `WinStationActivateLicense`, `WinStationEnumerateLicenses`, `WinStationGenerateLicense`,
//!   `WinStationInstallLicense`, `WinStationQueryLicense`, `WinStationRemoveLicense`,
//!   `WinStationSetPoolCount`, `_WinStationAnnoyancePopup`: legacy ICA/Citrix extension vtable
//!   hooks returning `STATUS_UNSUCCESSFUL` without a third-party license extension DLL.
//! - `_WinStationBeepOpen`: incompatible ABI between XP (`HANDLE(ULONG)`) and 2003/Win7
//!   (`BOOLEAN(ULONG, ULONG, ULONG)`) + kernel ICA beep channel.
//! - `_WinStationNotifyNewSession`: inert 8-instruction no-op (`*pStatus = 0; return TRUE`) in
//!   both XP SP3 (`0x102c0`) and Server 2003 SP2 (`0x107a8`) `termsrv.dll`.
//! - `_WinStationFUSCanRemoteUserDisconnect`, `RemoteAssistancePrepareSystemRestore`,
//!   `WinStationAutoReconnect`, `WinStationConnectCallback`, `_WinStationCallback`,
//!   `WinStationQueryLogonCredentialsW`, `_WinStationUpdateClientCachedCredentials`,
//!   `_NWLogonQueryAdmin`, `_NWLogonSetAdmin`, `_WinStationNotifyDisconnectPipe`,
//!   `_WinStationReInitializeSecurity`: require Winlogon interactive FUS prompts, System Restore,
//!   RAS/RDP remote stacks, NetWare GINA LSA secrets, or WinStation kernel security descriptors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashSet;
use std::mem::size_of;
use std::ptr::null_mut;

use crate::advapi32;
use crate::misc::{iphlpapi, wtsapi32};
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::err::*;
use crate::types::*;
use crate::user32::{guest, message, window, LPARAM, WPARAM};

use super::{
    copy_ansi_fixed, copy_wide_fixed, current_session_id,
    session_name_for_id, validate_server, winsta_state,
    SESSIONIDA, SESSIONIDW, STATE_ACTIVE,
    STATE_DISCONNECTED,
};

// Win32 / WTS / WinStation constants verified from termsrv.dll and winuser.h
const ERROR_INVALID_USER_BUFFER: u32 = 1784;
const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
const WTS_SESSION_LOGON: WPARAM = 5;
const WTS_SESSION_LOGOFF: WPARAM = 6;
const SMTO_ABORTIFHUNG: u32 = 0x0002;

// Registry predefined keys and access/type constants
const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;

// USERCONFIGW layout constants (phnt/include/winsta.h + termsrv!_MergeUserConfigData,
// identical 0x9E8 = 2536 bytes on both x86 and x64 with zero embedded pointers).
const USERCONFIGW_LENGTH: usize = 0x9E8;
const USERCONFIG_OFF_WORKDIR: usize = 0x074;
const USERCONFIG_OFF_INITPROG: usize = 0x276;
const USERCONFIG_OFF_SHADOW: usize = 0x4E4;
const USERCONFIG_BIT_AUTO_DRIVES: u32 = 1 << 17;
const USERCONFIG_BIT_AUTO_LPTS: u32 = 1 << 18;
const USERCONFIG_BIT_DISABLE_CPM: u32 = 1 << 29;
const USERCONFIG_DIR_CHARS: usize = 257;

// WinStationUpdateSettings classes (termsrv!_RpcWinStationUpdateSettings @ 0x1055d)
const WINSTATION_SETTINGS_REGISTRY: ULONG = 0;
const WINSTATION_SETTINGS_SESSION_DIRECTORY: ULONG = 1;

// Exact termsrv.dll RT_STRING 0x104 returned by _RpcWinStationGetLanAdapterName when LanaId == 0.
const ALL_LAN_ADAPTERS_TEXT: &str = "All network adapters configured with this protocol";

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

fn guest_sessions_wide() -> Vec<SESSIONIDW> {
    let console_id = current_session_id();
    let console_name = session_name_for_id(console_id).unwrap_or_else(|| "Console".to_string());
    if console_id == 0 {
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
    }
}

fn guest_sessions_ansi() -> Vec<SESSIONIDA> {
    let console_id = current_session_id();
    let console_name = session_name_for_id(console_id).unwrap_or_else(|| "Console".to_string());
    if console_id == 0 {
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
    }
}

fn is_valid_lan_protocol(proto: &str) -> bool {
    proto.eq_ignore_ascii_case("tcp")
        || proto.eq_ignore_ascii_case("netbios")
        || proto.eq_ignore_ascii_case("ipx")
        || proto.eq_ignore_ascii_case("spx")
}

unsafe fn read_bounded_wide_nul(ptr: LPCWSTR, byte_len: usize) -> Option<String> {
    if ptr.is_null() || byte_len < 2 || byte_len % 2 != 0 || byte_len > 512 {
        return None;
    }
    if !guest::valid(ptr as usize, byte_len, false) {
        return None;
    }
    let count = byte_len / 2;
    let mut units = Vec::with_capacity(count);
    for i in 0..count {
        let ch = std::ptr::read_unaligned(ptr.add(i));
        if ch == 0 {
            break;
        }
        units.push(ch);
    }
    if units.is_empty() {
        return None;
    }
    String::from_utf16(&units).ok()
}

unsafe fn read_bounded_ansi_nul(ptr: LPCSTR, byte_len: usize) -> Option<String> {
    if ptr.is_null() || byte_len == 0 || byte_len > 256 {
        return None;
    }
    if !guest::valid(ptr as usize, byte_len, false) {
        return None;
    }
    let mut bytes = Vec::with_capacity(byte_len);
    for i in 0..byte_len {
        let b = std::ptr::read_unaligned(ptr.add(i));
        if b == 0 {
            break;
        }
        bytes.push(b);
    }
    if bytes.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn resolve_lan_adapter_name(lana_id: ULONG, protocol: Option<&str>) -> Result<String, u32> {
    if lana_id == 0 {
        return Ok(ALL_LAN_ADAPTERS_TEXT.to_string());
    }
    let Some(proto) = protocol else {
        return Err(ERROR_INVALID_PARAMETER);
    };
    if !is_valid_lan_protocol(proto) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let adapters = iphlpapi::network_location_adapters().unwrap_or_default();
    let idx = (lana_id as usize).saturating_sub(1);
    adapters
        .get(idx)
        .map(|a| a.name.clone())
        .ok_or(ERROR_GEN_FAILURE)
}

unsafe fn validate_token(h_token: HANDLE) -> Result<(), u32> {
    if h_token.is_null() {
        return Err(ERROR_INVALID_HANDLE);
    }
    let mut need = 0u32;
    let ok = advapi32::GetTokenInformation(h_token, 1 /* TokenUser */, null_mut(), 0, &mut need);
    if ok != FALSE || (last_error() == ERROR_INSUFFICIENT_BUFFER && need > 0) {
        Ok(())
    } else {
        let err = last_error();
        Err(if err == ERROR_SUCCESS {
            ERROR_INVALID_HANDLE
        } else {
            err
        })
    }
}

unsafe fn read_unaligned_wide_field(base: *const u8, offset: usize, max_units: usize) -> String {
    let mut units = Vec::new();
    for i in 0..max_units {
        let ch = std::ptr::read_unaligned(base.add(offset + i * 2).cast::<u16>());
        if ch == 0 {
            break;
        }
        units.push(ch);
    }
    String::from_utf16_lossy(&units)
}

unsafe fn read_reg_wide(hkey: HANDLE, value_name: &str) -> Option<String> {
    let name_w = to_wide_z(value_name);
    let mut ty = 0u32;
    let mut len = 0u32;
    let rc = advapi32::RegQueryValueExW(
        hkey,
        name_w.as_ptr(),
        null_mut(),
        &mut ty,
        null_mut(),
        &mut len,
    );
    if rc != ERROR_SUCCESS || (ty != REG_SZ && ty != REG_EXPAND_SZ) || len < 2 || len > 4096 {
        return None;
    }
    let mut buf = vec![0u8; len as usize];
    let mut got = len;
    if advapi32::RegQueryValueExW(
        hkey,
        name_w.as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut got,
    ) != ERROR_SUCCESS
    {
        return None;
    }
    let units: Vec<u16> = buf[..(got as usize) & !1]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    Some(String::from_utf16_lossy(&units))
}

unsafe fn read_reg_dword(hkey: HANDLE, value_name: &str) -> Option<u32> {
    let name_w = to_wide_z(value_name);
    let mut ty = 0u32;
    let mut val = [0u8; 4];
    let mut len = 4u32;
    let rc = advapi32::RegQueryValueExW(
        hkey,
        name_w.as_ptr(),
        null_mut(),
        &mut ty,
        val.as_mut_ptr(),
        &mut len,
    );
    if rc == ERROR_SUCCESS && ty == REG_DWORD && len == 4 {
        Some(u32::from_le_bytes(val))
    } else {
        None
    }
}

unsafe fn query_current_wts_config() -> wtsapi32::WTSCONFIGINFOW {
    let mut ptr: LPWSTR = null_mut();
    let mut bytes = 0u32;
    let ok = wtsapi32::WTSQuerySessionInformationW(
        wtsapi32::WTS_CURRENT_SERVER_HANDLE,
        wtsapi32::WTS_CURRENT_SESSION,
        wtsapi32::WTS_CONFIG_INFO,
        &mut ptr,
        &mut bytes,
    );
    if ok != FALSE && !ptr.is_null() {
        let cfg = if (bytes as usize) >= size_of::<wtsapi32::WTSCONFIGINFOW>() {
            std::ptr::read_unaligned(ptr as *const wtsapi32::WTSCONFIGINFOW)
        } else {
            std::mem::zeroed()
        };
        wtsapi32::WTSFreeMemory(ptr as LPVOID);
        cfg
    } else {
        let mut cfg: wtsapi32::WTSCONFIGINFOW = std::mem::zeroed();
        cfg.version = 1;
        cfg
    }
}

unsafe fn store_current_wts_config(cfg: &mut wtsapi32::WTSCONFIGINFOW) {
    if cfg.version == 0 {
        cfg.version = 1;
    }
    let _ = wtsapi32::WTSSetSessionInformationW(
        wtsapi32::WTS_CURRENT_SERVER_HANDLE,
        wtsapi32::WTS_CURRENT_SESSION,
        wtsapi32::WTS_CONFIG_INFO,
        (cfg as *mut wtsapi32::WTSCONFIGINFOW).cast::<u16>(),
        size_of::<wtsapi32::WTSCONFIGINFOW>() as u32,
    );
}

unsafe fn reload_wts_config_from_reg_key(root: HANDLE, subkey: &str) {
    let sub_w = to_wide_z(subkey);
    let mut hkey: HANDLE = null_mut();
    if advapi32::RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS
        || hkey.is_null()
    {
        return;
    }
    let init_prog = read_reg_wide(hkey, "InitialProgram");
    let work_dir = read_reg_wide(hkey, "WorkDirectory");
    let shadow = read_reg_dword(hkey, "Shadow");
    let _ = advapi32::RegCloseKey(hkey);

    if init_prog.is_none() && work_dir.is_none() && shadow.is_none() {
        return;
    }
    let mut cfg = query_current_wts_config();
    if let Some(ref prog) = init_prog {
        cfg.InitialProgram = copy_wide_fixed(prog);
    }
    if let Some(ref dir) = work_dir {
        cfg.WorkDirectory = copy_wide_fixed(dir);
    }
    if let Some(sh) = shadow {
        cfg.ShadowSettings = sh;
    }
    store_current_wts_config(&mut cfg);
}

/// Deliver `WM_WTSSESSION_CHANGE` (`0x02B1`) to live console notification windows
/// registered via `WinStationRegisterConsoleNotification`, following `termsrv!_NotifyConsole`:
/// - Snapshots candidate local HWNDs under `winsta_state()` lock, then drops the lock before
///   calling into guest `user32` / WndProc.
/// - Revalidates both `IsWindow(hwnd)` and live registration in `winsta_state().notifications`
///   before each delivery so a prior WndProc unregistering or destroying a sibling window takes
///   effect immediately.
/// - Prunes destroyed HWNDs from `winsta_state().notifications`.
unsafe fn notify_console_windows(event_code: WPARAM, session_id: ULONG) {
    let candidates: Vec<usize> = {
        let st = winsta_state().lock().unwrap_or_else(|e| e.into_inner());
        let mut seen = HashSet::new();
        let mut list = Vec::new();
        for &(srv_key, hwnd_val) in st.notifications.keys() {
            let local_srv = srv_key == 0
                || st
                    .servers
                    .get(&srv_key)
                    .is_some_and(|entry| entry.is_local);
            if local_srv && seen.insert(hwnd_val) {
                list.push(hwnd_val);
            }
        }
        list.sort_unstable();
        list
    };

    let mut dead_hwnds = Vec::new();
    for hwnd_val in candidates {
        let hwnd = hwnd_val as HWND;
        if window::IsWindow(hwnd) == FALSE {
            dead_hwnds.push(hwnd_val);
            continue;
        }
        let still_registered = {
            let st = winsta_state().lock().unwrap_or_else(|e| e.into_inner());
            st.notifications
                .keys()
                .any(|&(srv_key, h)| {
                    h == hwnd_val
                        && (srv_key == 0
                            || st.servers.get(&srv_key).is_some_and(|entry| entry.is_local))
                })
        };
        if !still_registered {
            continue;
        }
        let mut lres: usize = 0;
        let _ = message::SendMessageTimeoutW(
            hwnd,
            WM_WTSSESSION_CHANGE,
            event_code,
            session_id as LPARAM,
            SMTO_ABORTIFHUNG,
            5000,
            &mut lres,
        );
        if window::IsWindow(hwnd) == FALSE {
            dead_hwnds.push(hwnd_val);
        }
    }

    if !dead_hwnds.is_empty() {
        let mut st = winsta_state().lock().unwrap_or_else(|e| e.into_inner());
        st.notifications
            .retain(|&(_, h), _| !dead_hwnds.contains(&h));
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs (re-exported via misc/winsta.rs `// @exports`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WinStationEnumerate_IndexedW(
    h_server: HANDLE,
    p_entries: *mut ULONG,
    p_session_id: *mut SESSIONIDW,
    p_byte_count: *mut ULONG,
    p_index: *mut ULONG,
) -> BOOL {
    if p_entries.is_null()
        || p_session_id.is_null()
        || p_byte_count.is_null()
        || p_index.is_null()
        || !guest::valid(p_entries as usize, size_of::<ULONG>(), true)
        || !guest::valid(p_byte_count as usize, size_of::<ULONG>(), true)
        || !guest::valid(p_index as usize, size_of::<ULONG>(), true)
    {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }

    let max_entries = std::ptr::read_unaligned(p_entries);
    let max_bytes = std::ptr::read_unaligned(p_byte_count);
    let mut cur_idx = std::ptr::read_unaligned(p_index);
    let check_bytes = (max_bytes as usize)
        .min((max_entries as usize).saturating_mul(size_of::<SESSIONIDW>()));
    if check_bytes > 0 && !guest::valid(p_session_id as usize, check_bytes, true) {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }

    std::ptr::write_unaligned(p_entries, 0);
    std::ptr::write_unaligned(p_byte_count, 0);

    let sessions = guest_sessions_wide();
    let entry_size = size_of::<SESSIONIDW>() as ULONG;
    let mut written: ULONG = 0;
    let mut bytes_written: ULONG = 0;

    for (i, item) in sessions.iter().enumerate() {
        if written >= max_entries {
            break;
        }
        let Some(next_bytes) = bytes_written.checked_add(entry_size) else {
            break;
        };
        if next_bytes > max_bytes {
            break;
        }
        if cur_idx == i as ULONG {
            cur_idx = cur_idx.saturating_add(1);
            std::ptr::write_unaligned(p_session_id.add(written as usize), *item);
            written += 1;
            bytes_written = next_bytes;
        }
    }

    std::ptr::write_unaligned(p_entries, written);
    std::ptr::write_unaligned(p_byte_count, bytes_written);
    std::ptr::write_unaligned(p_index, cur_idx);

    if written == 0 {
        set_last_error(ERROR_NO_MORE_ITEMS);
        FALSE
    } else {
        set_last_error(ERROR_SUCCESS);
        TRUE
    }
}

pub unsafe extern "win64" fn WinStationEnumerate_IndexedA(
    h_server: HANDLE,
    p_entries: *mut ULONG,
    p_session_id: *mut SESSIONIDA,
    p_byte_count: *mut ULONG,
    p_index: *mut ULONG,
) -> BOOL {
    if p_entries.is_null()
        || p_session_id.is_null()
        || p_byte_count.is_null()
        || p_index.is_null()
        || !guest::valid(p_entries as usize, size_of::<ULONG>(), true)
        || !guest::valid(p_byte_count as usize, size_of::<ULONG>(), true)
        || !guest::valid(p_index as usize, size_of::<ULONG>(), true)
    {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }

    let max_entries = std::ptr::read_unaligned(p_entries);
    let max_bytes = std::ptr::read_unaligned(p_byte_count);
    let mut cur_idx = std::ptr::read_unaligned(p_index);
    let check_bytes = (max_bytes as usize)
        .min((max_entries as usize).saturating_mul(size_of::<SESSIONIDA>()));
    if check_bytes > 0 && !guest::valid(p_session_id as usize, check_bytes, true) {
        set_last_error(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }

    std::ptr::write_unaligned(p_entries, 0);
    std::ptr::write_unaligned(p_byte_count, 0);

    let sessions = guest_sessions_ansi();
    let entry_size = size_of::<SESSIONIDA>() as ULONG;
    let mut written: ULONG = 0;
    let mut bytes_written: ULONG = 0;

    for (i, item) in sessions.iter().enumerate() {
        if written >= max_entries {
            break;
        }
        let Some(next_bytes) = bytes_written.checked_add(entry_size) else {
            break;
        };
        if next_bytes > max_bytes {
            break;
        }
        if cur_idx == i as ULONG {
            cur_idx = cur_idx.saturating_add(1);
            std::ptr::write_unaligned(p_session_id.add(written as usize), *item);
            written += 1;
            bytes_written = next_bytes;
        }
    }

    std::ptr::write_unaligned(p_entries, written);
    std::ptr::write_unaligned(p_byte_count, bytes_written);
    std::ptr::write_unaligned(p_index, cur_idx);

    if written == 0 {
        set_last_error(ERROR_NO_MORE_ITEMS);
        FALSE
    } else {
        set_last_error(ERROR_SUCCESS);
        TRUE
    }
}

pub unsafe extern "win64" fn WinStationGetLanAdapterNameW(
    h_server: HANDLE,
    lana_id: ULONG,
    pd_name_len: ULONG,
    p_pd_name: LPCWSTR,
    p_length: *mut ULONG,
    pp_lan_adapter_name: *mut LPWSTR,
) -> BOOL {
    if p_length.is_null()
        || pp_lan_adapter_name.is_null()
        || !guest::valid(p_length as usize, size_of::<ULONG>(), true)
        || !guest::valid(pp_lan_adapter_name as usize, size_of::<LPWSTR>(), true)
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(p_length, 0);
    std::ptr::write_unaligned(pp_lan_adapter_name, null_mut());

    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }

    let proto = if lana_id == 0 {
        None
    } else {
        match read_bounded_wide_nul(p_pd_name, pd_name_len as usize) {
            Some(s) => Some(s),
            None => {
                set_last_error(ERROR_INVALID_PARAMETER);
                return FALSE;
            }
        }
    };

    let name = match resolve_lan_adapter_name(lana_id, proto.as_deref()) {
        Ok(n) => n,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };

    let wide = to_wide_z(&name);
    let buf = crate::heap::alloc(wide.len() * 2, true) as LPWSTR;
    if buf.is_null() {
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, buf as *mut u8, wide.len() * 2);
    std::ptr::write_unaligned(p_length, wide.len() as ULONG);
    std::ptr::write_unaligned(pp_lan_adapter_name, buf);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn WinStationGetLanAdapterNameA(
    h_server: HANDLE,
    lana_id: ULONG,
    pd_name_len: ULONG,
    p_pd_name: LPCSTR,
    p_length: *mut ULONG,
    pp_lan_adapter_name: *mut LPSTR,
) -> BOOL {
    if p_length.is_null()
        || pp_lan_adapter_name.is_null()
        || !guest::valid(p_length as usize, size_of::<ULONG>(), true)
        || !guest::valid(pp_lan_adapter_name as usize, size_of::<LPSTR>(), true)
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(p_length, 0);
    std::ptr::write_unaligned(pp_lan_adapter_name, null_mut());

    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }

    let proto = if lana_id == 0 {
        None
    } else {
        match read_bounded_ansi_nul(p_pd_name, pd_name_len as usize) {
            Some(s) => Some(s),
            None => {
                set_last_error(ERROR_INVALID_PARAMETER);
                return FALSE;
            }
        }
    };

    let name = match resolve_lan_adapter_name(lana_id, proto.as_deref()) {
        Ok(n) => n,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };

    let bytes = name.as_bytes();
    let total = bytes.len() + 1;
    let buf = crate::heap::alloc(total, true) as LPSTR;
    if buf.is_null() {
        set_last_error(ERROR_OUTOFMEMORY);
        return FALSE;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len());
    }
    std::ptr::write_unaligned(buf.add(bytes.len()), 0);
    std::ptr::write_unaligned(p_length, total as ULONG);
    std::ptr::write_unaligned(pp_lan_adapter_name, buf);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn _WinStationNotifyLogon(
    _f_user_is_admin: BOOLEAN,
    h_token: HANDLE,
    p_domain: LPCWSTR,
    p_user_name: LPCWSTR,
    p_password: LPCWSTR,
    _f_flags: ULONG,
    p_user_config: *const u8,
    pf_redirected: *mut BOOLEAN,
) -> BOOL {
    if let Err(e) = validate_token(h_token) {
        set_last_error(e);
        return FALSE;
    }

    let domain = if p_domain.is_null() {
        None
    } else {
        match guest::text(p_domain.cast::<u8>(), false, 260) {
            Some(s) => Some(s),
            None => {
                set_last_error(ERROR_INVALID_PARAMETER);
                return FALSE;
            }
        }
    };
    let user_name = if p_user_name.is_null() {
        None
    } else {
        match guest::text(p_user_name.cast::<u8>(), false, 260) {
            Some(s) => Some(s),
            None => {
                set_last_error(ERROR_INVALID_PARAMETER);
                return FALSE;
            }
        }
    };
    if !p_password.is_null() && guest::text(p_password.cast::<u8>(), false, 260).is_none() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !p_user_config.is_null() && !guest::valid(p_user_config as usize, USERCONFIGW_LENGTH, false)
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !pf_redirected.is_null() && !guest::valid(pf_redirected as usize, size_of::<BOOLEAN>(), true)
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let mut cfg = query_current_wts_config();
    if let Some(ref dom) = domain {
        if !dom.is_empty() {
            cfg.LogonDomain = copy_wide_fixed(dom);
        }
    }
    if let Some(ref user) = user_name {
        if !user.is_empty() {
            cfg.LogonUserName = copy_wide_fixed(user);
        }
    }
    if !p_user_config.is_null() {
        let flags0 = std::ptr::read_unaligned(p_user_config.cast::<u32>());
        let work_dir =
            read_unaligned_wide_field(p_user_config, USERCONFIG_OFF_WORKDIR, USERCONFIG_DIR_CHARS);
        let init_prog =
            read_unaligned_wide_field(p_user_config, USERCONFIG_OFF_INITPROG, USERCONFIG_DIR_CHARS);
        let shadow =
            std::ptr::read_unaligned(p_user_config.add(USERCONFIG_OFF_SHADOW).cast::<u32>());

        if !work_dir.is_empty() {
            cfg.WorkDirectory = copy_wide_fixed(&work_dir);
        }
        if !init_prog.is_empty() {
            cfg.InitialProgram = copy_wide_fixed(&init_prog);
        }
        if shadow != 0 {
            cfg.ShadowSettings = shadow;
        }
        if flags0 & USERCONFIG_BIT_AUTO_DRIVES != 0 {
            cfg.fConnectClientDrivesAtLogon = 1;
        }
        if flags0 & USERCONFIG_BIT_AUTO_LPTS != 0 {
            cfg.fConnectPrinterAtLogon = 1;
        }
        if flags0 & USERCONFIG_BIT_DISABLE_CPM != 0 {
            cfg.fDisablePrinterRedirection = 1;
        }
    }
    store_current_wts_config(&mut cfg);

    if !pf_redirected.is_null() {
        std::ptr::write_unaligned(pf_redirected, 0);
    }

    let sid = current_session_id();
    notify_console_windows(WTS_SESSION_LOGON, sid);

    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn _WinStationNotifyLogoff() -> BOOL {
    let sid = current_session_id();

    // Stop any active shadow involving the current session (termsrv!_WinStationNotifyLogoffWorker).
    {
        let mut st = winsta_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = st.shadows.remove(&sid) {
            if entry.peer_session_id != sid {
                if let Some(peer) = st.shadows.get(&entry.peer_session_id) {
                    if peer.peer_session_id == sid {
                        st.shadows.remove(&entry.peer_session_id);
                    }
                }
            }
        }
    }

    // Reset per-session user configuration in guest WTS (termsrv!_ResetUserConfigData).
    let mut cfg = query_current_wts_config();
    cfg.LogonUserName = [0u16; 21];
    cfg.LogonDomain = [0u16; 18];
    cfg.WorkDirectory = [0u16; 261];
    cfg.InitialProgram = [0u16; 261];
    store_current_wts_config(&mut cfg);

    notify_console_windows(WTS_SESSION_LOGOFF, sid);

    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn _WinStationUpdateUserConfig(h_token: HANDLE) -> BOOL {
    if let Err(e) = validate_token(h_token) {
        set_last_error(e);
        return FALSE;
    }
    reload_wts_config_from_reg_key(
        HKEY_CURRENT_USER,
        "Software\\Policies\\Microsoft\\Windows NT\\Terminal Services",
    );
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn _WinStationUpdateSettings(
    h_server: HANDLE,
    settings_class: ULONG,
    _settings_parameters: ULONG,
) -> BOOL {
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    match settings_class {
        WINSTATION_SETTINGS_REGISTRY => {
            reload_wts_config_from_reg_key(
                HKEY_LOCAL_MACHINE,
                "SYSTEM\\CurrentControlSet\\Control\\Terminal Server\\WinStations\\Console",
            );
            set_last_error(ERROR_SUCCESS);
            TRUE
        }
        WINSTATION_SETTINGS_SESSION_DIRECTORY => {
            set_last_error(ERROR_NOT_SUPPORTED);
            FALSE
        }
        _ => {
            set_last_error(ERROR_INVALID_PARAMETER);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn _WinStationReadRegistry(h_server: HANDLE) -> BOOL {
    _WinStationUpdateSettings(h_server, WINSTATION_SETTINGS_REGISTRY, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;
    use crate::misc::winsta::{
        LOGONID_CURRENT, station_ops, WinStationCloseServer, WinStationFreeMemory, WinStationOpenServerA,
        WinStationRegisterConsoleNotification, WinStationRenameW,
        WinStationUnRegisterConsoleNotification, RPC_S_SERVER_UNAVAILABLE, SERVERNAME_CURRENT,
    };
    use crate::strings::{from_ansi, from_wide};

    #[test]
    fn sta98_exports_registered_and_non_stub() {
        for (name, expected) in [
            (
                "WinStationEnumerate_IndexedW",
                WinStationEnumerate_IndexedW as *const (),
            ),
            (
                "WinStationEnumerate_IndexedA",
                WinStationEnumerate_IndexedA as *const (),
            ),
            (
                "WinStationGetLanAdapterNameW",
                WinStationGetLanAdapterNameW as *const (),
            ),
            (
                "WinStationGetLanAdapterNameA",
                WinStationGetLanAdapterNameA as *const (),
            ),
            ("_WinStationNotifyLogon", _WinStationNotifyLogon as *const ()),
            (
                "_WinStationNotifyLogoff",
                _WinStationNotifyLogoff as *const (),
            ),
            (
                "_WinStationUpdateUserConfig",
                _WinStationUpdateUserConfig as *const (),
            ),
            (
                "_WinStationReadRegistry",
                _WinStationReadRegistry as *const (),
            ),
            (
                "_WinStationUpdateSettings",
                _WinStationUpdateSettings as *const (),
            ),
        ] {
            let ptr = crate::lookup("winsta.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }
    }

    #[test]
    fn enumerate_indexed_wide_and_ansi_paging() {
        unsafe {
            let mut entries_raw = [0xAAu8; 8];
            let mut bytes_raw = [0xBBu8; 8];
            let mut idx_raw = [0xCCu8; 8];
            let p_entries = entries_raw.as_mut_ptr().add(1).cast::<ULONG>();
            let p_bytes = bytes_raw.as_mut_ptr().add(1).cast::<ULONG>();
            let p_idx = idx_raw.as_mut_ptr().add(1).cast::<ULONG>();

            // Null pointer rejection -> ERROR_INVALID_USER_BUFFER (1784).
            assert_eq!(
                WinStationEnumerate_IndexedW(
                    SERVERNAME_CURRENT,
                    null_mut(),
                    null_mut(),
                    p_bytes,
                    p_idx,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_USER_BUFFER);

            // Remote server rejection.
            let h_remote = WinStationOpenServerA(b"remote-idx.invalid\0".as_ptr() as LPSTR);
            assert!(!h_remote.is_null());
            let mut one_w = [0u8; size_of::<SESSIONIDW>() + 4];
            let p_sess_w = one_w.as_mut_ptr().add(1).cast::<SESSIONIDW>();
            p_entries.write_unaligned(1);
            p_bytes.write_unaligned(size_of::<SESSIONIDW>() as ULONG);
            p_idx.write_unaligned(0);
            assert_eq!(
                WinStationEnumerate_IndexedW(h_remote, p_entries, p_sess_w, p_bytes, p_idx),
                FALSE
            );
            assert_eq!(last_error(), RPC_S_SERVER_UNAVAILABLE);
            assert_eq!(WinStationCloseServer(h_remote), TRUE);

            // Too-small byte count -> ERROR_NO_MORE_ITEMS.
            p_entries.write_unaligned(1);
            p_bytes.write_unaligned(8);
            p_idx.write_unaligned(0);
            assert_eq!(
                WinStationEnumerate_IndexedW(
                    SERVERNAME_CURRENT,
                    p_entries,
                    p_sess_w,
                    p_bytes,
                    p_idx,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_NO_MORE_ITEMS);
            assert_eq!(p_entries.read_unaligned(), 0);
            assert_eq!(p_bytes.read_unaligned(), 0);

            // Rename console session and page through 1 entry at a time (unaligned).
            let custom = to_wide_z("Sta98Console");
            assert_eq!(
                WinStationRenameW(SERVERNAME_CURRENT, LOGONID_CURRENT, custom.as_ptr()),
                TRUE
            );

            p_idx.write_unaligned(0);
            let mut names_w = Vec::new();
            loop {
                p_entries.write_unaligned(1);
                p_bytes.write_unaligned(size_of::<SESSIONIDW>() as ULONG);
                let ok = WinStationEnumerate_IndexedW(
                    SERVERNAME_CURRENT,
                    p_entries,
                    p_sess_w,
                    p_bytes,
                    p_idx,
                );
                if ok == FALSE {
                    assert_eq!(last_error(), ERROR_NO_MORE_ITEMS);
                    break;
                }
                assert_eq!(p_entries.read_unaligned(), 1);
                assert_eq!(p_bytes.read_unaligned() as usize, size_of::<SESSIONIDW>());
                let rec = p_sess_w.read_unaligned();
                names_w.push((rec.SessionId, from_wide(rec.WinStationName.as_ptr()), rec.State));
            }
            assert!(names_w
                .iter()
                .any(|(sid, nm, st)| *sid == current_session_id()
                    && nm == "Sta98Console"
                    && *st == STATE_ACTIVE));

            // ANSI paging reflects the same sessions.
            let mut one_a = [0u8; size_of::<SESSIONIDA>() + 4];
            let p_sess_a = one_a.as_mut_ptr().add(1).cast::<SESSIONIDA>();
            p_idx.write_unaligned(0);
            let mut names_a = Vec::new();
            loop {
                p_entries.write_unaligned(1);
                p_bytes.write_unaligned(size_of::<SESSIONIDA>() as ULONG);
                let ok = WinStationEnumerate_IndexedA(
                    SERVERNAME_CURRENT,
                    p_entries,
                    p_sess_a,
                    p_bytes,
                    p_idx,
                );
                if ok == FALSE {
                    assert_eq!(last_error(), ERROR_NO_MORE_ITEMS);
                    break;
                }
                assert_eq!(p_entries.read_unaligned(), 1);
                assert_eq!(p_bytes.read_unaligned() as usize, size_of::<SESSIONIDA>());
                let rec = p_sess_a.read_unaligned();
                names_a.push((rec.SessionId, from_ansi(rec.WinStationName.as_ptr()), rec.State));
            }
            assert_eq!(names_a, names_w);

            // Restore default Console name.
            let restore = to_wide_z("Console");
            assert_eq!(
                WinStationRenameW(SERVERNAME_CURRENT, LOGONID_CURRENT, restore.as_ptr()),
                TRUE
            );
        }
    }

    #[test]
    fn get_lan_adapter_name() {
        unsafe {
            // LanaId == 0 returns exact termsrv RT_STRING 0x104 in W and A (unaligned out slots).
            let mut len_raw = [0x55u8; 8];
            let mut ptr_raw = [0x66u8; 16];
            let p_len = len_raw.as_mut_ptr().add(1).cast::<ULONG>();
            let pp_w = ptr_raw.as_mut_ptr().add(1).cast::<LPWSTR>();

            assert_eq!(
                WinStationGetLanAdapterNameW(SERVERNAME_CURRENT, 0, 0, null(), p_len, pp_w),
                TRUE
            );
            let out_w = pp_w.read_unaligned();
            assert!(!out_w.is_null());
            assert_eq!(from_wide(out_w), ALL_LAN_ADAPTERS_TEXT);
            assert_eq!(
                p_len.read_unaligned() as usize,
                ALL_LAN_ADAPTERS_TEXT.len() + 1
            );
            assert_eq!(WinStationFreeMemory(out_w as LPVOID), TRUE);

            let pp_a = ptr_raw.as_mut_ptr().add(1).cast::<LPSTR>();
            assert_eq!(
                WinStationGetLanAdapterNameA(SERVERNAME_CURRENT, 0, 0, null(), p_len, pp_a),
                TRUE
            );
            let out_a = pp_a.read_unaligned();
            assert!(!out_a.is_null());
            assert_eq!(from_ansi(out_a), ALL_LAN_ADAPTERS_TEXT);
            assert_eq!(
                p_len.read_unaligned() as usize,
                ALL_LAN_ADAPTERS_TEXT.len() + 1
            );
            assert_eq!(WinStationFreeMemory(out_a as LPVOID), TRUE);

            // Invalid protocol name and out-of-range LanaId fail honestly.
            let bad_proto = to_wide_z("bogus");
            assert_eq!(
                WinStationGetLanAdapterNameW(
                    SERVERNAME_CURRENT,
                    1,
                    (bad_proto.len() * 2) as ULONG,
                    bad_proto.as_ptr(),
                    p_len,
                    pp_w,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            let tcp_w = to_wide_z("tcp");
            assert_eq!(
                WinStationGetLanAdapterNameW(
                    SERVERNAME_CURRENT,
                    9999,
                    (tcp_w.len() * 2) as ULONG,
                    tcp_w.as_ptr(),
                    p_len,
                    pp_w,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_GEN_FAILURE);

        }
    }

    #[test]
    fn notify_and_registry_config_lifecycle() {
        unsafe {
            let cfg_buf = vec![0u8; station_ops::WINSTATIONCONFIG2W_LENGTH];
            let addr_buf = [0u8; station_ops::STACK_ADDRESS_LENGTH];
            assert_eq!(
                station_ops::_WinStationShadowTarget(
                    SERVERNAME_CURRENT,
                    LOGONID_CURRENT,
                    cfg_buf.as_ptr(),
                    addr_buf.as_ptr(),
                    null(),
                    0,
                    null(),
                    0,
                    null(),
                    0,
                ),
                0
            );
            // _WinStationNotifyLogon rejects null/invalid token, succeeds with real process token.
            assert_eq!(
                _WinStationNotifyLogon(0, null_mut(), null(), null(), null(), 0, null(), null_mut()),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            let mut h_tok: HANDLE = null_mut();
            assert_eq!(
                advapi32::OpenProcessToken(
                    crate::kernel32::process::GetCurrentProcess(),
                    0x0008, // TOKEN_QUERY
                    &mut h_tok,
                ),
                TRUE
            );

            let mut ucfg = vec![0u8; USERCONFIGW_LENGTH];
            let prog_w = to_wide_z("C:\\Sta98\\App.exe");
            let dir_w = to_wide_z("C:\\Sta98");
            ucfg[USERCONFIG_OFF_INITPROG..USERCONFIG_OFF_INITPROG + prog_w.len() * 2]
                .copy_from_slice(std::slice::from_raw_parts(
                    prog_w.as_ptr() as *const u8,
                    prog_w.len() * 2,
                ));
            ucfg[USERCONFIG_OFF_WORKDIR..USERCONFIG_OFF_WORKDIR + dir_w.len() * 2]
                .copy_from_slice(std::slice::from_raw_parts(
                    dir_w.as_ptr() as *const u8,
                    dir_w.len() * 2,
                ));

            let dom_w = to_wide_z("STA98DOM");
            let usr_w = to_wide_z("sta98usr");
            let mut redir_raw = [0xFFu8; 4];
            let p_redir = redir_raw.as_mut_ptr().add(1);

            // Register a stale/non-window HWND and verify _WinStationNotifyLogon prunes it cleanly.
            let stale_hwnd = 0x1234_5678usize as HWND;
            assert_eq!(
                WinStationRegisterConsoleNotification(SERVERNAME_CURRENT, stale_hwnd, 0),
                TRUE
            );

            assert_eq!(
                _WinStationNotifyLogon(
                    1,
                    h_tok,
                    dom_w.as_ptr(),
                    usr_w.as_ptr(),
                    null(),
                    0,
                    ucfg.as_ptr(),
                    p_redir,
                ),
                TRUE
            );
            assert_eq!(
                WinStationUnRegisterConsoleNotification(SERVERNAME_CURRENT, stale_hwnd),
                FALSE
            );
            assert_eq!(last_error(), ERROR_NOT_FOUND);
            assert_eq!(p_redir.read_unaligned(), 0);
            assert_eq!(redir_raw[0], 0xFF);
            assert_eq!(redir_raw[2], 0xFF);

            let got_cfg = query_current_wts_config();
            assert_eq!(from_wide(got_cfg.InitialProgram.as_ptr()), "C:\\Sta98\\App.exe");
            assert_eq!(from_wide(got_cfg.WorkDirectory.as_ptr()), "C:\\Sta98");
            assert_eq!(from_wide(got_cfg.LogonDomain.as_ptr()), "STA98DOM");
            assert_eq!(from_wide(got_cfg.LogonUserName.as_ptr()), "sta98usr");

            // _WinStationNotifyLogoff stops the active shadow and clears user config.
            assert_eq!(_WinStationNotifyLogoff(), TRUE);
            assert_eq!(
                station_ops::query_shadow_info(current_session_id()).ShadowState,
                station_ops::STATE_NO_SHADOW
            );
            let cleared = query_current_wts_config();
            assert!(from_wide(cleared.InitialProgram.as_ptr()).is_empty());
            assert_eq!(cleared.LogonUserName[0], 0);
            assert_eq!(cleared.LogonDomain[0], 0);

            // _WinStationUpdateUserConfig rejects invalid token, reloads HKCU TS policy on valid token.
            assert_eq!(_WinStationUpdateUserConfig(null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            let sub_u = to_wide_z("Software\\Policies\\Microsoft\\Windows NT\\Terminal Services");
            let mut hk_u: HANDLE = null_mut();
            let mut disp = 0u32;
            assert_eq!(
                advapi32::RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    sub_u.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0xF003F, // KEY_ALL_ACCESS
                    null_mut(),
                    &mut hk_u,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            let val_name = to_wide_z("InitialProgram");
            let pol_prog = to_wide_z("C:\\Sta98\\UserPol.exe");
            assert_eq!(
                advapi32::RegSetValueExW(
                    hk_u,
                    val_name.as_ptr(),
                    0,
                    REG_SZ,
                    pol_prog.as_ptr() as *const u8,
                    (pol_prog.len() * 2) as u32,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(_WinStationUpdateUserConfig(h_tok), TRUE);
            assert_eq!(
                from_wide(query_current_wts_config().InitialProgram.as_ptr()),
                "C:\\Sta98\\UserPol.exe"
            );
            let _ = advapi32::RegDeleteValueW(hk_u, val_name.as_ptr());
            let _ = advapi32::RegCloseKey(hk_u);
            let _ = crate::handles::close(h_tok);

            // _WinStationReadRegistry & _WinStationUpdateSettings validate class and reload HKLM.
            assert_eq!(_WinStationUpdateSettings(SERVERNAME_CURRENT, 99, 0), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(_WinStationUpdateSettings(SERVERNAME_CURRENT, 1, 0), FALSE);

            let sub_m = to_wide_z(
                "SYSTEM\\CurrentControlSet\\Control\\Terminal Server\\WinStations\\Console",
            );
            let mut hk_m: HANDLE = null_mut();
            assert_eq!(
                advapi32::RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    sub_m.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0xF003F,
                    null_mut(),
                    &mut hk_m,
                    &mut disp,
                ),
                ERROR_SUCCESS
            );
            let reg_prog = to_wide_z("C:\\Sta98\\MachineReg.exe");
            assert_eq!(
                advapi32::RegSetValueExW(
                    hk_m,
                    val_name.as_ptr(),
                    0,
                    REG_SZ,
                    reg_prog.as_ptr() as *const u8,
                    (reg_prog.len() * 2) as u32,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(_WinStationReadRegistry(SERVERNAME_CURRENT), TRUE);
            assert_eq!(
                from_wide(query_current_wts_config().InitialProgram.as_ptr()),
                "C:\\Sta98\\MachineReg.exe"
            );
            let _ = advapi32::RegDeleteValueW(hk_m, val_name.as_ptr());
            let _ = advapi32::RegCloseKey(hk_m);

            // Restore clean guest WTS config state.
            let _ = _WinStationNotifyLogoff();
        }
    }
}
