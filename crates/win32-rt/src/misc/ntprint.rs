//! ntprint.dll: Windows Print Spooler Setup API (`PSetupCreateMonitorInfo`,
//! `PSetupDestroyMonitorInfo`, `PSetupEnumMonitor`, `PSetupIsMonitorInstalled`, etc.).
//!
//! Ported from Wine 11.23 dlls/ntprint/ (LGPL-2.1-or-later).

use crate::misc::winspool_drv::{self, state::*};
use crate::strings::{read_wide_z, read_wide_z_opt, write_wide_z};
use crate::teb::set_last_error;
use crate::types::*;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

struct MonitorInfoList {
    names: Vec<String>,
}

struct NtPrintState {
    next_id: usize,
    monitor_infos: HashMap<usize, MonitorInfoList>,
    dev_info_lists: HashMap<usize, Vec<String>>,
}

fn state() -> &'static Mutex<NtPrintState> {
    static S: OnceLock<Mutex<NtPrintState>> = OnceLock::new();
    S.get_or_init(|| {
        Mutex::new(NtPrintState {
            next_id: 0x4E50_0001,
            monitor_infos: HashMap::new(),
            dev_info_lists: HashMap::new(),
        })
    })
}

pub unsafe extern "win64" fn PSetupCreateMonitorInfo(_unknown1: u32, server: LPWSTR) -> HANDLE {
    let mut needed = 0u32;
    let mut returned = 0u32;
    let ok = winspool_drv::EnumMonitorsW(
        server,
        2,
        std::ptr::null_mut(),
        0,
        &mut needed,
        &mut returned,
    );
    let mut buf = Vec::new();
    let ok2 = if ok == FALSE && crate::teb::last_error() == err::ERROR_INSUFFICIENT_BUFFER {
        buf.resize(needed as usize, 0);
        winspool_drv::EnumMonitorsW(
            server,
            2,
            buf.as_mut_ptr(),
            needed,
            &mut needed,
            &mut returned,
        )
    } else {
        ok
    };
    if ok2 == FALSE {
        return std::ptr::null_mut();
    }
    let mut names = Vec::with_capacity(returned as usize);
    let stride = std::mem::size_of::<MONITOR_INFO_2W>();
    for i in 0..(returned as usize) {
        let mi = std::ptr::read_unaligned(buf.as_ptr().add(i * stride) as *const MONITOR_INFO_2W);
        names.push(read_wide_z(mi.pName, 1024));
    }

    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let id = st.next_id;
    st.next_id = st.next_id.wrapping_add(1).max(0x4E50_0001);
    st.monitor_infos.insert(id, MonitorInfoList { names });
    id as HANDLE
}

pub unsafe extern "win64" fn PSetupDestroyMonitorInfo(monitorinfo: HANDLE) {
    if !monitorinfo.is_null() {
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .monitor_infos
            .remove(&(monitorinfo as usize));
    }
}

