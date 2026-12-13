//! Device property storage lives entirely in the virtual guest registry. The
//! SetupDi snapshots and CM's live device queries share the same instance IDs.
//! Only descriptive metadata and application properties are writable. The
//! device inventory, installation state and device permissions are immutable.
//!
//! Adapted from Wine 12.0-rc2 dlls/setupapi/devinst.c (set_device_reg_property),
//! include/cfgmgr32.h, include/devpropdef.h and include/devpkey.h. Copyright
//! (C) 2000 Andreas Mohr, 2005 Mike McCormack, 2010 Maarten Lankhorst for
//! CodeWeavers. LGPL-2.1-or-later.

use super::*;
use crate::advapi32::{RegDeleteKeyW, RegDeleteValueW, RegEnumKeyExW, RegSetValueExW};

const UNICODE_STRING_MAX_BYTES: usize = 65534;
const EMPTY: u32 = 0;
const NULL: u32 = 1;
const ARRAY: u32 = 0x1000;
const TYPE_PREFIX: u32 = 0xffff_0000;
const INTERFACE_NAME: Key = (DEVPKEY_DEVICEINTERFACE_FMTID, 2);
const INTERFACE_CLASS_PROPERTIES: [u8; 16] =
    crate::com::guid("14c83a99-0b3f-44b7-be4c-a178d3990564").to_bytes();
pub(super) const DEFAULT_INTERFACE: Key = (INTERFACE_CLASS_PROPERTIES, 2);

#[derive(Clone, Copy)]
pub(in super::super) enum Target<'a> {
    Device(&'a DevEntry),
    Interface(&'a DevEntry),
    Class([u8; 16], bool),
}

impl<'a> Target<'a> {
    pub(in super::super) fn entry(entry: &'a DevEntry, interface: bool) -> Self {
        if interface {
            Self::Interface(entry)
        } else {
            Self::Device(entry)
        }
    }

    fn path(self) -> Result<String, u32> {
        match self {
            Self::Device(DevEntry::Root) => Err(CR_ACCESS_DENIED),
            Self::Device(entry) => Ok(format!(r"{ENUM}\{}", entry.instance_id())),
            Self::Interface(entry) => interface_path(entry),
            Self::Class(guid, interface) => {
                let known = if interface { &INTERFACES } else { &CLASSES };
                if !known.contains(&guid) {
                    return Err(CR_NO_SUCH_REGISTRY_KEY);
                }
                Ok(class_path(Some(guid), interface))
            }
        }
    }

    pub(in super::super) fn custom(self, key: Key) -> bool {
        if key.0 == INTERFACE_CLASS_PROPERTIES {
            return matches!(self, Self::Class(_, true)) && matches!(key.1, 2 | 3);
        }
        if key == INTERFACE_NAME {
            return matches!(self, Self::Interface(_));
        }
        // A custom key cannot replace a built-in value, or fill in a missing
        // hardware field using a user-provided value.
        key.1 >= 2
            && ![
                [0; 16],
                DEVICE,
                DEVICE_CLASS,
                DEVICE_DRIVER,
                CLASS_REGISTRY,
                CLASS_COINSTALLERS.0,
                DEVPKEY_DEVICEINTERFACE_FMTID,
                DEVPKEY_DEVICE_INSTANCEID_FMTID,
                DEVPKEY_DEVICE_CONTAINERID_FMTID,
                PRESENCE,
                RELATIONS,
                GPU_LUID.0,
                NAME.0,
            ]
            .contains(&key.0)
    }

    // Wine stores one default registry value per {GUID}\PID, with the type
    // distinguished from ordinary REG_* data by its upper sixteen bits.
    fn property_path(self, key: Key) -> Result<String, u32> {
        let guid = unsafe { key.0.as_ptr().cast::<GUID>().read_unaligned() };
        Ok(format!(
            r"{}\Properties\{}\{:04X}",
            self.path()?,
            format_guid(&guid),
            key.1
        ))
    }

    pub(in super::super) fn get(self, key: Key) -> Option<Value> {
        // System relation records are read-only. The setter continues to
        // reject their namespace along with all other hardware properties.
        let relation = match self {
            Self::Device(entry) if relations::is_relation(key) => Some(entry),
            _ if self.custom(key) => None,
            _ => return None,
        };
        let path = self.property_path(key).ok()?;
        let handle = OwnedKey(open(HKLM, &path, KEY_QUERY_VALUE, OPEN_EXISTING).ok()?);
        let (raw, data) = handle.query("", false).ok()?;
        let ty = raw & 0xffff;
        if raw & TYPE_PREFIX != TYPE_PREFIX
            || ty <= NULL
            || !valid_value(ty, &data)
            || ((key == INTERFACE_NAME || key.0 == INTERFACE_CLASS_PROPERTIES)
                && ty != DEVPROP_TYPE_STRING)
            || relation.is_some_and(|entry| !relations::validate(entry, ty, &data))
        {
            return None;
        }
        Some((ty, data))
    }

    pub(in super::super) fn extend_keys(self, keys: &mut Vec<Key>) {
        let Ok(path) = self.path() else {
            return;
        };
        let properties = format!(r"{path}\Properties");
        for group in subkeys(&properties) {
            if group.len() != 38 || !group.is_ascii() || !group.starts_with('{') {
                continue;
            }
            let Some(guid) = crate::misc::ole32::parse_guid_str(&group) else {
                continue;
            };
            for name in subkeys(&format!(r"{properties}\{group}")) {
                if !(4..=8).contains(&name.len()) || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
                    continue;
                }
                let Ok(pid) = u32::from_str_radix(&name, 16) else {
                    continue;
                };
                let key = (guid, pid);
                // DEVPROP_TYPE_NULL leaves an empty key behind. Do not
                // enumerate a missing, corrupt or non-PnP default value.
                if !keys.contains(&key) && self.get(key).is_some() {
                    keys.push(key);
                }
            }
        }
    }

    pub(in super::super) fn set(self, key: Key, ty: u32, bytes: &[u8]) -> Result<(), u32> {
        if !valid_value(ty, bytes) || key.1 < 2 || key.0 == [0; 16] {
            return Err(CR_INVALID_DATA);
        }
        if let Self::Device(entry) = self {
            if key.0 == DEVICE && writable_name(key.1 - 2).is_some() {
                if ty > NULL && ty != DEVPROP_TYPE_STRING {
                    return Err(CR_INVALID_DATA);
                }
                return set_legacy(entry, key.1 - 2, bytes, false);
            }
        }
        if let Self::Interface(entry) = self {
            if key == ENABLED {
                if ty != DEVPROP_TYPE_BOOLEAN {
                    return Err(CR_INVALID_DATA);
                }
                // Wine accepts the current value, but this API cannot enable
                // or disable the physical device interface.
                return match value(entry, key, true) {
                    Some((_, current)) if current == bytes => Ok(()),
                    _ => Err(CR_ACCESS_DENIED),
                };
            }
            if key == INTERFACE_NAME && ty > NULL && ty != DEVPROP_TYPE_STRING {
                return Err(CR_INVALID_DATA);
            }
        }
        // Interface class names and default endpoints are registered system
        // metadata. They are never writable as arbitrary custom properties.
        if !self.custom(key) || key.0 == INTERFACE_CLASS_PROPERTIES {
            return Err(CR_ACCESS_DENIED);
        }
        let path = self.property_path(key)?;
        if ty == EMPTY {
            let wide = to_wide_z(&path);
            return value_status(unsafe { RegDeleteKeyW(HKLM, wide.as_ptr()) });
        }
        set_value(&path, "", TYPE_PREFIX | ty, (ty != NULL).then_some(bytes))
    }
}

