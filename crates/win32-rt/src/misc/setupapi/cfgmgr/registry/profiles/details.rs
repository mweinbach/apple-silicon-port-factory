//! HWPROFILEINFO, current-profile configuration flags and docking. This uses
//! the guest's IDConfigDB just like SetupDiGetHwProfileList. The structure
//! differs from Advapi32's HW_PROFILE_INFO despite the similar names.
//! ABI and constants from cfgmgr32.h and regstr.h.
use super::*;

const CR_NO_MORE_HW_PROFILES: u32 = 0x23;

unsafe fn profile<T: Unit>(index: u32, out: *mut u8, flags: u32) -> Result<(), u32> {
    let width = std::mem::size_of::<T>();
    let bytes = 8 + 80 * width;
    if flags != 0 {
        return Err(CR_INVALID_FLAG);
    }
    if !accessible(out as usize, bytes, true) {
        return Err(CR_INVALID_POINTER);
    }
    let id = if index == u32::MAX {
        current_profile()?
    } else {
        let profiles = ids(properties::subkeys(PROFILES));
        *profiles.get(index as usize).ok_or(CR_NO_MORE_HW_PROFILES)?
    };
    let name = hardware_profile_name(id).map_err(|err| match err {
        ERROR_INSUFFICIENT_BUFFER => CR_BUFFER_SMALL,
        ERROR_INVALID_DATA => CR_INVALID_DATA,
        _ => map_status(err),
    })?;
    let key = OwnedKey(open(
        HKLM,
        &format!(r"{PROFILES}\{id:04}"),
        KEY_QUERY_VALUE,
        OPEN_EXISTING,
    )?);
    let dock: u32 = match dword(&key, "DockState") {
        Ok(1 | 5) => 1,
        Ok(2 | 6) => 2,
        Ok(0 | 4 | 7) | Err(CR_NO_SUCH_VALUE) => 0,
        Ok(_) => return Err(CR_INVALID_DATA),
        Err(cr) => return Err(cr),
    };
    let chars = T::encode(&name);
    if chars.len() >= 80 {
        return Err(CR_BUFFER_SMALL);
    }
    out.cast::<u32>().write_unaligned(id);
    out.add(4).write_bytes(0, 80 * width);
    copy_units(out.add(4).cast::<T>(), &chars);
    out.add(bytes - 4).cast::<u32>().write_unaligned(dock);
    Ok(())
}
local_cm!(CM_Get_Hardware_Profile_InfoA, CM_Get_Hardware_Profile_Info_ExA,
    (index:u32,out:*mut u8,flags:u32),{profile::<u8>(index,out,flags).err().unwrap_or(CR_SUCCESS)});
local_cm!(CM_Get_Hardware_Profile_InfoW, CM_Get_Hardware_Profile_Info_ExW,
    (index:u32,out:*mut u8,flags:u32),{profile::<u16>(index,out,flags).err().unwrap_or(CR_SUCCESS)});

unsafe fn set_flags<T: Unit>(
    id: *const T,
    profile: u32,
    value: u32,
    flags: u32,
) -> Result<(), u32> {
    if flags & !1 != 0 {
        return Err(CR_INVALID_FLAG);
    }
    if value & !CSCONFIGFLAG_BITS != 0 {
        return Err(CR_INVALID_DATA);
    }
    let mut node = 0;
    let cr = locate(&mut node, id, 0);
    if id.is_null() {
        return Err(CR_INVALID_POINTER);
    }
    if cr != CR_SUCCESS {
        return Err(cr);
    }
    let entry = device(node).ok_or(CR_NO_SUCH_DEVNODE)?;
    // Validate that the requested profile resolves to the active HKCC and
    // that the existing DWORD is well formed before modifying the key.
    read_flags(&entry, profile)?;
    let key = OwnedKey(open_node(&entry, 2, 0, OPEN_ALWAYS, CM_REGISTRY_CONFIG)?);
    let status = crate::advapi32::RegSetValueExW(
        key.0,
        to_wide_z("CSConfigFlags").as_ptr(),
        0,
        REG_DWORD,
        value.to_le_bytes().as_ptr(),
        4,
    );
    if status == 0 {
        Ok(())
    } else {
        Err(map_status(status))
    }
}
local_cm!(CM_Set_HW_Prof_FlagsA,CM_Set_HW_Prof_Flags_ExA,
    (id:LPCSTR,profile:u32,value:u32,flags:u32),{set_flags(id,profile,value,flags).err().unwrap_or(CR_SUCCESS)});
local_cm!(CM_Set_HW_Prof_FlagsW,CM_Set_HW_Prof_Flags_ExW,
    (id:LPCWSTR,profile:u32,value:u32,flags:u32),{set_flags(id,profile,value,flags).err().unwrap_or(CR_SUCCESS)});

local_cm!(CM_Set_HW_Prof,CM_Set_HW_Prof_Ex,(id:u32,flags:u32),{
    if flags != 0 {return CR_INVALID_FLAG;}
    if !ids(properties::subkeys(PROFILES)).contains(&id) {return CR_NO_SUCH_REGISTRY_KEY;}
    match current_profile() {
        Ok(current) if current == id => CR_SUCCESS,
        Ok(_) => {
            // HKCC is bound to the active profile. Updating just CurrentConfig
            // would leave the registry and device queries inconsistent.
            log::warn!("CM_Set_HW_Prof cannot switch the active HKCC mapping");
            CR_CALL_NOT_IMPLEMENTED
        }
        Err(cr) => cr,
    }
});

local_cm!(CM_Request_Eject_PC, CM_Request_Eject_PC_Ex, (), {
    match docked() {
        Ok(FALSE) => 0x24,         // CR_DEVICE_NOT_THERE
        Ok(_) => CR_ACCESS_DENIED, // No guest SeUndockPrivilege
        Err(cr) => cr,
    }
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_validation_does_not_touch_output() {
        let mut raw = [0xcc; 170];
        unsafe {
            let p = raw.as_mut_ptr().add(1);
            assert_eq!(CM_Get_Hardware_Profile_InfoW(0, p, 1), CR_INVALID_FLAG);
            assert_eq!(
                CM_Get_Hardware_Profile_InfoA(u32::MAX - 1, p, 0),
                CR_NO_MORE_HW_PROFILES
            );
            assert_eq!(
                CM_Get_Hardware_Profile_Info_ExW(0, p, 0, 1usize as HANDLE),
                CR_CALL_NOT_IMPLEMENTED
            );
            assert_eq!(
                CM_Get_Hardware_Profile_InfoA(0, null_mut(), 0),
                CR_INVALID_POINTER
            );
            assert_eq!(
                CM_Set_HW_Prof_FlagsW(std::ptr::null(), 0, 0, 0),
                CR_INVALID_POINTER
            );
            assert_eq!(
                CM_Set_HW_Prof_FlagsA(std::ptr::null(), 0, 8, 0),
                CR_INVALID_DATA
            );
        }
        assert_eq!(raw, [0xcc; 170]);
    }
}
