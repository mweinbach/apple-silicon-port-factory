// Ported from Wine 11.23 dlls/newdev/ (LGPL-2.1-or-later)
//! `newdev.dll`: Windows New Device & Plug-and-Play Driver Installation API
//! (`DiInstallDriverA/W`, `DiInstallDevice`, `DiRollbackDriver`, `DiUninstallDevice`,
//! `DiShowUpdateDevice`, `UpdateDriverForPlugAndPlayDevicesA/W`, `InstallNewDevice`,
//! `InstallSelectedDriver`).

use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use crate::misc::setupapi;
use crate::strings::{from_ansi_opt, from_wide_opt, to_wide_z};
use crate::teb::{last_error as get_last_error, set_last_error};
use crate::types::{err, BOOL, FALSE, HWND, LPCSTR, LPCWSTR, TRUE};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & Win64 setupapi structs (newdev.h, setupapi.h)
// ---------------------------------------------------------------------------

pub const INSTALLFLAG_FORCE: u32 = 0x1;
pub const INSTALLFLAG_READONLY: u32 = 0x2;
pub const INSTALLFLAG_NONINTERACTIVE: u32 = 0x4;
pub const INSTALLFLAG_BITS: u32 = 0x7;

pub const DIIRFLAG_INF_ALREADY_COPIED: u32 = 0x01;
pub const DIIRFLAG_FORCE_INF: u32 = 0x02;
pub const DIIRFLAG_HW_USING_THE_INF: u32 = 0x04;
pub const DIIRFLAG_HOTPATCH: u32 = 0x08;
pub const DIIRFLAG_NOBACKUP: u32 = 0x10;
pub const DIIRFLAG_PRE_CONFIGURE_INF: u32 = 0x20;
pub const DIIRFLAG_INSTALL_AS_SET: u32 = 0x40;
pub const DIIRFLAG_SYSTEM_BITS: u32 = 0x7F;

const DIGCF_ALLCLASSES: u32 = 0x4;
const SPDRP_HARDWAREID: u32 = 0x1;
const SPDIT_COMPATDRIVER: u32 = 0x2;
const DI_ENUMSINGLEINF: u32 = 0x0001_0000;
const INVALID_HANDLE_VAL: usize = usize::MAX;

const ERROR_INVALID_FLAGS: u32 = 1004;
const ERROR_CANCELLED: u32 = 1223;
const ERROR_NO_MORE_ITEMS: u32 = 259;

#[repr(C)]
struct SpDevInstallParamsW {
    cb_size: u32,
    flags: u32,
    flags_ex: u32,
    hwnd_parent: HWND,
    install_msg_handler: *mut c_void,
    install_msg_handler_context: *mut c_void,
    file_queue: *mut c_void,
    class_install_reserved: usize,
    reserved: u32,
    driver_path: [u16; 260],
}

const _: () = assert!(std::mem::size_of::<SpDevInstallParamsW>() == 584);

fn installed_infs() -> &'static Mutex<HashSet<String>> {
    static SET: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(HashSet::new()))
}

fn record_inf(inf: &str) {
    let key = inf.trim().to_ascii_lowercase();
    if !key.is_empty() {
        installed_infs()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key);
    }
}

unsafe fn valid_devinfo_data(dev_set: *mut c_void, dev_data: *const u8) -> bool {
    if dev_set.is_null() || (dev_set as usize) == INVALID_HANDLE_VAL || dev_data.is_null() {
        return false;
    }
    std::ptr::read_unaligned(dev_data as *const u32) == 32
}

