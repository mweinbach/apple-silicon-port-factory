// Ported from Wine 11.23 dlls/rasdlg/ and include/rasdlg.h (LGPL-2.1-or-later)
//! `rasdlg.dll`: Remote Access Common Dialog API.
//!
//! Provides all 35 exports from Wine's `rasdlg.spec`. Interactive RAS dialogs
//! are not presented in headless/non-modem environments and cleanly populate
//! `dwError` with `ERROR_NOT_SUPPORTED` (or `ERROR_INVALID_PARAMETER` when the
//! caller's parameter struct is null/invalid) before returning `FALSE`.

use crate::types::{BOOL, DWORD, FALSE, HANDLE, HWND, LPVOID, TRUE};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const ERROR_SUCCESS: DWORD = 0;
const ERROR_NOT_SUPPORTED: DWORD = 50;
const ERROR_INVALID_PARAMETER: DWORD = 87;

const RAS_MAX_ENTRY_NAME: usize = 256;

// RASENTRYDLGW layout (`rasdlg.h`, `#pragma pack(push, 4)` from `ras.h`).
#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct RasEntryDlgW {
    dw_size: DWORD,
    hwnd_owner: HWND,
    dw_flags: DWORD,
    x_dlg: i32,
    y_dlg: i32,
    sz_entry: [u16; RAS_MAX_ENTRY_NAME + 1],
    dw_error: DWORD,
    reserved: usize,
    reserved2: usize,
}

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct RasEntryDlgA {
    dw_size: DWORD,
    hwnd_owner: HWND,
    dw_flags: DWORD,
    x_dlg: i32,
    y_dlg: i32,
    sz_entry: [u8; RAS_MAX_ENTRY_NAME + 1],
    dw_error: DWORD,
    reserved: usize,
    reserved2: usize,
}

#[derive(Default)]
struct RasDlgState {
    manual_dial_by_location: HashMap<DWORD, bool>,
    srv_running: bool,
    srv_show_icon: bool,
}

fn dlg_state() -> &'static Mutex<RasDlgState> {
    static STATE: OnceLock<Mutex<RasDlgState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(RasDlgState::default()))
}

