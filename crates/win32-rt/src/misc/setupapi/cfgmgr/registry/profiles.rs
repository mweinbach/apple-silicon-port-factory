//! Hardware profiles defined by the guest registry. The current profile ID
//! and names use the same data as Advapi32 GetCurrentHwProfile. No profiles,
//! friendly names or physical docking state are inferred from the host.
//!
//! ABI references: Wine 12.0-rc2 include/setupapi.h and include/cfgmgr32.h,
//! Copyright (C) 2000 Andreas Mohr for CodeWeavers and 2005 Mike McCormack.
//! LGPL-2.1-or-later. Registry names and CSCONFIGFLAG_BITS per regstr.h.

use super::*;
use crate::advapi32::{current_hw_profile_id, hardware_profile_name};

mod details;
pub use details::*;

const PROFILES: &str = r"SYSTEM\CurrentControlSet\Control\IDConfigDB\Hardware Profiles";
const CSCONFIGFLAG_BITS: u32 = 7;

fn ids(names: Vec<String>) -> Vec<u32> {
    let mut registered: Vec<_> = names
        .into_iter()
        .filter_map(|name| {
            let id = name.parse::<u32>().ok()?;
            (id != 0 && name == format!("{id:04}")).then_some(id)
        })
        .collect();
    registered.sort_unstable();
    registered.dedup();
    registered
}

