//! Default SetupAPI device state change (`SetupDiChangeState`, `DIF_PROPERTYCHANGE`)
//! and unremove (`SetupDiUnremoveDevice`, `DIF_UNREMOVE`) handlers for guest-created
//! devnodes only. Never mutates host hardware.
//!
//! ABI and constants from Wine 12.0-rc2 include/setupapi.h (`SP_PROPCHANGE_PARAMS`,
//! `SP_UNREMOVEDEVICE_PARAMS`, `DICS_*`, `DI_UNREMOVEDEVICE_CONFIGSPECIFIC`) and
//! Microsoft Learn SetupDiChangeState / SetupDiUnremoveDevice.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const DIF_PROPERTYCHANGE: u32 = 0x12;
const DIF_UNREMOVE: u32 = 0x16;

const DICS_ENABLE: u32 = 1;
const DICS_DISABLE: u32 = 2;
const DICS_PROPCHANGE: u32 = 3;
const DICS_START: u32 = 4;
const DICS_STOP: u32 = 5;

const DICS_FLAG_GLOBAL: u32 = 1;
const DICS_FLAG_CONFIGSPECIFIC: u32 = 2;
const DI_UNREMOVEDEVICE_CONFIGSPECIFIC: u32 = 2;

const CSCONFIGFLAG_DISABLED: u32 = 1;
const CSCONFIGFLAG_DO_NOT_CREATE: u32 = 2;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_NO_SUCH_DEVINST: u32 = 0xe000_020b;
const CR_SUCCESS: u32 = 0;