// ---------------------------------------------------------------------------
// Dialog entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RasEntryDlgW(
    _phonebook: *const u16,
    _entry: *const u16,
    lp_info: *mut c_void,
) -> BOOL {
    if lp_info.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut info = unsafe { std::ptr::read_unaligned(lp_info as *const RasEntryDlgW) };
    info.dw_error = ERROR_NOT_SUPPORTED;
    unsafe { std::ptr::write_unaligned(lp_info as *mut RasEntryDlgW, info) };
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn RasEntryDlgA(
    _phonebook: *const u8,
    _entry: *const u8,
    lp_info: *mut c_void,
) -> BOOL {
    if lp_info.is_null() {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut info = unsafe { std::ptr::read_unaligned(lp_info as *const RasEntryDlgA) };
    info.dw_error = ERROR_NOT_SUPPORTED;
    unsafe { std::ptr::write_unaligned(lp_info as *mut RasEntryDlgA, info) };
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn RasDialDlgA(
    _phonebook: *const u8,
    _entry: *const u8,
    _phone_number: *const u8,
    _lp_info: *mut c_void,
) -> BOOL {
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn RasDialDlgW(
    _phonebook: *const u16,
    _entry: *const u16,
    _phone_number: *const u16,
    _lp_info: *mut c_void,
) -> BOOL {
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn RasPhonebookDlgA(
    _phonebook: *const u8,
    _entry: *const u8,
    _lp_info: *mut c_void,
) -> BOOL {
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn RasPhonebookDlgW(
    _phonebook: *const u16,
    _entry: *const u16,
    _lp_info: *mut c_void,
) -> BOOL {
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn RasMonitorDlgA(
    _device_name: *const u8,
    _lp_info: *mut c_void,
) -> BOOL {
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn RasMonitorDlgW(
    _device_name: *const u16,
    _lp_info: *mut c_void,
) -> BOOL {
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn RasAutodialDisableDlgA(_hwnd: HWND) -> BOOL {
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn RasAutodialDisableDlgW(_hwnd: HWND) -> BOOL {
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn RasAutodialQueryDlgA(
    _hwnd: HWND,
    _address: *const u8,
    _entry: *const u8,
    _timeout: DWORD,
    _auto_dial: *mut BOOL,
) -> BOOL {
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn RasAutodialQueryDlgW(
    _hwnd: HWND,
    _address: *const u16,
    _entry: *const u16,
    _timeout: DWORD,
    _auto_dial: *mut BOOL,
) -> BOOL {
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn RouterEntryDlgA(
    _router: *const u8,
    _phonebook: *const u8,
    _entry: *const u8,
    _lp_info: *mut c_void,
) -> BOOL {
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn RouterEntryDlgW(
    _router: *const u16,
    _phonebook: *const u16,
    _entry: *const u16,
    _lp_info: *mut c_void,
) -> BOOL {
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn DwTerminalDlg(
    _device_type: *const u16,
    _device_name: *const u16,
    _hwnd: HWND,
    _flags: DWORD,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn GetRasDialOutProtocols() -> DWORD {
    // NP_Ip (0x00000004)
    0x0000_0004
}

// ---------------------------------------------------------------------------
// User preferences & manual dial state
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RasUserEnableManualDial(
    _hwnd: HWND,
    f_logon: BOOL,
    f_enable: BOOL,
) -> DWORD {
    let mut st = dlg_state().lock().unwrap();
    st.manual_dial_by_location.insert(f_logon as DWORD, f_enable != FALSE);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasUserGetManualDial(
    _hwnd: HWND,
    f_logon: BOOL,
    pf_enabled: *mut BOOL,
) -> DWORD {
    if pf_enabled.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st = dlg_state().lock().unwrap();
    let on = st.manual_dial_by_location.get(&(f_logon as DWORD)).copied().unwrap_or(false);
    unsafe { std::ptr::write_unaligned(pf_enabled, if on { TRUE } else { FALSE }) };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasUserPrefsDlg(_hwnd: HWND) -> DWORD {
    ERROR_NOT_SUPPORTED
}

// ---------------------------------------------------------------------------
// Incoming Connections Service (RasSrv*) & Wizard (RasWiz*) helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RasSrvAddPropPages(
    _h_misc: HANDLE,
    _pfn_add_page: LPVOID,
    _lparam: usize,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RasSrvAddWizPages(
    _pfn_add_page: LPVOID,
    _lparam: usize,
    _flags: DWORD,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RasSrvAllowConnectionsConfig(pf_allow: *mut BOOL) -> DWORD {
    if pf_allow.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe { std::ptr::write_unaligned(pf_allow, FALSE) };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSrvInitializeService() -> DWORD {
    let mut st = dlg_state().lock().unwrap();
    st.srv_running = true;
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSrvCleanupService() -> DWORD {
    let mut st = dlg_state().lock().unwrap();
    st.srv_running = false;
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSrvEnumConnections(
    _p_conns: LPVOID,
    lpcb: *mut DWORD,
    lpc_conns: *mut DWORD,
) -> DWORD {
    if lpcb.is_null() || lpc_conns.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe {
        std::ptr::write_unaligned(lpcb, 0);
        std::ptr::write_unaligned(lpc_conns, 0);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSrvHangupConnection(_h_conn: HANDLE) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RasSrvIsConnectionConnected(
    _h_conn: HANDLE,
    pf_connected: *mut BOOL,
) -> DWORD {
    if pf_connected.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe { std::ptr::write_unaligned(pf_connected, FALSE) };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSrvIsServiceRunning(pf_running: *mut BOOL) -> DWORD {
    if pf_running.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st = dlg_state().lock().unwrap();
    unsafe { std::ptr::write_unaligned(pf_running, if st.srv_running { TRUE } else { FALSE }) };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasSrvQueryShowIcon(pf_show: *mut BOOL) -> DWORD {
    if pf_show.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let st = dlg_state().lock().unwrap();
    unsafe { std::ptr::write_unaligned(pf_show, if st.srv_show_icon { TRUE } else { FALSE }) };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasWizCreateNewEntry(
    _dw_type: DWORD,
    _pv_data: LPVOID,
    _psz_pbk: *mut u16,
    _psz_entry: *mut u16,
    _pdw_flags: *mut DWORD,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RasWizGetNCCFlags(
    _dw_type: DWORD,
    _pv_data: LPVOID,
    pdw_flags: *mut DWORD,
) -> DWORD {
    if pdw_flags.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe { std::ptr::write_unaligned(pdw_flags, 0) };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasWizGetSuggestedEntryName(
    _dw_type: DWORD,
    _pv_data: LPVOID,
    psz_name: *mut u16,
) -> DWORD {
    if psz_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let default_name: Vec<u16> = "VPN Connection\0".encode_utf16().collect();
    for (idx, u) in default_name.iter().enumerate() {
        unsafe { std::ptr::write_unaligned(psz_name.add(idx), *u) };
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasWizGetUserInputConnectionName(
    _pv_data: LPVOID,
    _psz_name: *mut u16,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RasWizIsEntryRenamable(
    _dw_type: DWORD,
    _pv_data: LPVOID,
    pf_renamable: *mut BOOL,
) -> DWORD {
    if pf_renamable.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe { std::ptr::write_unaligned(pf_renamable, TRUE) };
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RasWizQueryMaxPageCount(_dw_type: DWORD) -> DWORD {
    1
}

pub unsafe extern "win64" fn RasWizSetEntryName(
    _dw_type: DWORD,
    _pv_data: LPVOID,
    _psz_name: *const u16,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ras_entry_dlg_sets_error_and_returns_false() {
        let mut info = RasEntryDlgW {
            dw_size: std::mem::size_of::<RasEntryDlgW>() as DWORD,
            hwnd_owner: std::ptr::null_mut(),
            dw_flags: 0,
            x_dlg: 0,
            y_dlg: 0,
            sz_entry: [0; RAS_MAX_ENTRY_NAME + 1],
            dw_error: 0,
            reserved: 0,
            reserved2: 0,
        };
        let ok = unsafe {
            RasEntryDlgW(
                std::ptr::null(),
                std::ptr::null(),
                &mut info as *mut _ as *mut c_void,
            )
        };
        assert_eq!(ok, FALSE);
        let err = info.dw_error;
        assert_eq!(err, ERROR_NOT_SUPPORTED);
    }

    #[test]
    fn manual_dial_and_service_lifecycle() {
        assert_eq!(
            unsafe { RasUserEnableManualDial(std::ptr::null_mut(), 1, TRUE) },
            ERROR_SUCCESS
        );
        let mut enabled: BOOL = FALSE;
        assert_eq!(
            unsafe { RasUserGetManualDial(std::ptr::null_mut(), 1, &mut enabled) },
            ERROR_SUCCESS
        );
        assert_eq!(enabled, TRUE);

        assert_eq!(unsafe { RasSrvInitializeService() }, ERROR_SUCCESS);
        let mut running: BOOL = FALSE;
        assert_eq!(unsafe { RasSrvIsServiceRunning(&mut running) }, ERROR_SUCCESS);
        assert_eq!(running, TRUE);
        assert_eq!(unsafe { RasSrvCleanupService() }, ERROR_SUCCESS);
        assert_eq!(unsafe { RasSrvIsServiceRunning(&mut running) }, ERROR_SUCCESS);
        assert_eq!(running, FALSE);

        assert_eq!(unsafe { GetRasDialOutProtocols() }, 0x0000_0004);
    }
}
