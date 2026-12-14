//! Guest-local WinStation session rename, loopback check, update query, session window
//! messaging, and shadow state machine providers for `winsta.dll`.
//!
//! Corroborated ABI & contracts:
//! - System Informer `phnt/include/winsta.h`:
//!   - `WinStationRenameA` / `WinStationRenameW`
//!   - `WinStationCheckLoopBack`
//!   - `WinStationQueryUpdateRequired`
//!   - `WinStationBroadcastSystemMessage`
//!   - `WinStationSendWindowMessage`
//!   - `WinStationShadow` / `WinStationShadowStop` / `_WinStationShadowTarget`
//!   - `WINSTATIONSHADOW`, `SHADOWSTATECLASS`, `SHADOWCLASS`, `WINSTATIONCONFIG2W_LENGTH` (`0x28E8`),
//!     `STACK_ADDRESS_LENGTH` (`0x80`)
//! - Microsoft `[MS-TSTS]` (`WINSTATIONSHADOW`, `SHADOWSTATECLASS`, `SHADOWCLASS`).
//!
//! Scope (`partial`):
//! - Operates strictly on the guest-local session model (`Services` session 0 + active `Console`
//!   session) and in-process guest `user32` windows.
//! - Rejects remote servers with `RPC_S_SERVER_UNAVAILABLE` (or `RPC_NT_SERVER_UNAVAILABLE`);
//!   performs no cross-session host injection, remote RDP shadowing, or host session mutation.

use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;
use crate::user32::guest;
use crate::user32::{LPARAM, WPARAM};

use super::{
    current_session_id, is_local_server_name, resolve_logon_id, validate_server, winsta_state,
    ERROR_CTX_WINSTATION_NOT_FOUND, RPC_S_SERVER_UNAVAILABLE, WINSTATIONNAME_LENGTH,
};

// WINSTATIONSHADOW / SHADOWSTATECLASS / SHADOWCLASS constants (phnt / [MS-TSTS])
pub const STATE_NO_SHADOW: u32 = 0;
pub const STATE_SHADOWING: u32 = 1;
pub const STATE_SHADOWED: u32 = 2;

pub const SHADOW_ENABLE_INPUT_NOTIFY: u32 = 1;

pub const PROTOCOL_CONSOLE: u32 = 0;

pub const KBDSHIFT: u16 = 0x1;
pub const KBDCTRL: u16 = 0x2;
pub const KBDALT: u16 = 0x4;
const HOTKEY_MODIFIERS_MASK: u16 = KBDSHIFT | KBDCTRL | KBDALT;

pub const WINSTATIONCONFIG2W_LENGTH: usize = 0x28E8; // 10472 bytes (phnt)
pub const STACK_ADDRESS_LENGTH: usize = 0x80; // 128 bytes (phnt)

// WinStation shadow Win32 error codes (winerror.h)
pub const ERROR_CTX_SHADOW_INVALID: u32 = 7050;
pub const ERROR_CTX_SHADOW_NOT_RUNNING: u32 = 7057;

// NTSTATUS codes for _WinStationShadowTarget (ntstatus.h)
const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_INVALID_HANDLE: NTSTATUS = 0xC000_0008u32 as i32;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as i32;
const RPC_NT_SERVER_UNAVAILABLE: NTSTATUS = 0xC002_0017u32 as i32;
const STATUS_CTX_WINSTATION_NOT_FOUND: NTSTATUS = 0xC00A_0016u32 as i32;

// Window message constants validated by WinStationSendWindowMessage (phnt/include/winsta.h)
const WM_SETTINGCHANGE: u32 = 26;
const WM_DEVMODECHANGE: u32 = 27;
const WM_KEYDOWN: u32 = 256;
const WM_KEYUP: u32 = 257;
const WM_POWERBROADCAST: u32 = 536;
const WM_DEVICECHANGE: u32 = 537;
const WM_APPCOMMAND: u32 = 793;

const SMTO_ABORTIFHUNG: u32 = 0x0002;
const MAX_SEND_WINDOW_STR_BYTES: usize = 4096;

/// `WINSTATIONSHADOW` (`phnt/include/winsta.h` / `[MS-TSTS]`, Win64 16 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WINSTATIONSHADOW {
    pub ShadowState: u32,
    pub ShadowClass: u32,
    pub SessionId: ULONG,
    pub ProtocolType: ULONG,
}
const _: () = assert!(std::mem::size_of::<WINSTATIONSHADOW>() == 16);

#[derive(Clone, Debug)]
pub(super) struct ShadowEntry {
    pub state: u32,
    pub class: u32,
    pub peer_session_id: ULONG,
    pub _hotkey_vk: u8,
    pub _hotkey_modifiers: u16,
    pub _client_name: String,
}