// Query only short subkeys such as a braced GUID, profile number or PID.
// Ignore longer or malformed subkeys even if a guest created them directly.
pub(super) fn subkeys(path: &str) -> Vec<String> {
    let Ok(raw) = open(
        HKLM,
        path,
        8, /* KEY_ENUMERATE_SUB_KEYS */
        OPEN_EXISTING,
    ) else {
        return Vec::new();
    };
    let key = OwnedKey(raw);
    let mut names = Vec::new();
    for index in 0..u32::MAX {
        let mut name = [0u16; 39];
        let mut count = name.len() as u32;
        let status = unsafe {
            RegEnumKeyExW(
                key.0,
                index,
                name.as_mut_ptr(),
                &mut count,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        match status {
            0 => names.push(String::from_utf16_lossy(&name[..count as usize])),
            234 => continue, // ERROR_MORE_DATA
            _ => break,
        }
    }
    names
}

fn value_status(status: u32) -> Result<(), u32> {
    match status {
        0 => Ok(()),
        2 => Err(CR_NO_SUCH_VALUE),
        _ => Err(map_status(status)),
    }
}

fn set_value(path: &str, name: &str, kind: u32, data: Option<&[u8]>) -> Result<(), u32> {
    let mode = if data.is_some() {
        OPEN_ALWAYS
    } else {
        OPEN_EXISTING
    };
    let raw = match open(HKLM, path, 2 /* KEY_SET_VALUE */, mode) {
        Ok(handle) => handle,
        Err(CR_NO_SUCH_REGISTRY_KEY) => return Err(CR_NO_SUCH_VALUE),
        Err(cr) => return Err(cr),
    };
    let handle = OwnedKey(raw);
    let name = to_wide_z(name);
    let result = unsafe {
        match data {
            Some(bytes) => RegSetValueExW(
                handle.0,
                name.as_ptr(),
                0,
                kind,
                bytes.as_ptr(),
                bytes.len() as u32,
            ),
            None => RegDeleteValueW(handle.0, name.as_ptr()),
        }
    };
    value_status(result)
}

// https://learn.microsoft.com/windows-hardware/drivers/install/property-value-requirements
fn valid_text(bytes: &[u8], list: bool) -> bool {
    if bytes.len() % 2 != 0 || !bytes.ends_with(&[0, 0]) {
        return false;
    }
    // An empty REG_MULTI_SZ can be represented by its single final NUL.
    // Also accept a double terminator, but reject any data after an empty
    // element, including when the first element is empty.
    if list && bytes.starts_with(&[0, 0]) {
        return bytes.len() == 2 || bytes == [0; 4];
    }
    let mut previous_null = false;
    for pair in bytes[..bytes.len() - 2].chunks_exact(2) {
        let is_null = pair == [0, 0];
        if is_null && (!list || previous_null) {
            return false;
        }
        previous_null = is_null;
    }
    !list || previous_null
}

pub(in super::super) fn valid_value(ty: u32, bytes: &[u8]) -> bool {
    if bytes.len() > UNICODE_STRING_MAX_BYTES {
        return false;
    }
    match ty {
        EMPTY | NULL => return bytes.is_empty(),
        DEVPROP_TYPE_STRING | 0x19 => return valid_text(bytes, false),
        DEVPROP_TYPE_STRING_LIST => return valid_text(bytes, true),
        _ => {}
    }
    // Only fixed-width values can be array elements. Security descriptors
    // and their string forms require validation not provided by this store.
    let element = ty & !ARRAY;
    let width = match element {
        2 | 3 | DEVPROP_TYPE_BOOLEAN => 1,
        4 | 5 => 2,
        6 | 7 | 10 | 22..=24 => 4,
        8 | 9 | 11 | 14..=16 => 8,
        12 | DEVPROP_TYPE_GUID => 16,
        21 => 20,
        _ => return false,
    };
    (if ty & ARRAY != 0 {
        bytes.len() % width == 0
    } else {
        bytes.len() == width
    }) && (element != DEVPROP_TYPE_BOOLEAN || bytes.iter().all(|b| matches!(b, 0 | 0xff)))
}

unsafe fn input<'a>(buffer: *const u8, size: u32) -> Result<&'a [u8], u32> {
    if size == 0 {
        return Ok(&[]);
    }
    if buffer.is_null() {
        return Err(CR_INVALID_POINTER);
    }
    if size as usize > UNICODE_STRING_MAX_BYTES {
        return Err(CR_INVALID_DATA);
    }
    if !accessible(buffer as usize, size as usize, false) {
        return Err(CR_INVALID_POINTER);
    }
    Ok(std::slice::from_raw_parts(buffer, size as usize))
}

unsafe fn set_property(
    target: Target<'_>,
    key: *const u8,
    ty: u32,
    buffer: *const u8,
    size: u32,
) -> u32 {
    let Some(key) = read_key(key) else {
        return CR_INVALID_DATA;
    };
    input(buffer, size)
        .and_then(|data| target.set(key, ty, data))
        .err()
        .unwrap_or(CR_SUCCESS)
}

fn setup_write(cr: u32) -> BOOL {
    if cr == CR_INVALID_DATA {
        return setup_error(ERROR_INVALID_DATA);
    }
    setup_result(cr)
}

unsafe fn setup_set(
    set: HANDLE,
    data: *const u8,
    key: *const u8,
    ty: u32,
    buffer: *const u8,
    size: u32,
    flags: u32,
    interface: bool,
) -> BOOL {
    let entry = match devices::entry(set, data, interface) {
        Ok(entry) => entry,
        Err(error) => return setup_error(error),
    };
    if flags != 0 {
        return setup_error(ERROR_INVALID_FLAGS);
    }
    setup_write(set_property(
        Target::entry(&entry, interface),
        key,
        ty,
        buffer,
        size,
    ))
}

pub unsafe extern "win64" fn SetupDiSetDevicePropertyW(
    set: HANDLE,
    data: *const u8,
    key: *const u8,
    ty: u32,
    buffer: *const u8,
    size: u32,
    flags: u32,
) -> BOOL {
    setup_set(set, data, key, ty, buffer, size, flags, false)
}

pub unsafe extern "win64" fn SetupDiSetDeviceInterfacePropertyW(
    set: HANDLE,
    data: *const u8,
    key: *const u8,
    ty: u32,
    buffer: *const u8,
    size: u32,
    flags: u32,
) -> BOOL {
    setup_set(set, data, key, ty, buffer, size, flags, true)
}

local_cm!(CM_Set_DevNode_PropertyW, CM_Set_DevNode_Property_ExW,
(node: u32, key: *const u8, ty: u32, buffer: *const u8, size: u32, flags: u32), {
    if flags != 0 { return CR_INVALID_FLAG; }
    let Some(entry) = device(node) else { return CR_INVALID_DEVNODE; };
    set_property(Target::Device(&entry), key, ty, buffer, size)
});

local_cm!(CM_Set_Device_Interface_PropertyW, CM_Set_Device_Interface_Property_ExW,
(path: LPCWSTR, key: *const u8, ty: u32, buffer: *const u8, size: u32, flags: u32), {
    if flags != 0 { return CR_INVALID_FLAG; }
    let Ok(Some(path)) = devices::optional_input(path) else { return CR_INVALID_POINTER; };
    let Some(entry) = interface_entry(&path) else { return CR_NO_SUCH_DEVICE_INTERFACE; };
    set_property(Target::Interface(&entry), key, ty, buffer, size)
});

local_cm!(CM_Set_Class_PropertyW, CM_Set_Class_Property_ExW,
(class: *const u8, key: *const u8, ty: u32, buffer: *const u8, size: u32, flags: u32), {
    if flags > 1 { return CR_INVALID_FLAG; }
    let Some(guid) = read_guid(class) else { return CR_INVALID_POINTER; };
    set_property(Target::Class(guid, flags == 1), key, ty, buffer, size)
});

// These values describe the driver registered in the guest's software key,
// independent of any candidates in a temporary SPDIT_COMPATDRIVER list.
pub(in super::super) fn driver_value(entry: &DevEntry, pid: u32) -> Option<Value> {
    let name = match pid {
        2 => "DriverDateData",
        3 => "DriverVersion",
        4 => "DriverDesc",
        5 => "InfPath",
        6 => "InfSection",
        7 => "InfSectionExt",
        8 => "MatchingDeviceId",
        9 => "ProviderName",
        _ => return None,
    };
    let key = OwnedKey(
        open_node(
            entry,
            KEY_QUERY_VALUE,
            0,
            OPEN_EXISTING,
            CM_REGISTRY_SOFTWARE,
        )
        .ok()?,
    );
    let (kind, data) = key.query(name, false).ok()?;
    match (pid, kind) {
        (2, REG_BINARY) if data.len() == 8 => Some((0x10, data)), // DEVPROP_TYPE_FILETIME
        (3..=9, REG_SZ) if valid_value(DEVPROP_TYPE_STRING, &data) => {
            Some((DEVPROP_TYPE_STRING, data))
        }
        _ => None,
    }
}

// Legacy names are attributes of the device instance, not Device Parameters.
// Keep SPDRP, CM_DRP and DEVPKEY_Device reads and writes on this single path.
fn writable_name(prop: u32) -> Option<&'static str> {
    match prop {
        0x0c => Some("FriendlyName"),
        0x0d => Some("LocationInformation"),
        _ => None,
    }
}

// The instance metadata below is maintained by PnP. Reading a service name
// neither opens a service nor creates a device. Keep this allowlist separate
// from writable_name so the additional properties remain read-only.
fn registered_property(prop: u32) -> Option<(&'static str, u32)> {
    Some(match prop {
        0x02 => ("CompatibleIDs", REG_MULTI_SZ),
        0x04 => ("Service", REG_SZ),
        0x0a => ("ConfigFlags", REG_DWORD),
        0x0f => ("Capabilities", REG_DWORD),
        0x10 => ("UINumber", REG_DWORD),
        0x11 => ("UpperFilters", REG_MULTI_SZ),
        0x12 => ("LowerFilters", REG_MULTI_SZ),
        _ => (writable_name(prop)?, REG_SZ),
    })
}

fn read_registered(expected: u32, (kind, bytes): Value, ansi: bool) -> Option<Value> {
    if kind != expected {
        return None;
    }
    let ty = match kind {
        REG_DWORD => return (bytes.len() == 4).then_some((kind, bytes)),
        REG_SZ => DEVPROP_TYPE_STRING,
        REG_MULTI_SZ => DEVPROP_TYPE_STRING_LIST,
        _ => return None,
    };
    if !valid_value(ty, &bytes) {
        return None;
    }
    if !ansi {
        return Some((kind, bytes));
    }
    let wide: Vec<_> = bytes
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .collect();
    Some((kind, String::from_utf16(&wide).ok()?.into_bytes()))
}

pub(in super::super) fn legacy_value(entry: &DevEntry, prop: u32, ansi: bool) -> Option<Value> {
    let (name, expected) = match (entry, prop) {
        (DevEntry::Guest(..), 1) => ("HardwareID", REG_MULTI_SZ),
        _ => registered_property(prop)?,
    };
    let path = Target::Device(entry).path().ok()?;
    let raw = open(HKLM, &path, KEY_QUERY_VALUE, OPEN_EXISTING).ok()?;
    read_registered(expected, OwnedKey(raw).query(name, false).ok()?, ansi)
}

fn set_legacy(entry: &DevEntry, prop: u32, bytes: &[u8], ansi: bool) -> Result<(), u32> {
    if let DevEntry::Guest(node, _) = entry {
        if node.removed() { return Err(CR_NO_SUCH_DEVNODE); }
        if matches!(prop, 1 | 2) {
            let name = if prop == 1 { "HardwareID" } else { "CompatibleIDs" };
            let path = Target::Device(entry).path()?;
            if bytes.is_empty() {
                return set_value(&path, name, REG_MULTI_SZ, None);
            }
            let converted;
            let data = if ansi {
                converted = wide_bytes(std::str::from_utf8(bytes).map_err(|_| CR_INVALID_DATA)?);
                converted.as_slice()
            } else { bytes };
            if !valid_value(DEVPROP_TYPE_STRING_LIST, data) {
                return Err(CR_INVALID_DATA);
            }
            return set_value(&path, name, REG_MULTI_SZ, Some(data));
        }
    }
    let name = writable_name(prop).ok_or(CR_INVALID_PROPERTY)?;
    let path = Target::Device(entry).path()?;
    if bytes.is_empty() {
        return set_value(&path, name, REG_SZ, None);
    }
    let converted;
    let bytes = if ansi {
        let text = std::str::from_utf8(bytes).map_err(|_| CR_INVALID_DATA)?;
        converted = wide_bytes(text);
        &converted
    } else {
        bytes
    };
    if !valid_value(DEVPROP_TYPE_STRING, bytes) {
        return Err(CR_INVALID_DATA);
    }
    set_value(&path, name, REG_SZ, Some(bytes))
}

unsafe fn legacy(entry: &DevEntry, prop: u32, buffer: *const u8, size: u32, ansi: bool) -> u32 {
    if !buffer.is_null() && size == 0 {
        return CR_INVALID_DATA;
    }
    input(buffer, size)
        .and_then(|bytes| set_legacy(entry, prop, bytes, ansi))
        .err()
        .unwrap_or(CR_SUCCESS)
}

unsafe fn setup_legacy(
    set: HANDLE,
    data: *const u8,
    prop: u32,
    buffer: *const u8,
    size: u32,
    ansi: bool,
) -> BOOL {
    let entry = match devices::entry(set, data, false) {
        Ok(entry) => entry,
        Err(error) => return setup_error(error),
    };
    let cr = legacy(&entry, prop, buffer, size, ansi);
    if cr == CR_NO_SUCH_VALUE {
        return setup_error(ERROR_INVALID_DATA);
    }
    setup_write(cr)
}

pub unsafe extern "win64" fn SetupDiSetDeviceRegistryPropertyA(
    set: HANDLE,
    data: *const u8,
    prop: u32,
    buffer: *const u8,
    size: u32,
) -> BOOL {
    setup_legacy(set, data, prop, buffer, size, true)
}

pub unsafe extern "win64" fn SetupDiSetDeviceRegistryPropertyW(
    set: HANDLE,
    data: *const u8,
    prop: u32,
    buffer: *const u8,
    size: u32,
) -> BOOL {
    setup_legacy(set, data, prop, buffer, size, false)
}

unsafe fn cm_legacy(
    node: u32,
    prop: u32,
    buffer: *const u8,
    size: u32,
    flags: u32,
    ansi: bool,
) -> u32 {
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    let Some(entry) = device(node) else {
        return CR_INVALID_DEVNODE;
    };
    let Some(prop) = prop.checked_sub(1) else {
        return CR_INVALID_PROPERTY;
    };
    legacy(&entry, prop, buffer, size, ansi)
}

local_cm!(CM_Set_DevNode_Registry_PropertyA, CM_Set_DevNode_Registry_Property_ExA,
(node: u32, prop: u32, buffer: *const u8, size: u32, flags: u32), {
    cm_legacy(node, prop, buffer, size, flags, true)
});
local_cm!(CM_Set_DevNode_Registry_PropertyW, CM_Set_DevNode_Registry_Property_ExW,
(node: u32, prop: u32, buffer: *const u8, size: u32, flags: u32), {
    cm_legacy(node, prop, buffer, size, flags, false)
});

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    const TEST_KEY: Key = (
        crate::com::guid("e0f42a15-70ad-4f62-8e48-612b0d328ecb").to_bytes(),
        0x12345,
    );

    fn record(key: Key) -> [u8; 21] {
        let mut bytes = [0xcc; 21];
        bytes[1..17].copy_from_slice(&key.0);
        bytes[17..].copy_from_slice(&key.1.to_le_bytes());
        bytes
    }

    #[test]
    fn device_values_are_typed_shared_and_removed_from_key_enumeration() {
        unsafe {
            let set = SetupDiGetClassDevsA(GUID_DEVCLASS_DISPLAY.as_ptr(), null(), null_mut(), 2);
            let mut dev = [0u8; 33];
            dev[1] = 32;
            let d = dev.as_mut_ptr().add(1);
            assert_eq!(SetupDiEnumDeviceInfo(set, 0, d), TRUE);
            let key = record(TEST_KEY);
            let k = key.as_ptr().add(1);
            let bytes = [0xcc, 0xaa, 0xbb, 0xcc, 0xdd, 0xcc];
            let write: unsafe extern "win64" fn(
                HANDLE,
                *const u8,
                *const u8,
                u32,
                *const u8,
                u32,
                u32,
            ) -> BOOL = SetupDiSetDevicePropertyW;
            assert_eq!(
                crate::lookup("setupapi.dll", "SetupDiSetDevicePropertyW"),
                Some(write as *const ())
            );
            assert_eq!(
                write(set, d, k, DEVPROP_TYPE_UINT32, bytes.as_ptr().add(1), 4, 0),
                TRUE
            );
            let mut output = [0x55; 6];
            let p = output.as_mut_ptr().add(1);
            let mut ty = 0;
            let mut len = 3;
            assert_eq!(
                CM_Get_DevNode_PropertyW(DISPLAY_DEVINST, k, &mut ty, p, &mut len, 0),
                CR_BUFFER_SMALL
            );
            assert_eq!((ty, len, output), (DEVPROP_TYPE_UINT32, 4, [0x55; 6]));
            assert_eq!(
                CM_Get_DevNode_PropertyW(DISPLAY_DEVINST, k, &mut ty, p, &mut len, 0),
                CR_SUCCESS
            );
            assert_eq!(output, [0x55, 0xaa, 0xbb, 0xcc, 0xdd, 0x55]);
            let mut found = [0u8; 20 * 64];
            let mut count = 0;
            assert_eq!(
                SetupDiGetDevicePropertyKeys(set, d, found.as_mut_ptr(), 64, &mut count, 0),
                TRUE
            );
            assert!(found[..count as usize * 20]
                .chunks_exact(20)
                .any(|v| v == &key[1..]));
            let remove: unsafe extern "win64" fn(
                u32,
                *const u8,
                u32,
                *const u8,
                u32,
                u32,
                HANDLE,
            ) -> u32 = CM_Set_DevNode_Property_ExW;
            assert_eq!(
                crate::lookup("cfgmgr32.dll", "CM_Set_DevNode_Property_ExW"),
                Some(remove as *const ())
            );
            assert_eq!(
                remove(DISPLAY_DEVINST, k, NULL, null(), 0, 0, null_mut()),
                CR_SUCCESS
            );
            assert_eq!(
                remove(DISPLAY_DEVINST, k, NULL, null(), 0, 0, null_mut()),
                CR_NO_SUCH_VALUE
            );
            assert_eq!(
                SetupDiGetDevicePropertyW(set, d, k, &mut ty, p, 4, &mut len, 0),
                FALSE
            );
            assert_eq!((crate::teb::last_error(), len), (ERROR_NOT_FOUND, 0));
            let mut after = 0;
            assert_eq!(
                SetupDiGetDevicePropertyKeys(set, d, null_mut(), 0, &mut after, 0),
                FALSE
            );
            assert_eq!(count, after + 1);
            assert_eq!(write(set, d, k, EMPTY, null(), 0, 0), TRUE);
            assert_eq!(write(set, d, k, EMPTY, null(), 0, 0), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_FOUND);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
            assert_eq!(write(set, d, k, EMPTY, null(), 0, 0), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn class_and_interface_values_have_independent_storage_and_protected_fields() {
        unsafe {
            let key = record(TEST_KEY);
            let k = key.as_ptr().add(1);
            let class = GUID_DEVCLASS_DISPLAY.as_ptr();
            let iface_class = GUID_DEVINTERFACE_DISPLAY_ADAPTER.as_ptr();
            let path = to_wide_z(&primary_display_adapter().interface_path);
            let set = SetupDiGetClassDevsW(iface_class, null(), null_mut(), DIGCF_DEVICEINTERFACE);
            let mut iface = [0u8; 32];
            iface[0] = 32;
            let i = iface.as_mut_ptr();
            assert_eq!(
                SetupDiEnumDeviceInterfaces(set, null(), iface_class, 0, i),
                TRUE
            );
            let value = [0xaa, 0xbb, 0xcc];
            assert_eq!(
                CM_Set_Class_Property_ExW(class, k, 0x1003, value.as_ptr(), 3, 0, null_mut()),
                CR_SUCCESS
            );
            assert_eq!(
                SetupDiSetDeviceInterfacePropertyW(set, i, k, 0x1003, value.as_ptr(), 2, 0),
                TRUE
            );
            let mut buf = [0x77; 4];
            let mut ty = 0;
            let mut size = 4;
            let p = buf.as_mut_ptr();
            assert_eq!(
                CM_Get_Device_Interface_PropertyW(path.as_ptr(), k, &mut ty, p, &mut size, 0),
                CR_SUCCESS
            );
            assert_eq!((ty, size, buf), (0x1003, 2, [0xaa, 0xbb, 0x77, 0x77]));
            size = 4;
            assert_eq!(
                CM_Get_Class_PropertyW(class, k, &mut ty, p, &mut size, 0),
                CR_SUCCESS
            );
            assert_eq!((ty, size, buf), (0x1003, 3, [0xaa, 0xbb, 0xcc, 0x77]));
            assert_eq!(
                CM_Get_DevNode_PropertyW(DISPLAY_DEVINST, k, &mut ty, p, &mut size, 0),
                CR_NO_SUCH_VALUE
            );
            let enabled = record(ENABLED);
            let enabled_key = enabled.as_ptr().add(1);
            assert_eq!(
                SetupDiSetDeviceInterfacePropertyW(set, i, enabled_key, 17, &0, 1, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), 5);
            assert_eq!(
                SetupDiSetDeviceInterfacePropertyW(set, i, enabled_key, 17, &0xff, 1, 0),
                TRUE
            );
            let read_only = record(INSTANCE_ID);
            assert_eq!(
                CM_Set_DevNode_PropertyW(
                    DISPLAY_DEVINST,
                    read_only.as_ptr().add(1),
                    0x1003,
                    value.as_ptr(),
                    3,
                    0
                ),
                CR_ACCESS_DENIED
            );
            assert_eq!(
                CM_Set_Device_Interface_PropertyW(path.as_ptr(), k, EMPTY, null(), 0, 0),
                CR_SUCCESS
            );
            assert_eq!(
                CM_Set_Class_PropertyW(class, k, EMPTY, null(), 0, 0),
                CR_SUCCESS
            );
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }

    #[test]
    fn system_managed_instance_metadata_is_typed_read_only_and_keeps_list_terminators() {
        for prop in [2, 4, 10, 15, 16, 17, 18] {
            assert!(registered_property(prop).is_some());
            assert_eq!(writable_name(prop), None);
            let entry = DevEntry::Display(primary_display_adapter());
            assert_eq!(
                set_legacy(&entry, prop, &[], false),
                Err(CR_INVALID_PROPERTY)
            );
            assert_eq!(
                Target::Device(&entry).set((DEVICE, prop + 2), EMPTY, &[]),
                Err(CR_ACCESS_DENIED)
            );
        }
        let flags = 0x81234567u32.to_le_bytes().to_vec();
        for ansi in [true, false] {
            let value = (REG_DWORD, flags.clone());
            assert_eq!(read_registered(REG_DWORD, value.clone(), ansi), Some(value));
            assert!(read_registered(REG_DWORD, (REG_DWORD, vec![0; 3]), ansi).is_none());
            assert!(read_registered(REG_SZ, (REG_DWORD, flags.clone()), ansi).is_none());
            assert!(
                read_registered(REG_MULTI_SZ, (REG_MULTI_SZ, wide_bytes("only\0")), ansi).is_none()
            );
        }
        let ids = "PCI\\TEST\0PCI\\CC_0300\0\0";
        let value = (REG_MULTI_SZ, wide_bytes(ids));
        assert_eq!(
            read_registered(REG_MULTI_SZ, value.clone(), false),
            Some(value.clone())
        );
        assert_eq!(
            read_registered(REG_MULTI_SZ, value, true),
            Some((REG_MULTI_SZ, ids.as_bytes().to_vec()))
        );
    }

    #[test]
    fn legacy_location_round_trips_through_ansi_and_typed_queries() {
        unsafe {
            let set = SetupDiGetClassDevsA(GUID_DEVCLASS_DISPLAY.as_ptr(), null(), null_mut(), 2);
            let mut dev = [0u8; 32];
            dev[0] = 32;
            let d = dev.as_mut_ptr();
            assert_eq!(SetupDiEnumDeviceInfo(set, 0, d), TRUE);
            let ansi = "Réglage\0".as_bytes();
            let wide = wide_bytes("Réglage\0");
            assert_eq!(
                SetupDiSetDeviceRegistryPropertyA(set, d, 13, ansi.as_ptr(), ansi.len() as u32),
                TRUE
            );
            let mut ty = 0;
            let mut size = 32;
            let mut buf = [0u8; 32];
            let key = record((DEVICE, 15));
            let k = key.as_ptr().add(1);
            assert_eq!(
                CM_Get_DevNode_PropertyW(
                    DISPLAY_DEVINST,
                    k,
                    &mut ty,
                    buf.as_mut_ptr(),
                    &mut size,
                    0
                ),
                CR_SUCCESS
            );
            assert_eq!(ty, DEVPROP_TYPE_STRING);
            assert_eq!(&buf[..size as usize], wide);
            assert_eq!(
                SetupDiSetDevicePropertyW(set, d, k, 18, wide.as_ptr(), (wide.len() - 2) as u32, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_DATA);
            assert_eq!(
                SetupDiGetDeviceRegistryPropertyA(
                    set,
                    d,
                    13,
                    &mut ty,
                    buf.as_mut_ptr(),
                    32,
                    &mut size
                ),
                TRUE
            );
            assert_eq!(ty, REG_SZ);
            assert_eq!(&buf[..size as usize], ansi);
            assert_eq!(
                CM_Set_DevNode_Registry_PropertyW(DISPLAY_DEVINST, 14, null(), 0, 0),
                CR_SUCCESS
            );
            assert_eq!(
                SetupDiGetDevicePropertyW(set, d, k, &mut ty, buf.as_mut_ptr(), 32, &mut size, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_NOT_FOUND);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }

    #[test]
    fn driver_properties_use_the_registered_driver_key() {
        unsafe {
            let key = OwnedKey(
                open(
                    HKLM,
                    DISPLAY_DRIVER_REG_SUBKEY,
                    KEY_QUERY_VALUE,
                    OPEN_EXISTING,
                )
                .unwrap(),
            );
            let mut out = [0xcc; 260];
            for (pid, name, ty) in [
                (2, "DriverDateData", 16),
                (3, "DriverVersion", 18),
                (9, "ProviderName", 18),
            ] {
                let property = record((DEVICE_DRIVER, pid));
                let mut kind = 0;
                let mut size = out.len() as u32;
                assert_eq!(
                    CM_Get_DevNode_PropertyW(
                        DISPLAY_DEVINST,
                        property.as_ptr().add(1),
                        &mut kind,
                        out.as_mut_ptr(),
                        &mut size,
                        0
                    ),
                    CR_SUCCESS
                );
                assert_eq!(kind, ty);
                assert_eq!(&out[..size as usize], key.query(name, false).unwrap().1);
            }
        }
    }

    #[test]
    fn system_class_endpoints_are_not_custom_settings_and_bad_outputs_are_rejected() {
        use std::ptr::{dangling, dangling_mut};
        unsafe {
            let class = GUID_DEVINTERFACE_DISPLAY_ADAPTER.as_ptr();
            let value = wide_bytes("invalid\0");
            for pid in [2, 3] {
                let key = record((INTERFACE_CLASS_PROPERTIES, pid));
                assert_eq!(
                    CM_Set_Class_PropertyW(
                        class,
                        key.as_ptr().add(1),
                        DEVPROP_TYPE_STRING,
                        value.as_ptr(),
                        value.len() as u32,
                        1
                    ),
                    CR_ACCESS_DENIED
                );
            }
            let key = record(CLASS_NAME);
            let mut len = 64;
            let mut ty = u32::MAX;
            assert_eq!(
                CM_Get_Class_PropertyW(
                    GUID_DEVCLASS_DISPLAY.as_ptr(),
                    key.as_ptr().add(1),
                    &mut ty,
                    dangling_mut(),
                    &mut len,
                    0,
                ),
                CR_INVALID_POINTER
            );
            assert_eq!((ty, len), (u32::MAX, 64));
            assert_eq!(
                CM_Get_Class_Property_Keys(
                    GUID_DEVCLASS_DISPLAY.as_ptr(),
                    null_mut(),
                    dangling_mut(),
                    0
                ),
                CR_INVALID_POINTER
            );
            let mut handle = null_mut();
            assert_eq!(
                CM_Open_Class_KeyW(dangling(), null(), 1, 1, &mut handle, 0),
                CR_INVALID_POINTER
            );
            assert!(handle.is_null());
            assert_eq!(
                CM_Open_Class_KeyW(class, null(), 1, 0, dangling_mut(), 1),
                CR_INVALID_POINTER
            );
            let mut n = 0xcccccccc;
            assert_eq!(
                CM_Get_Device_Interface_List_SizeW(&mut n, dangling(), null(), 0),
                CR_FAILURE
            );
            assert_eq!(n, 0xcccccccc);
            assert_eq!(
                CM_Get_Device_ID_List_SizeA(&mut n, dangling(), 0),
                CR_INVALID_POINTER
            );
            assert_eq!(n, 0xcccccccc);
        }
    }

    #[test]
    fn invalid_property_shapes_fail_before_touching_the_registry() {
        unsafe {
            let key = record(TEST_KEY);
            let k = key.as_ptr().add(1);
            let data = [1u8, 2, 3, 4];
            let set = |ty, buffer, size, flags| {
                CM_Set_DevNode_PropertyW(DISPLAY_DEVINST, k, ty, buffer, size, flags)
            };
            assert_eq!(set(7, null(), 4, 0), CR_INVALID_POINTER);
            assert_eq!(set(7, std::ptr::dangling(), 4, 0), CR_INVALID_POINTER);
            assert_eq!(
                CM_Set_DevNode_PropertyW(
                    DISPLAY_DEVINST,
                    std::ptr::dangling(),
                    7,
                    data.as_ptr(),
                    4,
                    0
                ),
                CR_INVALID_DATA
            );
            assert_eq!(set(7, data.as_ptr(), 4, 1), CR_INVALID_FLAG);
            assert_eq!(set(7, data.as_ptr(), 3, 0), CR_INVALID_DATA);
            assert_eq!(set(0x1003, data.as_ptr(), 65535, 0), CR_INVALID_DATA);
            assert_eq!(set(0x1012, data.as_ptr(), 4, 0), CR_INVALID_DATA);
            assert_eq!(set(0x2012, data.as_ptr(), 4, 0), CR_INVALID_DATA);
            assert_eq!(set(0x1007, data.as_ptr(), 3, 0), CR_INVALID_DATA);
            assert_eq!(set(17, data.as_ptr(), 1, 0), CR_INVALID_DATA);
            assert_eq!(set(0, data.as_ptr(), 4, 0), CR_INVALID_DATA);
            assert_eq!(set(1, null(), 0, 0), CR_NO_SUCH_VALUE);
            assert!(valid_value(0x2012, &wide_bytes("\0")));
            assert!(valid_value(0x2012, &wide_bytes("\0\0")));
            assert!(!valid_value(0x2012, &wide_bytes("\0extra\0\0")));
            assert!(valid_value(0x2012, &wide_bytes("xy\0ab\0\0")));
            assert!(!valid_value(0x2012, &wide_bytes("x\0\0a\0\0")));
        }
    }
}