unsafe fn change_state(set: HANDLE, data: *mut u8) -> Result<(), u32> {
    if data.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let (device, state_change, scope, hw_profile) = with_driver_scope(set, data, |state, _, dev| {
        let Some(dev) = dev.cloned() else {
            return Err(ERROR_INVALID_PARAMETER);
        };
        let raw = state.fixed_class_params(DIF_PROPERTYCHANGE)?;
        if raw.len() != 20 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let state_change = u32::from_le_bytes(raw[8..12].try_into().unwrap());
        let scope = u32::from_le_bytes(raw[12..16].try_into().unwrap());
        let hw_profile = u32::from_le_bytes(raw[16..20].try_into().unwrap());
        Ok((dev, state_change, scope, hw_profile))
    })?;

    match state_change {
        DICS_START | DICS_STOP => {
            if scope != DICS_FLAG_CONFIGSPECIFIC {
                return Err(ERROR_INVALID_PARAMETER);
            }
        }
        DICS_ENABLE | DICS_DISABLE | DICS_PROPCHANGE => {
            if scope == 0 || scope & !(DICS_FLAG_GLOBAL | DICS_FLAG_CONFIGSPECIFIC) != 0 {
                return Err(ERROR_INVALID_PARAMETER);
            }
        }
        _ => return Err(ERROR_INVALID_PARAMETER),
    }

    let DevEntry::Guest(ref node, _) = device else {
        return Err(ERROR_ACCESS_DENIED);
    };
    if !node.present() {
        return Err(ERROR_NO_SUCH_DEVINST);
    }

    match state_change {
        DICS_DISABLE | DICS_STOP => {
            if scope & DICS_FLAG_CONFIGSPECIFIC != 0 {
                cfgmgr::update_hw_prof_flags(&device, hw_profile, CSCONFIGFLAG_DISABLED, 0)
                    .map_err(|cr| cfgmgr::CM_MapCrToWin32Err(cr, ERROR_INVALID_PARAMETER))?;
            }
            let cr = cfgmgr::CM_Disable_DevNode(node.inst, 0);
            if cr != CR_SUCCESS {
                return Err(cfgmgr::CM_MapCrToWin32Err(cr, ERROR_INVALID_PARAMETER));
            }
        }
        DICS_ENABLE | DICS_START => {
            if scope & DICS_FLAG_CONFIGSPECIFIC != 0 {
                cfgmgr::update_hw_prof_flags(&device, hw_profile, 0, CSCONFIGFLAG_DISABLED)
                    .map_err(|cr| cfgmgr::CM_MapCrToWin32Err(cr, ERROR_INVALID_PARAMETER))?;
            }
            let cr = cfgmgr::CM_Enable_DevNode(node.inst, 0);
            if cr != CR_SUCCESS {
                return Err(cfgmgr::CM_MapCrToWin32Err(cr, ERROR_INVALID_PARAMETER));
            }
        }
        DICS_PROPCHANGE => {
            if scope & DICS_FLAG_CONFIGSPECIFIC != 0 {
                cfgmgr::update_hw_prof_flags(&device, hw_profile, 0, 0)
                    .map_err(|cr| cfgmgr::CM_MapCrToWin32Err(cr, ERROR_INVALID_PARAMETER))?;
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}

unsafe fn unremove_device(set: HANDLE, data: *mut u8) -> Result<(), u32> {
    if data.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let (device, scope, hw_profile) = with_driver_scope(set, data, |state, _, dev| {
        let Some(dev) = dev.cloned() else {
            return Err(ERROR_INVALID_PARAMETER);
        };
        let raw = state.fixed_class_params(DIF_UNREMOVE)?;
        if raw.len() != 16 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let scope = u32::from_le_bytes(raw[8..12].try_into().unwrap());
        let hw_profile = u32::from_le_bytes(raw[12..16].try_into().unwrap());
        Ok((dev, scope, hw_profile))
    })?;

    if scope != DI_UNREMOVEDEVICE_CONFIGSPECIFIC {
        return Err(ERROR_INVALID_PARAMETER);
    }

    let DevEntry::Guest(ref node, _) = device else {
        return Err(ERROR_ACCESS_DENIED);
    };
    if !node.present() {
        return Err(ERROR_NO_SUCH_DEVINST);
    }

    cfgmgr::update_hw_prof_flags(
        &device,
        hw_profile,
        0,
        CSCONFIGFLAG_DISABLED | CSCONFIGFLAG_DO_NOT_CREATE,
    )
    .map_err(|cr| cfgmgr::CM_MapCrToWin32Err(cr, ERROR_INVALID_PARAMETER))?;
    let cr = cfgmgr::CM_Enable_DevNode(node.inst, 0);
    if cr != CR_SUCCESS {
        return Err(cfgmgr::CM_MapCrToWin32Err(cr, ERROR_INVALID_PARAMETER));
    }
    Ok(())
}

pub unsafe extern "win64" fn SetupDiChangeState(set: HANDLE, data: *mut u8) -> BOOL {
    finish(change_state(set, data))
}

pub unsafe extern "win64" fn SetupDiUnremoveDevice(set: HANDLE, data: *mut u8) -> BOOL {
    finish(unremove_device(set, data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::teb::last_error;
    use std::ptr::{null, null_mut};

    #[test]
    fn change_state_and_unremove_toggle_guest_devnode_and_hw_profile_flags() {
        unsafe {
            // Seed a guest hardware profile so CM_Get_HW_Prof_FlagsW can observe CSConfigFlags.
            let hklm = 0x8000_0002usize as HANDLE;
            let mut db_key = null_mut();
            let mut db_disp = 0u32;
            let db_path = to_wide_z(r"SYSTEM\CurrentControlSet\Control\IDConfigDB");
            assert_eq!(
                crate::advapi32::RegCreateKeyExW(
                    hklm,
                    db_path.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0x2001f,
                    null_mut(),
                    &mut db_key,
                    &mut db_disp,
                ),
                0
            );
            let cur_cfg = 1u32.to_le_bytes();
            let cur_name = to_wide_z("CurrentConfig");
            assert_eq!(
                crate::advapi32::RegSetValueExW(
                    db_key,
                    cur_name.as_ptr(),
                    0,
                    4, // REG_DWORD
                    cur_cfg.as_ptr(),
                    4,
                ),
                0
            );
            crate::advapi32::RegCloseKey(db_key);
            let mut prof_key = null_mut();
            let mut prof_disp = 0u32;
            let prof_path = to_wide_z(r"SYSTEM\CurrentControlSet\Control\IDConfigDB\Hardware Profiles\0001");
            assert_eq!(
                crate::advapi32::RegCreateKeyExW(
                    hklm,
                    prof_path.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0x2001f,
                    null_mut(),
                    &mut prof_key,
                    &mut prof_disp,
                ),
                0
            );
            crate::advapi32::RegCloseKey(prof_key);

            let class = [0x12u8; 16];
            let set = SetupDiCreateDeviceInfoList(class.as_ptr(), null_mut());
            assert_ne!(set, INVALID_HANDLE_VALUE);

            let mut dev = [0u8; 32];
            dev[0..4].copy_from_slice(&32u32.to_le_bytes());
            let name = to_wide_z("SYNTHSTATE");
            assert_eq!(
                SetupDiCreateDeviceInfoW(
                    set,
                    name.as_ptr(),
                    class.as_ptr(),
                    null(),
                    null_mut(),
                    1, // DICD_GENERATE_ID
                    dev.as_mut_ptr(),
                ),
                TRUE
            );
            assert_eq!(
                SetupDiRegisterDeviceInfo(set, dev.as_mut_ptr(), 0, 0, null_mut(), null_mut()),
                TRUE
            );
            let inst = u32::from_le_bytes(dev[20..24].try_into().unwrap());

            // Calling without class install params fails with ERROR_NO_CLASSINSTALL_PARAMS.
            assert_eq!(SetupDiChangeState(set, dev.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), 0xe000_0215);

            // Disable device via DICS_DISABLE + DICS_FLAG_CONFIGSPECIFIC.
            let mut prop = [0u32; 5];
            prop[0] = 8;
            prop[1] = DIF_PROPERTYCHANGE;
            prop[2] = DICS_DISABLE;
            prop[3] = DICS_FLAG_CONFIGSPECIFIC;
            prop[4] = 0;
            assert_eq!(
                SetupDiSetClassInstallParamsW(set, dev.as_ptr(), prop.as_ptr().cast(), 20),
                TRUE
            );
            assert_eq!(SetupDiChangeState(set, dev.as_mut_ptr()), TRUE);

            let mut status = 0u32;
            let mut problem = 0u32;
            assert_eq!(cfgmgr::CM_Get_DevNode_Status(&mut status, &mut problem, inst, 0), 0);
            assert_eq!(problem, 0x16); // CM_PROB_DISABLED

            let mut dev_id = [0u16; 256];
            assert_eq!(cfgmgr::CM_Get_Device_IDW(inst, dev_id.as_mut_ptr(), 256, 0), 0);
            let mut hw_flags = 0u32;
            assert_eq!(cfgmgr::CM_Get_HW_Prof_FlagsW(dev_id.as_ptr(), 0, &mut hw_flags, 0), 0);
            assert_eq!(hw_flags & CSCONFIGFLAG_DISABLED, CSCONFIGFLAG_DISABLED);

            // Unremove restores the profile flags and clears CM_PROB_DISABLED.
            let mut unrem = [8u32, DIF_UNREMOVE, DI_UNREMOVEDEVICE_CONFIGSPECIFIC, 0];
            assert_eq!(
                SetupDiSetClassInstallParamsW(set, dev.as_ptr(), unrem.as_ptr().cast(), 16),
                TRUE
            );
            assert_eq!(SetupDiUnremoveDevice(set, dev.as_mut_ptr()), TRUE);
            assert_eq!(cfgmgr::CM_Get_DevNode_Status(&mut status, &mut problem, inst, 0), 0);
            assert_eq!(problem, 0);
            assert_eq!(cfgmgr::CM_Get_HW_Prof_FlagsW(dev_id.as_ptr(), 0, &mut hw_flags, 0), 0);
            assert_eq!(hw_flags & (CSCONFIGFLAG_DISABLED | CSCONFIGFLAG_DO_NOT_CREATE), 0);

            // Invalid scope for DICS_STOP is rejected.
            prop[2] = DICS_STOP;
            prop[3] = DICS_FLAG_GLOBAL;
            assert_eq!(
                SetupDiSetClassInstallParamsW(set, dev.as_ptr(), prop.as_ptr().cast(), 20),
                TRUE
            );
            assert_eq!(SetupDiChangeState(set, dev.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // Invalid scope for DIF_UNREMOVE is rejected.
            unrem[2] = 1;
            assert_eq!(
                SetupDiSetClassInstallParamsW(set, dev.as_ptr(), unrem.as_ptr().cast(), 16),
                TRUE
            );
            assert_eq!(SetupDiUnremoveDevice(set, dev.as_mut_ptr()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // Clean up synthetic guest devnode and seeded profile keys.
            assert_eq!(SetupDiRemoveDevice(set, dev.as_ptr()), TRUE);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
            if prof_disp == 1 {
                crate::advapi32::RegDeleteKeyW(hklm, prof_path.as_ptr());
                let hp = to_wide_z(r"SYSTEM\CurrentControlSet\Control\IDConfigDB\Hardware Profiles");
                crate::advapi32::RegDeleteKeyW(hklm, hp.as_ptr());
            }
            if db_disp == 1 {
                crate::advapi32::RegDeleteKeyW(hklm, db_path.as_ptr());
            }
        }
    }
}
