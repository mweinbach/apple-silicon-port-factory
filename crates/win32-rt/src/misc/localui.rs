//! localui.dll: Local Print Monitor User Interface (`InitializePrintMonitorUI`).
//!
//! Ported from Wine 11.23 dlls/localui/ (LGPL-2.1-or-later).

use crate::misc::winspool_drv::{self, state::*};
use crate::strings::{read_wide_z_opt, to_wide_z};
use crate::teb::set_last_error;
use crate::types::*;
use std::ffi::c_void;
use std::sync::Once;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

#[repr(C)]
pub struct MONITORUI {
    pub dwMonitorUISize: u32,
    pub pfnAddPortUI: *const c_void,
    pub pfnConfigurePortUI: *const c_void,
    pub pfnDeletePortUI: *const c_void,
}

unsafe impl Sync for MONITORUI {}

const _: () = assert!(std::mem::size_of::<MONITORUI>() == 32);

unsafe fn open_xcv_by_name(prefix: &str, name: LPCWSTR) -> Option<HANDLE> {
    let target = read_wide_z_opt(name, 1024).filter(|s| !s.is_empty())?;
    let mut full = to_wide_z(&format!("{prefix}{target}"));
    let mut pd = PRINTER_DEFAULTSW {
        pDatatype: std::ptr::null_mut(),
        pDevMode: std::ptr::null_mut(),
        DesiredAccess: 0x0000_0001, // SERVER_ACCESS_ADMINISTER
    };
    let mut h: HANDLE = std::ptr::null_mut();
    if winspool_drv::OpenPrinterW(full.as_mut_ptr(), &mut h, &mut pd) != FALSE && !h.is_null() {
        Some(h)
    } else {
        None
    }
}

unsafe extern "win64" fn localui_AddPortUI(
    _server: LPCWSTR,
    _hwnd: HWND,
    monitor_name: LPCWSTR,
    pp_port_name: *mut LPWSTR,
) -> BOOL {
    if !pp_port_name.is_null() {
        std::ptr::write_unaligned(pp_port_name, std::ptr::null_mut());
    }
    let Some(h_xcv) = open_xcv_by_name(",XcvMonitor ", monitor_name) else {
        set_last_error(ERROR_UNKNOWN_PORT);
        return FALSE;
    };
    winspool_drv::ClosePrinter(h_xcv);
    // Headless runtime: no interactive dialog shown, report user cancel.
    set_last_error(ERROR_CANCELLED);
    FALSE
}

unsafe extern "win64" fn localui_ConfigurePortUI(
    _server: LPCWSTR,
    _hwnd: HWND,
    port_name: LPCWSTR,
) -> BOOL {
    let Some(h_xcv) = open_xcv_by_name(",XcvPort ", port_name) else {
        set_last_error(ERROR_UNKNOWN_PORT);
        return FALSE;
    };
    winspool_drv::ClosePrinter(h_xcv);
    set_last_error(ERROR_CANCELLED);
    FALSE
}

unsafe extern "win64" fn localui_DeletePortUI(
    _server: LPCWSTR,
    _hwnd: HWND,
    port_name: LPCWSTR,
) -> BOOL {
    let Some(port) = read_wide_z_opt(port_name, 1024).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let Some(h_xcv) = open_xcv_by_name(",XcvPort ", port_name) else {
        set_last_error(ERROR_UNKNOWN_PORT);
        return FALSE;
    };
    let cmd = to_wide_z("DeletePort");
    let mut port_w = to_wide_z(&port);
    let mut dummy = 0u32;
    let mut needed = 0u32;
    let mut status = 0u32;
    let ok = winspool_drv::XcvDataW(
        h_xcv,
        cmd.as_ptr(),
        port_w.as_mut_ptr() as *mut u8,
        (port_w.len() * 2) as u32,
        &mut dummy as *mut u32 as *mut u8,
        0,
        &mut needed,
        &mut status,
    );
    winspool_drv::ClosePrinter(h_xcv);
    if ok != FALSE {
        if status != err::ERROR_SUCCESS {
            set_last_error(status);
            return FALSE;
        }
        return TRUE;
    }
    FALSE
}

static REGISTER_ONCE: Once = Once::new();
static LOCAL_MONITOR_UI: MONITORUI = MONITORUI {
    dwMonitorUISize: std::mem::size_of::<MONITORUI>() as u32,
    pfnAddPortUI: localui_AddPortUI as *const c_void,
    pfnConfigurePortUI: localui_ConfigurePortUI as *const c_void,
    pfnDeletePortUI: localui_DeletePortUI as *const c_void,
};

pub unsafe extern "win64" fn InitializePrintMonitorUI() -> *const MONITORUI {
    REGISTER_ONCE.call_once(|| {
        crate::com::register_vtable_ptrs(&[
            localui_AddPortUI as *const () as usize,
            localui_ConfigurePortUI as *const () as usize,
            localui_DeletePortUI as *const () as usize,
        ]);
    });
    &LOCAL_MONITOR_UI
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error as get_last_error;

    #[test]
    fn monitor_ui_table_and_validation() {
        unsafe {
            let ui = InitializePrintMonitorUI();
            assert!(!ui.is_null());
            let sz = (*ui).dwMonitorUISize as usize;
            assert_eq!(sz, std::mem::size_of::<MONITORUI>());
            assert_eq!((sz - std::mem::size_of::<u32>()) / std::mem::size_of::<*const c_void>(), 3);
            assert!(!(*ui).pfnAddPortUI.is_null());
            assert!(!(*ui).pfnConfigurePortUI.is_null());
            assert!(!(*ui).pfnDeletePortUI.is_null());

            // Unknown monitor/port fails with ERROR_UNKNOWN_PORT
            assert_eq!(
                localui_AddPortUI(std::ptr::null(), std::ptr::null_mut(), std::ptr::null(), std::ptr::null_mut()),
                FALSE
            );
            assert_eq!(get_last_error(), ERROR_UNKNOWN_PORT);

            let bad = to_wide_z("does_not_exist_mon");
            assert_eq!(
                localui_ConfigurePortUI(std::ptr::null(), std::ptr::null_mut(), bad.as_ptr()),
                FALSE
            );
            assert_eq!(get_last_error(), ERROR_UNKNOWN_PORT);

            // Valid monitor ("Local Port") cancels cleanly in headless mode
            let good_mon = to_wide_z("Local Port");
            let mut out_port: LPWSTR = 0x1234usize as LPWSTR;
            assert_eq!(
                localui_AddPortUI(std::ptr::null(), std::ptr::null_mut(), good_mon.as_ptr(), &mut out_port),
                FALSE
            );
            assert_eq!(get_last_error(), ERROR_CANCELLED);
            assert!(out_port.is_null());

            // DeletePortUI removes a newly added test port
            let mut test_port = to_wide_z("LOCALUI_TEST_PORT:");
            let mut pi = PORT_INFO_1W { pName: test_port.as_mut_ptr() };
            let mut mon = to_wide_z("Local Port");
            assert_eq!(
                winspool_drv::AddPortExW(
                    std::ptr::null_mut(),
                    1,
                    &mut pi as *mut PORT_INFO_1W as *mut u8,
                    mon.as_mut_ptr(),
                ),
                TRUE
            );
            assert_eq!(
                localui_DeletePortUI(std::ptr::null(), std::ptr::null_mut(), test_port.as_ptr()),
                TRUE
            );
        }
    }
}