pub(super) fn query_shadow_info(session_id: ULONG) -> WINSTATIONSHADOW {
    let st = winsta_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.shadows.get(&session_id) {
        Some(entry) => WINSTATIONSHADOW {
            ShadowState: entry.state,
            ShadowClass: entry.class,
            SessionId: entry.peer_session_id,
            ProtocolType: PROTOCOL_CONSOLE,
        },
        None => WINSTATIONSHADOW {
            ShadowState: STATE_NO_SHADOW,
            ShadowClass: SHADOW_ENABLE_INPUT_NOTIFY,
            SessionId: session_id,
            ProtocolType: PROTOCOL_CONSOLE,
        },
    }
}

fn rename_session_inner(h_server: HANDLE, session_id: ULONG, new_name: &str) -> BOOL {
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    if new_name.is_empty() || new_name.encode_utf16().count() > WINSTATIONNAME_LENGTH {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let (sid, _, _) = match resolve_logon_id(session_id) {
        Ok(v) => v,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };

    let console_id = current_session_id();
    let mut st = winsta_state().lock().unwrap_or_else(|e| e.into_inner());
    let known_ids: &[ULONG] = if console_id == 0 {
        &[0]
    } else {
        &[0, console_id]
    };
    for &other_id in known_ids {
        if other_id == sid {
            continue;
        }
        let other_name = st
            .session_names
            .get(&other_id)
            .map(String::as_str)
            .unwrap_or(if other_id == console_id {
                "Console"
            } else {
                "Services"
            });
        if other_name.eq_ignore_ascii_case(new_name) {
            set_last_error(ERROR_ALREADY_EXISTS);
            return FALSE;
        }
    }
    st.session_names.insert(sid, new_name.to_string());
    set_last_error(ERROR_SUCCESS);
    TRUE
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs (re-exported via misc/winsta.rs `// @exports`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WinStationRenameA(
    h_server: HANDLE,
    session_id: ULONG,
    new_name: LPCSTR,
) -> BOOL {
    if new_name.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(name) = guest::text(new_name, true, WINSTATIONNAME_LENGTH + 2) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    rename_session_inner(h_server, session_id, &name)
}

pub unsafe extern "win64" fn WinStationRenameW(
    h_server: HANDLE,
    session_id: ULONG,
    new_name: LPCWSTR,
) -> BOOL {
    if new_name.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(name) = guest::text(new_name.cast::<u8>(), false, WINSTATIONNAME_LENGTH + 2) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    rename_session_inner(h_server, session_id, &name)
}

pub unsafe extern "win64" fn WinStationCheckLoopBack(
    h_server: HANDLE,
    source_session_id: ULONG,
    target_session_id: ULONG,
    p_loopback: *mut BOOLEAN,
) -> BOOL {
    if p_loopback.is_null() || !guest::valid(p_loopback as usize, 1, true) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    let (src_sid, _, _) = match resolve_logon_id(source_session_id) {
        Ok(v) => v,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    let (dst_sid, _, _) = match resolve_logon_id(target_session_id) {
        Ok(v) => v,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    let is_loopback: BOOLEAN = if src_sid == dst_sid { 1 } else { 0 };
    std::ptr::write_unaligned(p_loopback, is_loopback);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn WinStationQueryUpdateRequired(
    h_server: HANDLE,
    p_update_required: *mut BOOLEAN,
) -> BOOL {
    if p_update_required.is_null() || !guest::valid(p_update_required as usize, 1, true) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    // Guest-local session has no pending Terminal Services update.
    std::ptr::write_unaligned(p_update_required, 0);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn WinStationBroadcastSystemMessage(
    h_server: HANDLE,
    all_sessions: ULONG,
    session_id: ULONG,
    _timeout: ULONG,
    flags: ULONG,
    p_recipients: *mut ULONG,
    message: ULONG,
    wparam: WPARAM,
    lparam: LPARAM,
    p_response: *mut LONG,
) -> BOOL {
    if !p_recipients.is_null() && !guest::valid(p_recipients as usize, 4, true) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !p_response.is_null() && !guest::valid(p_response as usize, 4, true) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }

    let console_id = current_session_id();
    let target_is_interactive = if all_sessions != 0 {
        true
    } else {
        let (sid, _, _) = match resolve_logon_id(session_id) {
            Ok(v) => v,
            Err(e) => {
                set_last_error(e);
                return FALSE;
            }
        };
        sid == console_id
    };

    let mut local_recips = if p_recipients.is_null() {
        0u32
    } else {
        std::ptr::read_unaligned(p_recipients)
    };
    let recips_ptr = if p_recipients.is_null() {
        std::ptr::null_mut()
    } else {
        &mut local_recips as *mut u32
    };

    if !target_is_interactive {
        // Non-interactive Services session (session 0) has no interactive guest windows.
        if !p_response.is_null() {
            std::ptr::write_unaligned(p_response, 1);
        }
        set_last_error(ERROR_SUCCESS);
        return TRUE;
    }

    // No winsta mutex is held here; safe to invoke guest window procedures via user32.
    let res = crate::user32::message::BroadcastSystemMessageW(
        flags,
        recips_ptr,
        message,
        wparam,
        lparam,
    );
    if !p_recipients.is_null() {
        std::ptr::write_unaligned(p_recipients, local_recips);
    }
    if res < 0 {
        if !p_response.is_null() {
            std::ptr::write_unaligned(p_response, res);
        }
        return FALSE;
    }
    if !p_response.is_null() {
        std::ptr::write_unaligned(p_response, res);
    }
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn WinStationSendWindowMessage(
    h_server: HANDLE,
    session_id: ULONG,
    window_handle: ULONG,
    _message_parameter: ULONG_PTR,
    message: ULONG,
    wparam: WPARAM,
    lparam: LPARAM,
    p_result: *mut ULONG,
) -> BOOL {
    if p_result.is_null() || !guest::valid(p_result as usize, 4, true) {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(p_result, 0);

    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    let (sid, _, _) = match resolve_logon_id(session_id) {
        Ok(v) => v,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    if sid != current_session_id() || window_handle == 0 {
        set_last_error(ERROR_INVALID_WINDOW_HANDLE);
        return FALSE;
    }

    let hwnd = (window_handle as usize) as HWND;
    if crate::user32::window::IsWindow(hwnd) == FALSE {
        set_last_error(ERROR_INVALID_WINDOW_HANDLE);
        return FALSE;
    }

    // Enforce documented winsta!WinStationSendWindowMessage non-NULL lParam restrictions
    // (phnt/include/winsta.h: messages 26, 27, 256, 257, 536, 537, 793; UTF-16 < 4096 bytes for 26/27).
    if lparam != 0 {
        match message {
            WM_SETTINGCHANGE | WM_DEVMODECHANGE => {
                let max_units = MAX_SEND_WINDOW_STR_BYTES / 2;
                let Some(s) = guest::text((lparam as usize) as *const u8, false, max_units) else {
                    set_last_error(ERROR_INVALID_PARAMETER);
                    return FALSE;
                };
                if (s.encode_utf16().count() + 1) * 2 >= MAX_SEND_WINDOW_STR_BYTES {
                    set_last_error(ERROR_INVALID_PARAMETER);
                    return FALSE;
                }
            }
            WM_KEYDOWN | WM_KEYUP | WM_POWERBROADCAST | WM_DEVICECHANGE | WM_APPCOMMAND => {}
            _ => {
                set_last_error(ERROR_INVALID_PARAMETER);
                return FALSE;
            }
        }
    }

    // No winsta mutex is held here; safe to dispatch synchronously into guest WndProc.
    let mut lres: usize = 0;
    let ok = crate::user32::message::SendMessageTimeoutW(
        hwnd,
        message,
        wparam,
        lparam,
        SMTO_ABORTIFHUNG,
        5000,
        &mut lres,
    );
    if ok == 0 {
        return FALSE;
    }
    std::ptr::write_unaligned(p_result, lres as ULONG);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn WinStationShadow(
    h_server: HANDLE,
    target_server_name: LPCWSTR,
    target_session_id: ULONG,
    hotkey_vk: u8,
    hotkey_modifiers: u16,
) -> BOOL {
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    if !target_server_name.is_null() {
        let Some(name) = guest::text(target_server_name.cast::<u8>(), false, 260) else {
            set_last_error(ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        if !is_local_server_name(&name) {
            set_last_error(RPC_S_SERVER_UNAVAILABLE);
            return FALSE;
        }
    }
    if hotkey_modifiers & !HOTKEY_MODIFIERS_MASK != 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let (target_sid, _, _) = match resolve_logon_id(target_session_id) {
        Ok(v) => v,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };
    let caller_sid = current_session_id();
    if target_sid == caller_sid {
        // Cannot shadow own session (loopback).
        set_last_error(ERROR_CTX_SHADOW_INVALID);
        return FALSE;
    }

    let mut st = winsta_state().lock().unwrap_or_else(|e| e.into_inner());
    let caller_busy = st
        .shadows
        .get(&caller_sid)
        .is_some_and(|s| s.state != STATE_NO_SHADOW);
    let target_busy = st
        .shadows
        .get(&target_sid)
        .is_some_and(|s| s.state != STATE_NO_SHADOW);
    if caller_busy || target_busy {
        set_last_error(ERROR_CTX_SHADOW_INVALID);
        return FALSE;
    }

    st.shadows.insert(
        caller_sid,
        ShadowEntry {
            state: STATE_SHADOWING,
            class: SHADOW_ENABLE_INPUT_NOTIFY,
            peer_session_id: target_sid,
            _hotkey_vk: hotkey_vk,
            _hotkey_modifiers: hotkey_modifiers,
            _client_name: String::new(),
        },
    );
    st.shadows.insert(
        target_sid,
        ShadowEntry {
            state: STATE_SHADOWED,
            class: SHADOW_ENABLE_INPUT_NOTIFY,
            peer_session_id: caller_sid,
            _hotkey_vk: hotkey_vk,
            _hotkey_modifiers: hotkey_modifiers,
            _client_name: String::new(),
        },
    );
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn WinStationShadowStop(
    h_server: HANDLE,
    session_id: ULONG,
    _b_wait: BOOLEAN,
) -> BOOL {
    if let Err(e) = validate_server(h_server) {
        set_last_error(e);
        return FALSE;
    }
    let (sid, _, _) = match resolve_logon_id(session_id) {
        Ok(v) => v,
        Err(e) => {
            set_last_error(e);
            return FALSE;
        }
    };

    let mut st = winsta_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = st.shadows.get(&sid).cloned() else {
        set_last_error(ERROR_CTX_SHADOW_NOT_RUNNING);
        return FALSE;
    };
    if entry.state == STATE_NO_SHADOW {
        set_last_error(ERROR_CTX_SHADOW_NOT_RUNNING);
        return FALSE;
    }

    st.shadows.remove(&sid);
    if entry.peer_session_id != sid {
        if let Some(peer) = st.shadows.get(&entry.peer_session_id) {
            if peer.peer_session_id == sid {
                st.shadows.remove(&entry.peer_session_id);
            }
        }
    }
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn _WinStationShadowTarget(
    h_server: HANDLE,
    session_id: ULONG,
    p_config: *const u8,
    p_address: *const u8,
    p_module_data: *const u8,
    module_data_length: ULONG,
    p_thinwire_data: *const u8,
    thinwire_data_length: ULONG,
    p_client_name: LPCWSTR,
    client_name_length: ULONG,
) -> NTSTATUS {
    match validate_server(h_server) {
        Ok(()) => {}
        Err(e) if e == RPC_S_SERVER_UNAVAILABLE => return RPC_NT_SERVER_UNAVAILABLE,
        Err(_) => return STATUS_INVALID_HANDLE,
    }
    let (sid, _, _) = match resolve_logon_id(session_id) {
        Ok(v) => v,
        Err(e) if e == ERROR_CTX_WINSTATION_NOT_FOUND => return STATUS_CTX_WINSTATION_NOT_FOUND,
        Err(_) => return STATUS_INVALID_PARAMETER,
    };

    if p_config.is_null()
        || p_address.is_null()
        || !guest::valid(p_config as usize, WINSTATIONCONFIG2W_LENGTH, false)
        || !guest::valid(p_address as usize, STACK_ADDRESS_LENGTH, false)
    {
        return STATUS_INVALID_PARAMETER;
    }
    if module_data_length > 0
        && (p_module_data.is_null()
            || !guest::valid(p_module_data as usize, module_data_length as usize, false))
    {
        return STATUS_INVALID_PARAMETER;
    }
    if thinwire_data_length > 0
        && (p_thinwire_data.is_null()
            || !guest::valid(p_thinwire_data as usize, thinwire_data_length as usize, false))
    {
        return STATUS_INVALID_PARAMETER;
    }

    let client_name = if !p_client_name.is_null() && client_name_length > 0 {
        let max_chars = (client_name_length as usize).min(260);
        let byte_len = max_chars * 2;
        if !guest::valid(p_client_name as usize, byte_len, false) {
            return STATUS_INVALID_PARAMETER;
        }
        let mut units = Vec::with_capacity(max_chars);
        for i in 0..max_chars {
            let u = std::ptr::read_unaligned(p_client_name.add(i));
            if u == 0 {
                break;
            }
            units.push(u);
        }
        String::from_utf16_lossy(&units)
    } else {
        String::new()
    };

    let mut st = winsta_state().lock().unwrap_or_else(|e| e.into_inner());
    let existing = st
        .shadows
        .get(&sid)
        .is_some_and(|s| s.state != STATE_NO_SHADOW);
    if existing {
        return STATUS_INVALID_PARAMETER;
    }
    st.shadows.insert(
        sid,
        ShadowEntry {
            state: STATE_SHADOWED,
            class: SHADOW_ENABLE_INPUT_NOTIFY,
            peer_session_id: sid,
            _hotkey_vk: 0,
            _hotkey_modifiers: 0,
            _client_name: client_name,
        },
    );
    STATUS_SUCCESS
}
