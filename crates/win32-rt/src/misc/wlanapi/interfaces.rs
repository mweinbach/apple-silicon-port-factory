//! Adapter-dependent Native Wi-Fi calls. Follow the Win64 wlanapi.h ABI
//! and Microsoft Learn's removed-interface behavior. The built-in WLAN
//! service enumerates no radios. Profile operations require a current
//! interface GUID, even for a profile that formerly existed. Never reach
//! out to host Wi-Fi, process EAP material, or create an implicit adapter.

use super::*;
use crate::misc::mswsock::storage::{read, readable, string, writable};
use crate::types::LPCWSTR;
use std::collections::HashSet;

fn valid_name(name: LPCWSTR) -> bool {
    if name.is_null() {
        return false;
    }
    unsafe { string(name.cast(), true) }
        .is_ok_and(|name| !name.is_empty() && name.encode_utf16().count() < 256)
}

unsafe fn adapter(handle: HANDLE, id: *const GUID, reserved: *mut c_void, missing: DWORD) -> DWORD {
    let Ok(guid) = read(id.cast::<[u8; 16]>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut list = ptr::null_mut();
    let code = WlanEnumInterfaces(handle, reserved, &mut list);
    if code != ERROR_SUCCESS {
        return code;
    }
    let count = ptr::addr_of!((*list).dw_number_of_items).read_unaligned();
    let first = ptr::addr_of!((*list).interface_info).cast::<WlanInterfaceInfo>();
    let found = (0..count as usize)
        .any(|index| first.add(index).cast::<[u8; 16]>().read_unaligned() == guid);
    WlanFreeMemory(list.cast());
    if found {
        // Fail closed if the provider gains hardware before a radio
        // operation backend is attached.
        ERROR_NOT_SUPPORTED
    } else {
        missing
    }
}

unsafe fn profile_adapter(handle: HANDLE, id: *const GUID, reserved: *mut c_void) -> DWORD {
    adapter(handle, id, reserved, ERROR_INVALID_PARAMETER)
}

pub unsafe extern "win64" fn WlanDeleteProfile(
    handle: HANDLE,
    id: *const GUID,
    name: LPCWSTR,
    reserved: *mut c_void,
) -> DWORD {
    if !valid_name(name) {
        return ERROR_INVALID_PARAMETER;
    }
    profile_adapter(handle, id, reserved)
}

pub unsafe extern "win64" fn WlanRenameProfile(
    handle: HANDLE,
    id: *const GUID,
    current: LPCWSTR,
    new_name: LPCWSTR,
    reserved: *mut c_void,
) -> DWORD {
    if !valid_name(current) || !valid_name(new_name) {
        return ERROR_INVALID_PARAMETER;
    }
    profile_adapter(handle, id, reserved)
}

pub unsafe extern "win64" fn WlanSetProfile(
    handle: HANDLE,
    id: *const GUID,
    flags: DWORD,
    xml: LPCWSTR,
    _security: LPCWSTR,
    _overwrite: BOOL,
    reserved: *mut c_void,
    reason: *mut DWORD,
) -> DWORD {
    if !matches!(flags, 0..=2) || xml.is_null() || writable(reason, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    // The XML reason output is meaningful only after profile parsing.
    profile_adapter(handle, id, reserved)
}

pub unsafe extern "win64" fn WlanSaveTemporaryProfile(
    handle: HANDLE,
    id: *const GUID,
    name: LPCWSTR,
    _security: LPCWSTR,
    flags: DWORD,
    _overwrite: BOOL,
    reserved: *mut c_void,
) -> DWORD {
    const USER: DWORD = 2;
    const SET_BY_CLIENT: DWORD = 0x10000;
    const AUTO: DWORD = 0x20000;
    if flags & !(USER | SET_BY_CLIENT | AUTO) != 0
        || (flags & AUTO != 0 && name.is_null())
        || (!name.is_null() && !valid_name(name))
    {
        return ERROR_INVALID_PARAMETER;
    }
    profile_adapter(handle, id, reserved)
}

pub unsafe extern "win64" fn WlanSetProfileList(
    handle: HANDLE,
    id: *const GUID,
    count: DWORD,
    names: *const LPCWSTR,
    reserved: *mut c_void,
) -> DWORD {
    if let Err(code) = config::validate(handle, reserved) {
        return code;
    }
    if count == 0 || readable(names, count).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut distinct = HashSet::new();
    for index in 0..count as usize {
        let item = names.add(index).read_unaligned();
        let Ok(name) = string(item.cast(), true) else {
            return ERROR_INVALID_PARAMETER;
        };
        if name.is_empty() || name.encode_utf16().count() >= 256 || !distinct.insert(name) {
            return ERROR_INVALID_PARAMETER;
        }
    }
    profile_adapter(handle, id, reserved)
}

pub unsafe extern "win64" fn WlanSetProfilePosition(
    handle: HANDLE,
    id: *const GUID,
    name: LPCWSTR,
    _position: DWORD,
    reserved: *mut c_void,
) -> DWORD {
    if !valid_name(name) {
        return ERROR_INVALID_PARAMETER;
    }
    profile_adapter(handle, id, reserved)
}

pub unsafe extern "win64" fn WlanSetProfileCustomUserData(
    handle: HANDLE,
    id: *const GUID,
    name: LPCWSTR,
    size: DWORD,
    data: *const u8,
    reserved: *mut c_void,
) -> DWORD {
    if !valid_name(name) || readable(data, size).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    profile_adapter(handle, id, reserved)
}

pub unsafe extern "win64" fn WlanGetProfileCustomUserData(
    handle: HANDLE,
    id: *const GUID,
    name: LPCWSTR,
    reserved: *mut c_void,
    size: *mut DWORD,
    data: *mut *mut u8,
) -> DWORD {
    if !valid_name(name) || writable(size, 1).is_err() || writable(data, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    profile_adapter(handle, id, reserved)
}

// EAP_METHOD_TYPE is a 16-byte by-value aggregate (EAP_TYPE followed by
// dwAuthorId). Win64 passes the indirect copy in one pointer-sized slot.
pub unsafe extern "win64" fn WlanSetProfileEapUserData(
    handle: HANDLE,
    id: *const GUID,
    name: LPCWSTR,
    method: *const [u8; 16],
    flags: DWORD,
    size: DWORD,
    data: *const u8,
    reserved: *mut c_void,
) -> DWORD {
    if !valid_name(name)
        || readable(method, 1).is_err()
        || flags & !1 != 0
        || (size != 0 && data.is_null())
    {
        return ERROR_INVALID_PARAMETER;
    }
    profile_adapter(handle, id, reserved)
}

pub unsafe extern "win64" fn WlanSetProfileEapXmlUserData(
    handle: HANDLE,
    id: *const GUID,
    name: LPCWSTR,
    flags: DWORD,
    xml: LPCWSTR,
    reserved: *mut c_void,
) -> DWORD {
    if !valid_name(name) || xml.is_null() || flags & !1 != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    profile_adapter(handle, id, reserved)
}

pub unsafe extern "win64" fn WlanIhvControl(
    handle: HANDLE,
    id: *const GUID,
    kind: DWORD,
    input_size: DWORD,
    input: *const u8,
    output_size: DWORD,
    output: *mut u8,
    returned: *mut DWORD,
) -> DWORD {
    if kind > 1
        || readable(input, input_size).is_err()
        || (output_size != 0 && writable(output, output_size as usize).is_err())
        || writable(returned, 1).is_err()
    {
        return ERROR_INVALID_PARAMETER;
    }
    adapter(handle, id, ptr::null_mut(), ERROR_NOT_FOUND)
}

pub unsafe extern "win64" fn WlanSetInterface(
    handle: HANDLE,
    id: *const GUID,
    opcode: DWORD,
    size: DWORD,
    input: *const u8,
    reserved: *mut c_void,
) -> DWORD {
    // The radio setting takes WLAN_PHY_RADIO_STATE, other writable
    // autoconfiguration opcodes take a BOOL, enum or ULONG.
    let expected = match opcode {
        1..=3 | 5 | 12 | 18 => 4,
        4 => 12,
        0x3000_0001..=0x3fff_fffe if size != 0 => size,
        _ => return ERROR_INVALID_PARAMETER,
    };
    if size != expected || readable(input, size).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    adapter(handle, id, reserved, ERROR_NOT_FOUND)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn removed_interface_does_not_publish_profiles_or_driver_output() {
        unsafe {
            let mut handle = null_mut();
            assert_eq!(WlanOpenHandle(2, null_mut(), &mut 0, &mut handle), 0);
            let id = [1u8; 17];
            let guid = id.as_ptr().add(1).cast::<GUID>();
            let name = crate::strings::to_wide_z("profile");
            let names = [name.as_ptr(), name.as_ptr()];
            let mut marker = 0x12345678;
            let mut out = 1usize as *mut u8;
            assert_eq!(
                WlanSetProfileList(handle, guid, 2, names.as_ptr(), null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                WlanSetProfilePosition(handle, guid, name.as_ptr(), 1, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                WlanGetProfileCustomUserData(
                    handle,
                    guid,
                    name.as_ptr(),
                    null_mut(),
                    &mut marker,
                    &mut out
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                WlanIhvControl(handle, guid, 0, 0, null(), 0, null_mut(), &mut marker),
                ERROR_NOT_FOUND
            );
            assert_eq!(
                WlanSetInterface(handle, guid, 1, 4, (&1u32 as *const u32).cast(), null_mut()),
                ERROR_NOT_FOUND
            );
            assert_eq!(marker, 0x12345678);
            assert_eq!(out as usize, 1);
            assert_eq!(WlanCloseHandle(handle, null_mut()), 0);
            assert_eq!(
                WlanDeleteProfile(handle, guid, name.as_ptr(), null_mut()),
                ERROR_INVALID_HANDLE
            );
        }
    }
}