pub unsafe extern "win64" fn PSetupEnumMonitor(
    monitorinfo: HANDLE,
    index: u32,
    buffer: LPWSTR,
    psize: *mut u32,
) -> BOOL {
    if monitorinfo.is_null() || psize.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let name_opt = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(mi) = st.monitor_infos.get(&(monitorinfo as usize)) else {
            set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        mi.names.get(index as usize).cloned()
    };
    let Some(name) = name_opt else {
        set_last_error(err::ERROR_NO_MORE_ITEMS);
        return FALSE;
    };
    let needed = (name.encode_utf16().count() + 1) as u32;
    let cap = std::ptr::read_unaligned(psize);
    if buffer.is_null() || cap < needed {
        std::ptr::write_unaligned(psize, needed);
        set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    write_wide_z(buffer, cap as usize, &name);
    TRUE
}

pub unsafe extern "win64" fn PSetupIsMonitorInstalled(
    monitorinfo: HANDLE,
    monitor_name: LPCWSTR,
) -> BOOL {
    let Some(target) = read_wide_z_opt(monitor_name, 1024).filter(|s| !s.is_empty()) else {
        return FALSE;
    };
    if !monitorinfo.is_null() {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mi) = st.monitor_infos.get(&(monitorinfo as usize)) {
            return if mi.names.iter().any(|n| n.eq_ignore_ascii_case(&target)) { TRUE } else { FALSE };
        }
    }
    let sp = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if sp.monitors.iter().any(|m| m.name.eq_ignore_ascii_case(&target)) { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn PSetupIsDriverInstalled(
    server: LPCWSTR,
    driver_name: LPCWSTR,
    _platform: u32,
    _version: u32,
) -> BOOL {
    if validate_server_name(read_wide_z_opt(server, 1024).as_deref()).is_err() {
        return FALSE;
    }
    let Some(target) = read_wide_z_opt(driver_name, 1024).filter(|s| !s.is_empty()) else {
        return FALSE;
    };
    let sp = spooler().lock().unwrap_or_else(|e| e.into_inner());
    if sp.drivers.iter().any(|d| d.name.eq_ignore_ascii_case(&target)) { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn PSetupThisPlatform() -> u32 {
    1 // PlatformAMD64
}

pub unsafe extern "win64" fn PSetupCreatePrinterDeviceInfoList(_hwnd: HWND) -> HANDLE {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let id = st.next_id;
    st.next_id = st.next_id.wrapping_add(1).max(0x4E50_0001);
    st.dev_info_lists.insert(id, Vec::new());
    id as HANDLE
}

pub unsafe extern "win64" fn PSetupDestroyPrinterDeviceInfoList(h_dev_info: HANDLE) -> BOOL {
    if h_dev_info.is_null() {
        return FALSE;
    }
    let removed = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dev_info_lists
        .remove(&(h_dev_info as usize))
        .is_some();
    if removed { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn PSetupDestroyDriverInfo3(p_drv: LPVOID) {
    if !p_drv.is_null() {
        crate::heap::free(p_drv);
    }
}

pub unsafe extern "win64" fn PSetupDestroySelectedDriverInfo(p_info: LPVOID) {
    if !p_info.is_null() {
        crate::heap::free(p_info);
    }
}

pub unsafe extern "win64" fn PSetupFreeDrvField(p_field: LPVOID) {
    if !p_field.is_null() {
        crate::heap::free(p_field);
    }
}

pub unsafe extern "win64" fn PSetupGetPathToSearch(
    _hwnd: HWND,
    _title: LPCWSTR,
    _disk_name: LPCWSTR,
    _file_name: LPCWSTR,
    _flags: u32,
    out_path: LPWSTR,
    cch_out: u32,
) -> BOOL {
    if out_path.is_null() || cch_out == 0 {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let path = r"C:\Windows\INF";
    if (cch_out as usize) <= path.len() {
        set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    write_wide_z(out_path, cch_out as usize, path);
    TRUE
}

pub unsafe extern "win64" fn ClassInstall32(
    _di_func: u32,
    _dev_info: HANDLE,
    _dev_info_data: LPVOID,
) -> u32 {
    0xE000_020E // ERROR_DI_DO_DEFAULT
}

pub unsafe extern "win64" fn PSetupAssociateICMProfiles(_a: LPCWSTR, _b: LPCWSTR) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn PSetupBuildDriversFromPath(
    _h_dev_info: HANDLE,
    _path: LPCWSTR,
    _flags: BOOL,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn PSetupCreateDrvSetupPage(
    _h_dev_info: HANDLE,
    _hwnd: HWND,
) -> HANDLE {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn PSetupDriverInfoFromName(
    _h_dev_info: HANDLE,
    _model: LPCWSTR,
) -> LPVOID {
    set_last_error(ERROR_UNKNOWN_PRINTER_DRIVER);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn PSetupGetDriverInfForPrinter(
    _h_dev_info: HANDLE,
    _printer: LPCWSTR,
    _buf: LPWSTR,
    _pcch: *mut u32,
) -> BOOL {
    set_last_error(err::ERROR_FILE_NOT_FOUND);
    FALSE
}

pub unsafe extern "win64" fn PSetupGetDriverInfo3(_p_selected: LPVOID) -> LPVOID {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn PSetupGetLocalDataField(
    _p_local: LPVOID,
    _field: u32,
    pp_out: *mut LPVOID,
) -> BOOL {
    if !pp_out.is_null() {
        std::ptr::write_unaligned(pp_out, std::ptr::null_mut());
    }
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn PSetupGetSelectedDriverInfo(_h_dev_info: HANDLE) -> LPVOID {
    set_last_error(err::ERROR_NOT_FOUND);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn PSetupInstallICMProfiles(_a: LPCWSTR, _b: LPCWSTR) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn PSetupInstallMonitor(_hwnd: HWND) -> BOOL {
    set_last_error(ERROR_CANCELLED);
    FALSE
}

pub unsafe extern "win64" fn PSetupInstallPrinterDriver(
    _h_dev_info: HANDLE,
    _p_selected: LPVOID,
    _driver_name: LPCWSTR,
    _platform: u32,
    _version: u32,
    _server: LPCWSTR,
    _hwnd: HWND,
    _h_local: HANDLE,
    _flags: u32,
) -> u32 {
    err::ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn PSetupInstallPrinterDriverFromTheWeb(
    _h_dev_info: HANDLE,
    _p_local: LPVOID,
    _platform: u32,
    _server: LPCWSTR,
    _hwnd: HWND,
) -> u32 {
    err::ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn PSetupIsCompatibleDriver(
    _server: LPCWSTR,
    _driver: LPCWSTR,
    _inf: LPCWSTR,
    _platform: u32,
    _version: u32,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn PSetupIsOemDriver(_p_selected: LPVOID) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn PSetupIsTheDriverFoundInInfInstalled(
    _server: LPCWSTR,
    _h_dev_info: HANDLE,
    _p_selected: LPVOID,
    _platform: u32,
    _version: u32,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn PSetupKillBadUserConnections() -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn PSetupPreSelectDriver(
    _h_dev_info: HANDLE,
    _mfg: LPCWSTR,
    _model: LPCWSTR,
) -> BOOL {
    set_last_error(err::ERROR_NOT_FOUND);
    FALSE
}

pub unsafe extern "win64" fn PSetupProcessPrinterAdded(
    _h_dev_info: HANDLE,
    _p_selected: LPVOID,
    _printer_name: LPCWSTR,
    _hwnd: HWND,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn PSetupRefreshDriverList(_h_dev_info: HANDLE) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn PSetupSelectDeviceButtons(
    _h_dev_info: HANDLE,
    _set: u32,
    _clear: u32,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn PSetupSelectDriver(_h_dev_info: HANDLE) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn PSetupSetSelectDevTitleAndInstructions(
    _h_dev_info: HANDLE,
    _title: LPCWSTR,
    _instructions: LPCWSTR,
    _list_label: LPCWSTR,
) -> BOOL {
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::teb::last_error as get_last_error;

    #[test]
    fn monitor_info_create_enum_destroy_and_server_validation() {
        unsafe {
            // Malformed single-backslash server name fails with ERROR_INVALID_NAME
            let mut bad_srv = to_wide_z(r"\LOCALHOST");
            assert!(PSetupCreateMonitorInfo(0, bad_srv.as_mut_ptr()).is_null());
            assert_eq!(get_last_error(), err::ERROR_INVALID_NAME);

            // Local server succeeds and enumerates monitors
            let mi = PSetupCreateMonitorInfo(0, std::ptr::null_mut());
            assert!(!mi.is_null());

            let mut min_sz = 0u32;
            assert_eq!(PSetupEnumMonitor(mi, 0, std::ptr::null_mut(), &mut min_sz), FALSE);
            assert_eq!(get_last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert!(min_sz > 1);

            let mut buf = vec![0u16; min_sz as usize];
            let mut sz = min_sz - 1;
            assert_eq!(PSetupEnumMonitor(mi, 0, buf.as_mut_ptr(), &mut sz), FALSE);
            assert_eq!(get_last_error(), err::ERROR_INSUFFICIENT_BUFFER);

            sz = min_sz;
            assert_eq!(PSetupEnumMonitor(mi, 0, buf.as_mut_ptr(), &mut sz), TRUE);
            let first = read_wide_z(buf.as_ptr(), buf.len());
            assert_eq!(first, "Local Port");

            let local_port = to_wide_z("Local Port");
            assert_eq!(PSetupIsMonitorInstalled(mi, local_port.as_ptr()), TRUE);

            // Past end returns ERROR_NO_MORE_ITEMS
            sz = buf.len() as u32;
            assert_eq!(PSetupEnumMonitor(mi, 99, buf.as_mut_ptr(), &mut sz), FALSE);
            assert_eq!(get_last_error(), err::ERROR_NO_MORE_ITEMS);

            // Destroy preserves last error and handles NULL cleanly
            set_last_error(0x1234);
            PSetupDestroyMonitorInfo(std::ptr::null_mut());
            assert_eq!(get_last_error(), 0x1234);
            PSetupDestroyMonitorInfo(mi);
            assert_eq!(get_last_error(), 0x1234);

            // Driver installed & platform checks
            let def_drv = to_wide_z(DEFAULT_DRIVER_NAME);
            assert_eq!(PSetupIsDriverInstalled(std::ptr::null(), def_drv.as_ptr(), 1, 3), TRUE);
            assert_eq!(PSetupThisPlatform(), 1);
        }
    }
}
