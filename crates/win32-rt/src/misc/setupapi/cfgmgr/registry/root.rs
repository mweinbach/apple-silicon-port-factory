//! Registry storage for guest-created, root-enumerated device records.
//! See Wine 12.0-rc2 dlls/setupapi/devinst.c (create_device, create_iface),
//! copyright 2000 Andreas Mohr for CodeWeavers. LGPL-2.1-or-later.
use super::*;
use crate::advapi32::{RegDeleteTreeW, RegDeleteValueW, RegSetValueExW};

const CR_ALREADY_SUCH_DEVNODE: u32 = 0x10;

fn reserve(path: &str) -> Result<OwnedKey, u32> {
    let mut raw = null_mut();
    let mut disposition = 0;
    let status = unsafe {
        crate::advapi32::registry_create_inheriting_with_disposition(
            HKLM,
            to_wide_z(path).as_ptr(),
            KEY_READ_WRITE,
            &mut raw,
            &mut disposition,
        )
    };
    if status != 0 {
        return Err(map_status(status));
    }
    let key = OwnedKey(raw);
    // Never acquire responsibility for an existing registry subtree.
    if disposition != 1 {
        return Err(CR_ALREADY_SUCH_DEVNODE);
    }
    Ok(key)
}

fn write(key: &OwnedKey, name: &str, kind: u32, bytes: &[u8]) -> Result<(), u32> {
    let status = unsafe {
        RegSetValueExW(
            key.0,
            to_wide_z(name).as_ptr(),
            0,
            kind,
            bytes.as_ptr(),
            bytes.len() as u32,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(map_status(status))
    }
}
fn text(key: &OwnedKey, name: &str, value: &str) -> Result<(), u32> {
    write(key, name, REG_SZ, &wide_bytes(&format!("{value}\0")))
}
fn delete(path: &str) -> Result<(), u32> {
    match unsafe { RegDeleteTreeW(HKLM, to_wide_z(path).as_ptr()) } {
        0 | 2 => Ok(()),
        code => Err(map_status(code)),
    }
}

pub(in super::super) fn reserve_root(node: &local::Node, phantom: bool) -> Result<(), u32> {
    let path = format!(r"{ENUM}\{}", node.id);
    let key = reserve(&path)?;
    let result = (|| {
        if phantom {
            write(&key, "Phantom", REG_DWORD, &1u32.to_le_bytes())?;
        }
        for (prop, name) in [(0, "DeviceDesc"), (7, "Class"), (8, "ClassGUID")] {
            if let Some((_, values)) = node.property(prop) {
                text(&key, name, &values[0])?;
            }
        }
        if let Some(sw) = &node.software {
            for (name, ids) in [
                ("HardwareID", &sw.hardware),
                ("CompatibleIDs", &sw.compatible),
            ] {
                if !ids.is_empty() {
                    let list = format!("{}\0\0", ids.join("\0"));
                    write(&key, name, REG_MULTI_SZ, &wide_bytes(&list))?;
                }
            }
            if let Some(location) = &sw.location {
                text(&key, "LocationInformation", location)?;
            }
            if let Some(container) = node.container() {
                text(&key, "ContainerID", &format_guid(&container))?;
            }
            if sw.capabilities & 1 != 0 {
                write(&key, "Capabilities", REG_DWORD, &4u32.to_le_bytes())?; // CM_DEVCAP_REMOVABLE
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = delete(&path);
    }
    result
}

pub(in super::super) fn publish_root(node: &local::Node) -> Result<(), u32> {
    let key = OwnedKey(open(
        HKLM,
        &format!(r"{ENUM}\{}", node.id),
        2,
        OPEN_EXISTING,
    )?);
    match unsafe { RegDeleteValueW(key.0, to_wide_z("Phantom").as_ptr()) } {
        0 | 2 => Ok(()),
        other => Err(map_status(other)),
    }
}

pub(in super::super) fn set_phantom_marker(node: &local::Node) -> Result<(), u32> {
    let key = OwnedKey(open(
        HKLM,
        &format!(r"{ENUM}\{}", node.id),
        2,
        OPEN_EXISTING,
    )?);
    write(&key, "Phantom", REG_DWORD, &1u32.to_le_bytes())
}

pub(in super::super) fn retire_root(node: &local::Node) -> Result<(), u32> {
    delete(&format!(r"{ENUM}\{}", node.id))
}

pub(in super::super) fn reserve_endpoint(entry: &DevEntry) -> Result<(), u32> {
    let path = interface_path(entry)?;
    let key = reserve(&path)?;
    let result = text(
        &key,
        "SymbolicLink",
        entry.interface_path().ok_or(CR_NO_SUCH_DEVICE_INTERFACE)?,
    );
    if result.is_err() {
        let _ = delete(&path);
    }
    result
}

pub(in super::super) fn retire_endpoint(
    node: &Arc<local::Node>,
    endpoint: &Arc<local::Interface>,
) -> Result<(), u32> {
    let path = interface_path(&DevEntry::Guest(node.clone(), Some(endpoint.clone())))?;
    delete(&path)
}

unsafe fn add_id<T: Unit>(inst: u32, id: *const T, flags: u32) -> u32 {
    if flags & !1 != 0 {
        return CR_INVALID_FLAG;
    }
    let Some(id) = T::input(id) else {
        return CR_INVALID_POINTER;
    };
    if id.is_empty()
        || id.len() >= 200
        || id.contains([',', '/'])
        || !id.bytes().all(|b| (0x21..=0x7e).contains(&b))
    {
        return CR_INVALID_DEVICE_ID;
    }
    let Some(entry) = device(inst) else {
        return CR_INVALID_DEVNODE;
    };
    let DevEntry::Guest(node, _) = &entry else {
        return CR_ACCESS_DENIED;
    };
    // Serialize read-modify-write, and preserve the original ranking of
    // existing hardware and compatible IDs on duplicate insertion.
    static IDS: Mutex<()> = Mutex::new(());
    let _lock = IDS.lock().unwrap();
    if node.removed() {
        return CR_NO_SUCH_DEVNODE;
    }
    let name = if flags == 0 {
        "HardwareID"
    } else {
        "CompatibleIDs"
    };
    let key = match open(HKLM, &format!(r"{ENUM}\{}", node.id), 3, OPEN_EXISTING) {
        Ok(raw) => OwnedKey(raw),
        Err(cr) => return cr,
    };
    let mut current = match key.query(name, false) {
        Err(CR_NO_SUCH_VALUE) => Vec::new(),
        Err(cr) => return cr,
        Ok((REG_MULTI_SZ, bytes)) if properties::valid_value(DEVPROP_TYPE_STRING_LIST, &bytes) => {
            let words = bytes
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect::<Vec<_>>();
            let Ok(text) = String::from_utf16(&words) else {
                return CR_INVALID_DATA;
            };
            text.split('\0')
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect()
        }
        Ok(_) => return CR_WRONG_TYPE,
    };
    if current.iter().any(|s| s.eq_ignore_ascii_case(&id)) {
        return CR_SUCCESS;
    }
    current.push(id);
    let bytes = wide_bytes(&format!("{}\0\0", current.join("\0")));
    if !properties::valid_value(DEVPROP_TYPE_STRING_LIST, &bytes) {
        return CR_INVALID_DATA;
    }
    write(&key, name, REG_MULTI_SZ, &bytes)
        .err()
        .unwrap_or(CR_SUCCESS)
}

local_cm!(CM_Add_IDA,CM_Add_ID_ExA,(node:u32,id:LPSTR,flags:u32),{add_id(node,id,flags)});
local_cm!(CM_Add_IDW,CM_Add_ID_ExW,(node:u32,id:LPWSTR,flags:u32),{add_id(node,id,flags)});
