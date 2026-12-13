//! Configuration Manager class registry setters share the value table used
//! by the CM and SetupDi getters. The guest can update local class metadata
//! but cannot replace a class security descriptor or load a filter driver.
//! ABI from Wine 12.0-rc2 include/cfgmgr32.h, data contract from Microsoft
//! Learn CM_Set_Class_Registry_PropertyW and the Windows SDK regstr.h.
use super::*;
use crate::advapi32::{RegDeleteKeyW, RegDeleteTreeW, RegDeleteValueW, RegSetValueExW};

unsafe fn set_class(
    class: *const u8,
    prop: u32,
    data: *const u8,
    size: u32,
    flags: u32,
    machine: HANDLE,
    ansi: bool,
) -> Result<(), u32> {
    if !local_machine(machine) {
        return Err(CR_CALL_NOT_IMPLEMENTED);
    }
    if flags != 0 {
        return Err(CR_INVALID_FLAG);
    }
    let class = read_guid(class).ok_or(CR_INVALID_POINTER)?;
    let pid = prop.checked_add(1).ok_or(CR_INVALID_PROPERTY)?;
    let &(_, name, kind, _) = ATTRIBUTES
        .iter()
        .find(|a| a.0 == (CLASS_REGISTRY, pid))
        .ok_or(CR_INVALID_PROPERTY)?;
    if size > 65534 {
        return Err(CR_INVALID_DATA);
    }
    if !accessible(data as usize, size as usize, false) {
        return Err(CR_INVALID_POINTER);
    }
    if matches!(prop, 0x18 | 0x19) {
        return Err(CR_ACCESS_DENIED);
    }
    let converted;
    let bytes = if size == 0 {
        &[][..]
    } else {
        let raw = std::slice::from_raw_parts(data, size as usize);
        match kind {
            REG_MULTI_SZ => {
                let normalized = if ansi {
                    converted = wide_bytes(std::str::from_utf8(raw).map_err(|_| CR_INVALID_DATA)?);
                    &converted[..]
                } else {
                    raw
                };
                if !properties::valid_value(DEVPROP_TYPE_STRING_LIST, normalized) {
                    return Err(CR_INVALID_DATA);
                }
                normalized
            }
            REG_DWORD if size == 4 => raw,
            _ => return Err(CR_INVALID_DATA),
        }
    };
    let key = OwnedKey(open_class(Some(class), 2, OPEN_EXISTING, 0)?);
    let name = to_wide_z(name);
    // Zero length deletes the property even with a non-NULL buffer.
    let status = if bytes.is_empty() {
        RegDeleteValueW(key.0, name.as_ptr())
    } else {
        RegSetValueExW(
            key.0,
            name.as_ptr(),
            0,
            kind,
            bytes.as_ptr(),
            bytes.len() as u32,
        )
    };
    match status {
        0 => Ok(()),
        2 => Err(CR_NO_SUCH_VALUE),
        other => Err(map_status(other)),
    }
}

pub unsafe extern "win64" fn CM_Set_Class_Registry_PropertyA(
    class: *const u8,
    prop: u32,
    data: *const u8,
    size: u32,
    flags: u32,
    machine: HANDLE,
) -> u32 {
    set_class(class, prop, data, size, flags, machine, true)
        .err()
        .unwrap_or(CR_SUCCESS)
}

pub unsafe extern "win64" fn CM_Set_Class_Registry_PropertyW(
    class: *const u8,
    prop: u32,
    data: *const u8,
    size: u32,
    flags: u32,
    machine: HANDLE,
) -> u32 {
    set_class(class, prop, data, size, flags, machine, false)
        .err()
        .unwrap_or(CR_SUCCESS)
}

local_cm!(CM_Delete_Class_Key, CM_Delete_Class_Key_Ex, (class:*const u8,flags:u32), {
    if flags & !3 != 0 { return CR_INVALID_FLAG; }
    let Some(guid) = read_guid(class) else { return CR_INVALID_POINTER; };
    let interface = flags & 2 != 0;
    // The runtime publishes and owns these keys. Only guest-created
    // classes are eligible for deletion. The path always includes a GUID.
    if (if interface { &INTERFACES } else { &CLASSES }).contains(&guid) {
        return CR_ACCESS_DENIED;
    }
    let key = to_wide_z(&class_path(Some(guid),interface));
    match if flags & 1 != 0 {RegDeleteTreeW(HKLM,key.as_ptr())} else {RegDeleteKeyW(HKLM,key.as_ptr())} {
        0=>CR_SUCCESS,
        status=>map_status(status),
    }
});

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn class_dword_and_string_list_roundtrip_delete_and_preserve() {
        let class = crate::com::guid("efb79d0f-8141-4867-a492-12aa2309be2f").to_bytes();
        let path = class_path(Some(class), false);
        let key = OwnedKey(open(HKLM, &path, KEY_READ_WRITE, OPEN_ALWAYS).unwrap());
        let ptr = class.as_ptr();
        unsafe {
            let val = [0x55, 3, 0, 0, 0, 0x55];
            let input = val.as_ptr().add(1);
            assert_eq!(
                CM_Set_Class_Registry_PropertyW(ptr, 0x1c, input, 4, 0, null_mut()),
                0
            );
            assert_eq!(
                CM_Set_Class_Registry_PropertyW(ptr, 0x1c, input, 3, 0, null_mut()),
                CR_INVALID_DATA
            );
            assert_eq!(
                key.query("Characteristics", false),
                Ok((4, vec![3, 0, 0, 0]))
            );
            assert_eq!(
                CM_Set_Class_Registry_PropertyW(ptr, 0x1c, null(), 4, 0, null_mut()),
                CR_INVALID_POINTER
            );
            assert_eq!(
                CM_Set_Class_Registry_PropertyW(ptr, 0x1c, null(), 0, 0, null_mut()),
                0
            );
            assert_eq!(key.query("Characteristics", false), Err(CR_NO_SUCH_VALUE));
            let filters = b"filter\0more\0\0";
            assert_eq!(
                CM_Set_Class_Registry_PropertyA(
                    ptr,
                    0x12,
                    filters.as_ptr(),
                    filters.len() as u32,
                    0,
                    null_mut()
                ),
                0
            );
            assert_eq!(
                CM_Set_Class_Registry_PropertyA(ptr, 0x12, filters.as_ptr(), 12, 0, null_mut()),
                CR_INVALID_DATA
            );
            let mut bytes = [0xccu8; 28];
            let mut size = 26;
            assert_eq!(
                CM_Get_Class_Registry_PropertyW(
                    ptr,
                    0x12,
                    null_mut(),
                    bytes.as_mut_ptr().add(1),
                    &mut size,
                    0,
                    null_mut()
                ),
                0
            );
            assert_eq!(&bytes[1..27], &wide_bytes("filter\0more\0\0"));
            assert_eq!((bytes[0], bytes[27]), (0xcc, 0xcc));
            assert_eq!(
                CM_Set_Class_Registry_PropertyW(ptr, 0x18, input, 4, 0, null_mut()),
                CR_ACCESS_DENIED
            );
            drop(key);
            assert_eq!(CM_Delete_Class_Key(ptr, 0), 0);
            assert_eq!(
                CM_Delete_Class_Key(GUID_DEVCLASS_DISPLAY.as_ptr(), 1),
                CR_ACCESS_DENIED
            );
        }
    }
}