unsafe fn write_profiles(
    profiles: &[u32],
    current: u32,
    out: *mut u32,
    capacity: u32,
    required: *mut u32,
    active: *mut u32,
) -> Result<(), u32> {
    let index = profiles
        .iter()
        .position(|id| *id == current)
        .ok_or(ERROR_NOT_FOUND)?;
    let count = u32::try_from(profiles.len()).map_err(|_| ERROR_INVALID_DATA)?;
    if !accessible(required as usize, 4, true)
        || (!active.is_null() && !accessible(active as usize, 4, true))
        || !accessible(
            out as usize,
            profiles.len().min(capacity as usize) * 4,
            true,
        )
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    required.write_unaligned(count);
    if !active.is_null() {
        active.write_unaligned(index as u32);
    }
    for (index, &id) in profiles.iter().take(capacity as usize).enumerate() {
        out.add(index).write_unaligned(id);
    }
    if capacity < count {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    Ok(())
}

pub unsafe extern "win64" fn SetupDiGetHwProfileList(
    out: *mut u32,
    capacity: u32,
    required: *mut u32,
    active: *mut u32,
) -> BOOL {
    if required.is_null() || (out.is_null() && capacity != 0) {
        return setup_error(ERROR_INVALID_PARAMETER);
    }
    let current = match current_hw_profile_id() {
        Ok(id) => id,
        Err(error) => return setup_error(error),
    };
    let profiles = ids(properties::subkeys(PROFILES));
    devices::finish(write_profiles(
        &profiles, current, out, capacity, required, active,
    ))
}

local_setup_ex!(SetupDiGetHwProfileListExA, SetupDiGetHwProfileList, LPCSTR,
    (out: *mut u32, capacity: u32, required: *mut u32, active: *mut u32));
local_setup_ex!(SetupDiGetHwProfileListExW, SetupDiGetHwProfileList, LPCWSTR,
    (out: *mut u32, capacity: u32, required: *mut u32, active: *mut u32));

unsafe fn friendly_name<T: Unit>(id: u32, out: *mut T, capacity: u32, required: *mut u32) -> BOOL {
    let id = if id == 0 {
        current_hw_profile_id()
    } else {
        Ok(id)
    };
    let result = id
        .and_then(hardware_profile_name)
        .and_then(|name| devices::write_text(&name, out, capacity, required));
    devices::finish(result)
}

pub unsafe extern "win64" fn SetupDiGetHwProfileFriendlyNameA(
    id: u32,
    out: LPSTR,
    capacity: u32,
    required: *mut u32,
) -> BOOL {
    friendly_name(id, out, capacity, required)
}

pub unsafe extern "win64" fn SetupDiGetHwProfileFriendlyNameW(
    id: u32,
    out: LPWSTR,
    capacity: u32,
    required: *mut u32,
) -> BOOL {
    friendly_name(id, out, capacity, required)
}

local_setup_ex!(SetupDiGetHwProfileFriendlyNameExA, SetupDiGetHwProfileFriendlyNameA, LPCSTR,
    (id: u32, out: LPSTR, capacity: u32, required: *mut u32));
local_setup_ex!(SetupDiGetHwProfileFriendlyNameExW, SetupDiGetHwProfileFriendlyNameW, LPCWSTR,
    (id: u32, out: LPWSTR, capacity: u32, required: *mut u32));

fn current_profile() -> Result<u32, u32> {
    current_hw_profile_id().map_err(|error| match error {
        ERROR_INVALID_DATA => CR_INVALID_DATA,
        _ => map_status(error),
    })
}

fn dword(key: &OwnedKey, name: &str) -> Result<u32, u32> {
    let (kind, bytes) = key.query(name, false)?;
    if kind != REG_DWORD {
        return Err(CR_WRONG_TYPE);
    }
    Ok(u32::from_le_bytes(
        bytes.try_into().map_err(|_| CR_INVALID_DATA)?,
    ))
}

fn read_flags(entry: &DevEntry, profile: u32) -> Result<u32, u32> {
    let current = current_profile()?;
    if profile != 0 && profile != current {
        // Config-specific keys elsewhere in SetupAPI use the guest's HKCC
        // mapping for the active profile. Never substitute it for another.
        return Err(CR_CALL_NOT_IMPLEMENTED);
    }
    let registered = format!(r"{PROFILES}\{current:04}");
    let _profile = OwnedKey(open(HKLM, &registered, KEY_QUERY_VALUE, OPEN_EXISTING)?);
    let key = match open_node(entry, KEY_QUERY_VALUE, 0, OPEN_EXISTING, CM_REGISTRY_CONFIG) {
        Ok(key) => OwnedKey(key),
        Err(CR_NO_SUCH_REGISTRY_KEY) => return Ok(0),
        Err(cr) => return Err(cr),
    };
    match dword(&key, "CSConfigFlags") {
        Ok(bits) if bits & !CSCONFIGFLAG_BITS == 0 => Ok(bits),
        Ok(_) => Err(CR_INVALID_DATA),
        Err(CR_NO_SUCH_VALUE) => Ok(0),
        Err(cr) => Err(cr),
    }
}

pub(in super::super::super) fn update_hw_prof_flags(
    entry: &DevEntry,
    profile: u32,
    set_bits: u32,
    clear_bits: u32,
) -> Result<u32, u32> {
    if profile != 0 {
        let current = current_profile()?;
        if profile != current {
            return Err(CR_CALL_NOT_IMPLEMENTED);
        }
        let registered = format!(r"{PROFILES}\{current:04}");
        let _profile = OwnedKey(open(HKLM, &registered, KEY_QUERY_VALUE, OPEN_EXISTING)?);
    }
    let key = OwnedKey(open_node(
        entry,
        KEY_READ_WRITE,
        0,
        OPEN_ALWAYS,
        CM_REGISTRY_CONFIG,
    )?);
    let old = match dword(&key, "CSConfigFlags") {
        Ok(bits) if bits & !CSCONFIGFLAG_BITS == 0 => bits,
        Ok(_) => return Err(CR_INVALID_DATA),
        Err(CR_NO_SUCH_VALUE) => 0,
        Err(cr) => return Err(cr),
    };
    let updated = (old & !clear_bits) | (set_bits & CSCONFIGFLAG_BITS);
    let value_name = to_wide_z("CSConfigFlags");
    let raw = updated.to_le_bytes();
    let status = unsafe {
        crate::advapi32::RegSetValueExW(
            key.0,
            value_name.as_ptr(),
            0,
            REG_DWORD,
            raw.as_ptr(),
            raw.len() as u32,
        )
    };
    if status != 0 {
        return Err(map_status(status));
    }
    Ok(updated)
}

unsafe fn hw_flags<T: Unit>(id: *const T, profile: u32, out: *mut u32, flags: u32) -> u32 {
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    if !accessible(out as usize, 4, true) || id.is_null() {
        return CR_INVALID_POINTER;
    }
    let mut node = 0;
    let result = locate(&mut node, id, 0);
    if result != CR_SUCCESS {
        return result;
    }
    let Some(entry) = device(node) else {
        return CR_NO_SUCH_DEVNODE;
    };
    match read_flags(&entry, profile) {
        Ok(bits) => {
            out.write_unaligned(bits);
            CR_SUCCESS
        }
        Err(cr) => cr,
    }
}

local_cm!(CM_Get_HW_Prof_FlagsA, CM_Get_HW_Prof_Flags_ExA,
(id: LPCSTR, profile: u32, out: *mut u32, flags: u32), {
    hw_flags(id, profile, out, flags)
});
local_cm!(CM_Get_HW_Prof_FlagsW, CM_Get_HW_Prof_Flags_ExW,
(id: LPCWSTR, profile: u32, out: *mut u32, flags: u32), {
    hw_flags(id, profile, out, flags)
});

fn docked() -> Result<BOOL, u32> {
    let current = current_profile()?;
    let path = format!(r"{PROFILES}\{current:04}");
    let key = OwnedKey(open(HKLM, &path, KEY_QUERY_VALUE, OPEN_EXISTING)?);
    match dword(&key, "DockState")? {
        1 | 5 => Ok(FALSE), // DOCKINFO_UNDOCKED, optionally user-supplied
        2 | 6 => Ok(TRUE),  // DOCKINFO_DOCKED
        0 | 4 | 7 => Err(CR_NO_SUCH_VALUE),
        _ => Err(CR_INVALID_DATA),
    }
}

local_cm!(CM_Is_Dock_Station_Present, CM_Is_Dock_Station_Present_Ex, (out: *mut BOOL), {
    if !accessible(out as usize, 4, true) { return CR_INVALID_POINTER; }
    match docked() {
        Ok(present) => {
            out.write_unaligned(present);
            CR_SUCCESS
        }
        Err(cr) => cr,
    }
});

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn list_sizes_and_indexes_use_dwords_and_truncate_complete_ids() {
        let ids = ids(["0007", "bad", "0001", "1", "0000", "0026"]
            .into_iter()
            .map(str::to_owned)
            .collect());
        assert_eq!(ids, [1, 7, 26]);
        unsafe {
            let mut bytes = [0xccu8; 22];
            let out = bytes.as_mut_ptr().add(1).cast::<u32>();
            let req = out.add(3);
            let active = out.add(4);
            assert_eq!(
                write_profiles(&ids, 7, out, 1, req, active),
                Err(ERROR_INSUFFICIENT_BUFFER)
            );
            assert_eq!(
                (
                    out.read_unaligned(),
                    req.read_unaligned(),
                    active.read_unaligned()
                ),
                (1, 3, 1)
            );
            assert_eq!(out.add(1).read_unaligned(), 0xcccccccc);
            assert_eq!(write_profiles(&ids, 26, out, 3, req, active), Ok(()));
            assert_eq!(
                (
                    out.add(1).read_unaligned(),
                    out.add(2).read_unaligned(),
                    active.read_unaligned()
                ),
                (7, 26, 2)
            );
            assert_eq!((bytes[0], bytes[21]), (0xcc, 0xcc));
            assert_eq!(
                write_profiles(&ids, 2, out, 3, req, active),
                Err(ERROR_NOT_FOUND)
            );
        }
    }

    #[test]
    fn remote_and_invalid_profile_queries_do_not_use_local_data() {
        unsafe {
            let mut value = 0xdeadbeef;
            let list: unsafe extern "win64" fn(
                *mut u32,
                u32,
                *mut u32,
                *mut u32,
                LPCSTR,
                *mut c_void,
            ) -> BOOL = SetupDiGetHwProfileListExA;
            assert_eq!(
                crate::lookup("setupapi.dll", "SetupDiGetHwProfileListExA"),
                Some(list as *const ())
            );
            assert_eq!(
                list(
                    null_mut(),
                    0,
                    &mut value,
                    null_mut(),
                    b"other\0".as_ptr(),
                    null_mut()
                ),
                FALSE
            );
            assert_eq!(
                CM_Get_HW_Prof_FlagsA(null(), 0, &mut value, 0),
                CR_INVALID_POINTER
            );
            assert_eq!(CM_Is_Dock_Station_Present(null_mut()), CR_INVALID_POINTER);
            assert_eq!(
                CM_Get_HW_Prof_FlagsW(null(), 0, &mut value, 1),
                CR_INVALID_FLAG
            );
            assert_eq!(value, 0xdeadbeef);
        }
    }
}