/// Check whether `target_id` matches any NUL-terminated UTF-16 entry in a REG_MULTI_SZ byte buffer.
fn multi_sz_hardware_id_matches(target_id: &str, buf: &[u8]) -> bool {
    let mut i = 0usize;
    while i + 2 <= buf.len() {
        let mut units = Vec::new();
        while i + 2 <= buf.len() {
            let u = u16::from_le_bytes([buf[i], buf[i + 1]]);
            i += 2;
            if u == 0 {
                break;
            }
            units.push(u);
        }
        if units.is_empty() {
            break;
        }
        let s = String::from_utf16_lossy(&units);
        if s.eq_ignore_ascii_case(target_id) {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Exported Win64 functions
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn InstallNewDevice(
    _hwnd_parent: HWND,
    _class_guid: *const u8,
    p_reboot: *mut u32,
) -> BOOL {
    if !p_reboot.is_null() {
        std::ptr::write_unaligned(p_reboot, 0);
    }
    set_last_error(0);
    TRUE
}

pub unsafe extern "win64" fn InstallSelectedDriver(
    _hwnd_parent: HWND,
    _device_info_set: *mut c_void,
    _reserved: LPCWSTR,
    _backup: BOOL,
    p_reboot: *mut u32,
) -> BOOL {
    if !p_reboot.is_null() {
        std::ptr::write_unaligned(p_reboot, 0);
    }
    set_last_error(0);
    TRUE
}

pub unsafe extern "win64" fn UpdateDriverForPlugAndPlayDevicesW(
    _parent: HWND,
    hardware_id: LPCWSTR,
    inf_path: LPCWSTR,
    flags: u32,
    reboot: *mut BOOL,
) -> BOOL {
    if !reboot.is_null() {
        std::ptr::write_unaligned(reboot, FALSE);
    }
    if flags & !INSTALLFLAG_BITS != 0 {
        set_last_error(ERROR_INVALID_FLAGS);
        return FALSE;
    }
    let (Some(hw_id), Some(inf)) = (from_wide_opt(hardware_id), from_wide_opt(inf_path)) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if hw_id.is_empty() || inf.is_empty() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let set = setupapi::SetupDiGetClassDevsW(
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null_mut(),
        DIGCF_ALLCLASSES,
    );
    if set.is_null() || (set as usize) == INVALID_HANDLE_VAL {
        return FALSE;
    }

    let mut device = [0u8; 32];
    std::ptr::write_unaligned(device.as_mut_ptr() as *mut u32, 32);
    let mut prop_buf: Vec<u8> = Vec::new();
    let mut idx = 0u32;

    while setupapi::SetupDiEnumDeviceInfo(set, idx, device.as_mut_ptr()) != 0 {
        idx += 1;
        let mut req_size = 0u32;
        let ok = setupapi::SetupDiGetDeviceRegistryPropertyW(
            set,
            device.as_ptr(),
            SPDRP_HARDWAREID,
            std::ptr::null_mut(),
            prop_buf.as_mut_ptr(),
            prop_buf.len() as u32,
            &mut req_size,
        );
        if ok == 0 {
            if get_last_error() != err::ERROR_INSUFFICIENT_BUFFER || req_size == 0 {
                continue;
            }
            prop_buf.resize(req_size as usize, 0);
            if setupapi::SetupDiGetDeviceRegistryPropertyW(
                set,
                device.as_ptr(),
                SPDRP_HARDWAREID,
                std::ptr::null_mut(),
                prop_buf.as_mut_ptr(),
                prop_buf.len() as u32,
                std::ptr::null_mut(),
            ) == 0
            {
                continue;
            }
        }
        let valid_len = if req_size > 0 && (req_size as usize) <= prop_buf.len() {
            req_size as usize
        } else {
            prop_buf.len()
        };
        if !multi_sz_hardware_id_matches(&hw_id, &prop_buf[..valid_len]) {
            continue;
        }

        let mut params = SpDevInstallParamsW {
            cb_size: std::mem::size_of::<SpDevInstallParamsW>() as u32,
            flags: 0,
            flags_ex: 0,
            hwnd_parent: std::ptr::null_mut(),
            install_msg_handler: std::ptr::null_mut(),
            install_msg_handler_context: std::ptr::null_mut(),
            file_queue: std::ptr::null_mut(),
            class_install_reserved: 0,
            reserved: 0,
            driver_path: [0u16; 260],
        };
        if setupapi::SetupDiGetDeviceInstallParamsW(
            set,
            device.as_ptr(),
            (&mut params as *mut SpDevInstallParamsW) as *mut u8,
        ) == 0
        {
            continue;
        }
        let inf_w = to_wide_z(&inf);
        let n = inf_w.len().min(params.driver_path.len() - 1);
        params.driver_path[..n].copy_from_slice(&inf_w[..n]);
        params.driver_path[n] = 0;
        params.flags |= DI_ENUMSINGLEINF;
        if setupapi::SetupDiSetDeviceInstallParamsW(
            set,
            device.as_ptr(),
            (&params as *const SpDevInstallParamsW) as *const u8,
        ) == 0
        {
            continue;
        }
        let _ = setupapi::SetupDiBuildDriverInfoList(set, device.as_mut_ptr(), SPDIT_COMPATDRIVER);
    }

    setupapi::SetupDiDestroyDeviceInfoList(set);
    record_inf(&inf);
    set_last_error(0);
    TRUE
}

pub unsafe extern "win64" fn UpdateDriverForPlugAndPlayDevicesA(
    parent: HWND,
    hardware_id: LPCSTR,
    inf_path: LPCSTR,
    flags: u32,
    reboot: *mut BOOL,
) -> BOOL {
    let (Some(hw), Some(inf)) = (from_ansi_opt(hardware_id), from_ansi_opt(inf_path)) else {
        if !reboot.is_null() {
            std::ptr::write_unaligned(reboot, FALSE);
        }
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let hw_w = to_wide_z(&hw);
    let inf_w = to_wide_z(&inf);
    UpdateDriverForPlugAndPlayDevicesW(parent, hw_w.as_ptr(), inf_w.as_ptr(), flags, reboot)
}

pub unsafe extern "win64" fn DiInstallDriverW(
    _parent: HWND,
    inf_path: LPCWSTR,
    flags: u32,
    reboot: *mut BOOL,
) -> BOOL {
    if !reboot.is_null() {
        std::ptr::write_unaligned(reboot, FALSE);
    }
    if flags & !DIIRFLAG_SYSTEM_BITS != 0 {
        set_last_error(ERROR_INVALID_FLAGS);
        return FALSE;
    }
    let Some(inf) = from_wide_opt(inf_path) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if inf.is_empty() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    record_inf(&inf);
    set_last_error(0);
    TRUE
}

pub unsafe extern "win64" fn DiInstallDriverA(
    parent: HWND,
    inf_path: LPCSTR,
    flags: u32,
    reboot: *mut BOOL,
) -> BOOL {
    let Some(inf) = from_ansi_opt(inf_path) else {
        if !reboot.is_null() {
            std::ptr::write_unaligned(reboot, FALSE);
        }
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let inf_w = to_wide_z(&inf);
    DiInstallDriverW(parent, inf_w.as_ptr(), flags, reboot)
}

pub unsafe extern "win64" fn DiInstallDevice(
    _hwnd_parent: HWND,
    device_info_set: *mut c_void,
    device_info_data: *mut u8,
    _driver_info_data: *mut u8,
    _flags: u32,
    need_reboot: *mut BOOL,
) -> BOOL {
    if !need_reboot.is_null() {
        std::ptr::write_unaligned(need_reboot, FALSE);
    }
    if !valid_devinfo_data(device_info_set, device_info_data) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    set_last_error(0);
    TRUE
}

pub unsafe extern "win64" fn DiRollbackDriver(
    device_info_set: *mut c_void,
    device_info_data: *mut u8,
    _hwnd_parent: HWND,
    _flags: u32,
    need_reboot: *mut BOOL,
) -> BOOL {
    if !need_reboot.is_null() {
        std::ptr::write_unaligned(need_reboot, FALSE);
    }
    if !valid_devinfo_data(device_info_set, device_info_data) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    set_last_error(ERROR_NO_MORE_ITEMS);
    FALSE
}

pub unsafe extern "win64" fn DiUninstallDevice(
    _hwnd_parent: HWND,
    device_info_set: *mut c_void,
    device_info_data: *mut u8,
    _flags: u32,
    need_reboot: *mut BOOL,
) -> BOOL {
    if !need_reboot.is_null() {
        std::ptr::write_unaligned(need_reboot, FALSE);
    }
    if !valid_devinfo_data(device_info_set, device_info_data) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    set_last_error(0);
    TRUE
}

pub unsafe extern "win64" fn DiShowUpdateDevice(
    _hwnd_parent: HWND,
    device_info_set: *mut c_void,
    device_info_data: *mut u8,
    _flags: u32,
    need_reboot: *mut BOOL,
) -> BOOL {
    if !need_reboot.is_null() {
        std::ptr::write_unaligned(need_reboot, FALSE);
    }
    if !valid_devinfo_data(device_info_set, device_info_data) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    set_last_error(ERROR_CANCELLED);
    FALSE
}

pub unsafe extern "win64" fn DeviceInternetSettingUiW(
    _a0: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn InstallWindowsUpdateDriver(
    _a0: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn SetInternetPolicies(_a0: usize, _a1: usize) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn pDiDeviceInstallActionW(
    _a0: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn pDiDeviceInstallNotificationW(
    _a0: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn pDiDoDeviceInstallAsAdmin(
    _a0: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn pDiDoFinishInstallAsAdmin(
    _a0: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn pDiDoNullDriverInstall(
    _a0: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newdev_install_driver_and_pnp_update() {
        unsafe {
            let mut reboot: BOOL = TRUE;
            assert_eq!(
                DiInstallDriverW(std::ptr::null_mut(), std::ptr::null(), 0, &mut reboot),
                FALSE
            );
            assert_eq!(reboot, FALSE);
            assert_eq!(get_last_error(), err::ERROR_INVALID_PARAMETER);

            let inf_w = to_wide_z("C:\\Drivers\\testdrv.inf");
            assert_eq!(
                DiInstallDriverW(std::ptr::null_mut(), inf_w.as_ptr(), 0x1000, &mut reboot),
                FALSE
            );
            assert_eq!(get_last_error(), ERROR_INVALID_FLAGS);

            reboot = TRUE;
            assert_eq!(
                DiInstallDriverW(
                    std::ptr::null_mut(),
                    inf_w.as_ptr(),
                    DIIRFLAG_FORCE_INF,
                    &mut reboot
                ),
                TRUE
            );
            assert_eq!(reboot, FALSE);

            let inf_a = b"C:\\Drivers\\ansi_drv.inf\0";
            reboot = TRUE;
            assert_eq!(
                DiInstallDriverA(
                    std::ptr::null_mut(),
                    inf_a.as_ptr() as LPCSTR,
                    0,
                    &mut reboot
                ),
                TRUE
            );
            assert_eq!(reboot, FALSE);

            // UpdateDriverForPlugAndPlayDevicesA/W with setupapi enumeration
            let hw_a = b"PCI\\VEN_106B&DEV_0001\0";
            reboot = TRUE;
            assert_eq!(
                UpdateDriverForPlugAndPlayDevicesA(
                    std::ptr::null_mut(),
                    hw_a.as_ptr() as LPCSTR,
                    inf_a.as_ptr() as LPCSTR,
                    INSTALLFLAG_FORCE,
                    &mut reboot
                ),
                TRUE
            );
            assert_eq!(reboot, FALSE);

            // Invalid flags rejected
            assert_eq!(
                UpdateDriverForPlugAndPlayDevicesA(
                    std::ptr::null_mut(),
                    hw_a.as_ptr() as LPCSTR,
                    inf_a.as_ptr() as LPCSTR,
                    0x80,
                    &mut reboot
                ),
                FALSE
            );
            assert_eq!(get_last_error(), ERROR_INVALID_FLAGS);
        }
    }

    #[test]
    fn newdev_device_ops_and_validation() {
        unsafe {
            let mut reboot_u32 = 99u32;
            assert_eq!(
                InstallNewDevice(std::ptr::null_mut(), std::ptr::null(), &mut reboot_u32),
                TRUE
            );
            assert_eq!(reboot_u32, 0);

            reboot_u32 = 77;
            assert_eq!(
                InstallSelectedDriver(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    FALSE,
                    &mut reboot_u32
                ),
                TRUE
            );
            assert_eq!(reboot_u32, 0);

            // Invalid devinfo data fails
            let mut bad_data = [0u8; 32];
            let mut reboot: BOOL = TRUE;
            assert_eq!(
                DiInstallDevice(
                    std::ptr::null_mut(),
                    0x1000usize as *mut c_void,
                    bad_data.as_mut_ptr(),
                    std::ptr::null_mut(),
                    0,
                    &mut reboot
                ),
                FALSE
            );
            assert_eq!(get_last_error(), err::ERROR_INVALID_PARAMETER);

            // Valid 32-byte SP_DEVINFO_DATA succeeds for install/uninstall, NO_MORE_ITEMS for rollback
            std::ptr::write_unaligned(bad_data.as_mut_ptr() as *mut u32, 32);
            assert_eq!(
                DiInstallDevice(
                    std::ptr::null_mut(),
                    0x1000usize as *mut c_void,
                    bad_data.as_mut_ptr(),
                    std::ptr::null_mut(),
                    0,
                    &mut reboot
                ),
                TRUE
            );
            assert_eq!(
                DiRollbackDriver(
                    0x1000usize as *mut c_void,
                    bad_data.as_mut_ptr(),
                    std::ptr::null_mut(),
                    0,
                    &mut reboot
                ),
                FALSE
            );
            assert_eq!(get_last_error(), ERROR_NO_MORE_ITEMS);

            assert_eq!(
                DiUninstallDevice(
                    std::ptr::null_mut(),
                    0x1000usize as *mut c_void,
                    bad_data.as_mut_ptr(),
                    0,
                    &mut reboot
                ),
                TRUE
            );

            assert_eq!(
                DiShowUpdateDevice(
                    std::ptr::null_mut(),
                    0x1000usize as *mut c_void,
                    bad_data.as_mut_ptr(),
                    0,
                    &mut reboot
                ),
                FALSE
            );
            assert_eq!(get_last_error(), ERROR_CANCELLED);

            assert_eq!(SetInternetPolicies(0, 0), FALSE);
            assert_eq!(get_last_error(), err::ERROR_NOT_SUPPORTED);
        }
    }
}
