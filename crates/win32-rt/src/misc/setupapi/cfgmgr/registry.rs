//! SetupAPI and Configuration Manager views of the guest's in-memory registry.
//! Adapted from Wine 12.0-rc2 dlls/cfgmgr32/cfgmgr32.c, dlls/setupapi/devinst.c,
//! include/cfgmgr32.h, include/devpkey.h and include/setupapi.h.
//! Copyright (C) 2023 Mohamad Al-Jaf, 2025 Vibhav Pant, 2000 Andreas Mohr and
//! 2010 Maarten Lankhorst for CodeWeavers. LGPL-2.1-or-later.

use super::*;
use crate::advapi32::{
    registry_create_inheriting, RegCloseKey, RegOpenKeyExW, RegQueryValueExA, RegQueryValueExW,
};
use std::ptr::null_mut;

mod resources;
pub use resources::*;
mod root;
pub use root::*;
mod config;
pub use config::*;
mod profiles;
pub use profiles::*;
pub(super) mod properties;
pub use properties::*;

const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKCC: HANDLE = 0x8000_0005usize as HANDLE;
const CONTROL_CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class";
const CLASS_INSTALLERS: &str = r"SYSTEM\CurrentControlSet\Control\CoDeviceInstallers";
const DEVICE_CLASSES: &str = r"SYSTEM\CurrentControlSet\Control\DeviceClasses";
const ENUM: &str = r"SYSTEM\CurrentControlSet\Enum";
const OPEN_ALWAYS: u32 = 0;
const OPEN_EXISTING: u32 = 1;
const KEY_QUERY_VALUE: u32 = 1;
const KEY_READ_WRITE: u32 = 0x2001f;
const ERROR_KEY_DOES_NOT_EXIST: u32 = 0xe000_0204;
const CR_WRONG_TYPE: u32 = 0x26;
const CM_REGISTRY_SOFTWARE: u32 = 1;
const CM_REGISTRY_USER: u32 = 0x100;
const CM_REGISTRY_CONFIG: u32 = 0x200;

pub(super) fn map_status(status: u32) -> u32 {
    match status {
        2 => CR_NO_SUCH_REGISTRY_KEY,
        5 => CR_ACCESS_DENIED,
        8 | 14 => 2, // CR_OUT_OF_MEMORY
        234 => CR_BUFFER_SMALL,
        _ => CR_FAILURE,
    }
}

// Callers pass only runtime-generated paths and validated identifiers. A read
// or RegDisposition_OpenExisting never populates a missing registry branch.
fn open(root: HANDLE, path: &str, access: u32, disposition: u32) -> Result<HANDLE, u32> {
    let path = to_wide_z(path);
    let mut result = null_mut();
    let status = unsafe {
        match disposition {
            OPEN_EXISTING => RegOpenKeyExW(root, path.as_ptr(), 0, access, &mut result),
            OPEN_ALWAYS => registry_create_inheriting(root, path.as_ptr(), access, &mut result),
            _ => return Err(CR_INVALID_DATA),
        }
    };
    if status == 0 && !result.is_null() {
        Ok(result)
    } else {
        Err(map_status(status))
    }
}

// Only query helpers own their keys. CM_Open_* and SetupDiOpen* transfer an
// ordinary guest HKEY to the caller, which can then use RegCloseKey.
struct OwnedKey(HANDLE);

impl Drop for OwnedKey {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

impl OwnedKey {
    // For class policy markers the presence of the registry value is the
    // setting. Its contents can be an empty string or even a zero-length blob.
    fn contains(&self, name: &str) -> Result<bool, u32> {
        let mut size = 0;
        match unsafe {
            RegQueryValueExW(
                self.0,
                to_wide_z(name).as_ptr(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut size,
            )
        } {
            0 | 234 => Ok(true),
            2 => Ok(false),
            status => Err(map_status(status)),
        }
    }

    fn query(&self, name: &str, ansi: bool) -> Result<Value, u32> {
        let wide = to_wide_z(name);
        let narrow = format!("{name}\0");
        let call = |data: *mut u8, ty: &mut u32, len: &mut u32| unsafe {
            if ansi {
                RegQueryValueExA(self.0, narrow.as_ptr(), null_mut(), ty, data, len)
            } else {
                RegQueryValueExW(self.0, wide.as_ptr(), null_mut(), ty, data, len)
            }
        };
        let mut ty = 0;
        let mut len = 0;
        let check = |status| match status {
            0 => Ok(()),
            2 => Err(CR_NO_SUCH_VALUE),
            _ => Err(map_status(status)),
        };
        check(call(null_mut(), &mut ty, &mut len))?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len as usize).map_err(|_| 2u32)?;
        bytes.resize(len as usize, 0);
        check(call(bytes.as_mut_ptr(), &mut ty, &mut len))?;
        bytes.truncate(len as usize);
        Ok((ty, bytes))
    }
}

fn class_path(class: Option<[u8; 16]>, interface: bool) -> String {
    let base = if interface {
        DEVICE_CLASSES
    } else {
        CONTROL_CLASS
    };
    if let Some(bytes) = class {
        // A GUID has only integer fields and every bit pattern is valid.
        let guid = unsafe { bytes.as_ptr().cast::<GUID>().read_unaligned() };
        format!("{base}\\{}", format_guid(&guid))
    } else {
        base.to_owned()
    }
}

fn open_class(
    class: Option<[u8; 16]>,
    access: u32,
    disposition: u32,
    flags: u32,
) -> Result<HANDLE, u32> {
    if flags > 1 {
        return Err(CR_INVALID_FLAG);
    }
    let interface = flags == 1;
    let known = if interface { &INTERFACES } else { &CLASSES };
    let path = class_path(class, interface);
    if disposition == OPEN_ALWAYS && class.is_some_and(|g| !known.contains(&g)) {
        // No class installation service. Existing guest keys can be opened,
        // but an arbitrary unregistered setup class cannot be created here.
        return open(HKLM, &path, access, OPEN_EXISTING).map_err(|e| {
            if e == CR_NO_SUCH_REGISTRY_KEY {
                CR_ACCESS_DENIED
            } else {
                e
            }
        });
    }
    open(HKLM, &path, access, disposition)
}

unsafe fn cm_key(out: *mut HANDLE, make: impl FnOnce() -> Result<HANDLE, u32>) -> u32 {
    if !accessible(out as usize, std::mem::size_of::<HANDLE>(), true) {
        return CR_INVALID_POINTER;
    }
    match make() {
        Ok(key) => {
            out.write_unaligned(key);
            CR_SUCCESS
        }
        Err(error) => error,
    }
}

local_cm!(CM_Open_Class_KeyA, CM_Open_Class_Key_ExA,
(class: *const u8, name: LPCSTR, access: u32, disposition: u32, out: *mut HANDLE, flags: u32), {
    if !name.is_null() { return CR_INVALID_DATA; }
    let Ok(guid) = devices::optional_class(class) else { return CR_INVALID_POINTER; };
    cm_key(out, || open_class(guid, access, disposition, flags))
});
local_cm!(CM_Open_Class_KeyW, CM_Open_Class_Key_ExW,
(class: *const u8, name: LPCWSTR, access: u32, disposition: u32, out: *mut HANDLE, flags: u32), {
    if !name.is_null() { return CR_INVALID_DATA; }
    let Ok(guid) = devices::optional_class(class) else { return CR_INVALID_POINTER; };
    cm_key(out, || open_class(guid, access, disposition, flags))
});

fn setup_key(result: Result<HANDLE, u32>) -> HANDLE {
    match result {
        Ok(key) => {
            set_err(0);
            key
        }
        Err(error) => {
            set_err(error);
            INVALID_HANDLE_VALUE
        }
    }
}

fn setup_status(cr: u32) -> u32 {
    CM_MapCrToWin32Err(cr, ERROR_INVALID_PARAMETER)
}

unsafe fn setup_class_key(class: *const u8, access: u32, flags: u32) -> HANDLE {
    let cm_flags = match flags {
        1 => 0, // DIOCR_INSTALLER
        2 => 1, // DIOCR_INTERFACE
        _ => return setup_key(Err(ERROR_INVALID_PARAMETER)),
    };
    let Ok(guid) = devices::optional_class(class) else {
        return setup_key(Err(ERROR_INVALID_PARAMETER));
    };
    setup_key(open_class(guid, access, OPEN_EXISTING, cm_flags).map_err(setup_status))
}

pub unsafe extern "win64" fn SetupDiOpenClassRegKey(class: *const u8, access: u32) -> HANDLE {
    setup_class_key(class, access, 1)
}

pub unsafe extern "win64" fn SetupDiOpenClassRegKeyExA(
    class: *const u8,
    access: u32,
    flags: u32,
    machine: LPCSTR,
    reserved: *mut c_void,
) -> HANDLE {
    if !local_setup(machine.cast(), reserved) {
        return INVALID_HANDLE_VALUE;
    }
    setup_class_key(class, access, flags)
}

pub unsafe extern "win64" fn SetupDiOpenClassRegKeyExW(
    class: *const u8,
    access: u32,
    flags: u32,
    machine: LPCWSTR,
    reserved: *mut c_void,
) -> HANDLE {
    if !local_setup(machine.cast(), reserved) {
        return INVALID_HANDLE_VALUE;
    }
    setup_class_key(class, access, flags)
}

fn open_node(
    entry: &DevEntry,
    access: u32,
    profile: u32,
    disposition: u32,
    flags: u32,
) -> Result<HANDLE, u32> {
    let root = match flags & !CM_REGISTRY_SOFTWARE {
        0 => HKLM,
        CM_REGISTRY_USER => HKCU,
        CM_REGISTRY_CONFIG if profile == 0 => HKCC,
        CM_REGISTRY_CONFIG => return Err(CR_CALL_NOT_IMPLEMENTED),
        _ => return Err(CR_INVALID_FLAG),
    };
    if matches!(entry, DevEntry::Root) {
        return Err(CR_NO_SUCH_REGISTRY_KEY);
    }
    let path = if flags & CM_REGISTRY_SOFTWARE != 0 {
        // The PCI display adapter alone has an installed driver key.
        if !matches!(entry, DevEntry::Display(_)) {
            return Err(CR_NO_SUCH_VALUE);
        }
        DISPLAY_DRIVER_REG_SUBKEY.to_owned()
    } else {
        if root == HKLM {
            parameter_path(entry, false)?
        } else {
            format!(r"{ENUM}\{}", entry.instance_id())
        }
    };
    open(root, &path, access, disposition)
}

pub(super) fn install_parameters(
    node: &Arc<local::Node>,
    values: Vec<(String, u32, Vec<u8>)>,
    publish: impl FnOnce() -> Result<(), u32>,
) -> Result<(), u32> {
    let root = format!(r"{ENUM}\{}", node.id);
    let key = OwnedKey(open(HKLM, &root, KEY_READ_WRITE, OPEN_EXISTING).map_err(setup_status)?);
    crate::advapi32::set_registry_child_values(key.0, "Device Parameters", values, publish)
}

local_cm!(CM_Open_DevNode_Key, CM_Open_DevNode_Key_Ex,
(node: u32, access: u32, profile: u32, disposition: u32, out: *mut HANDLE, flags: u32), {
    cm_key(out, || {
        let entry = device(node).ok_or(CR_NO_SUCH_DEVNODE)?;
        open_node(&entry, access, profile, disposition, flags)
    })
});

// A default DIF handler is only safe when the guest has not registered a
// class or device co-installer or a class installer. Do not load or execute
// DLLs named by these registry values, and do not silently skip an installer.
pub(in super::super) fn has_installer(entry: &DevEntry) -> Result<bool, u32> {
    Ok(has_class_installer(entry.class_guid())? || installer_value(
        open_node(entry, KEY_QUERY_VALUE, 0, OPEN_EXISTING, CM_REGISTRY_SOFTWARE),
        "CoInstallers32",
    )?)
}

fn installer_value(key: Result<HANDLE, u32>, name: &str) -> Result<bool, u32> {
    let key = match key {
        Ok(key) => OwnedKey(key),
        Err(CR_NO_SUCH_REGISTRY_KEY | CR_NO_SUCH_VALUE) => return Ok(false),
        Err(cr) => return Err(setup_status(cr)),
    };
    key.contains(name).map_err(setup_status)
}

pub(in super::super) fn has_class_installer(class: &[u8; 16]) -> Result<bool, u32> {
    let guid = unsafe { class.as_ptr().cast::<GUID>().read_unaligned() };
    Ok(installer_value(
        open(HKLM, CLASS_INSTALLERS, KEY_QUERY_VALUE, OPEN_EXISTING),
        &format_guid(&guid),
    )? || installer_value(
        open_class(Some(*class), KEY_QUERY_VALUE, OPEN_EXISTING, 0),
        "Installer32",
    )?)
}

unsafe fn setup_node(
    set: HANDLE,
    data: *const u8,
    scope: u32,
    profile: u32,
    kind: u32,
    access: u32,
    disposition: u32,
) -> Result<HANDLE, u32> {
    let entry = devices::entry(set, data, false)?;
    let flags = match scope {
        1 => 0,
        2 => CM_REGISTRY_CONFIG,
        _ => return Err(ERROR_INVALID_FLAGS),
    } | match kind {
        1 => 0, // DIREG_DEV
        DIREG_DRV => CM_REGISTRY_SOFTWARE,
        _ => return Err(ERROR_INVALID_FLAGS),
    };
    if matches!(&entry, DevEntry::Guest(node, _) if !node.present()) {
        return Err(0xe000_0208); // ERROR_DEVINFO_NOT_REGISTERED
    }
    open_node(&entry, access, profile, disposition, flags).map_err(|cr| match cr {
        CR_NO_SUCH_REGISTRY_KEY | CR_NO_SUCH_VALUE => ERROR_KEY_DOES_NOT_EXIST,
        _ => setup_status(cr),
    })
}

pub unsafe extern "win64" fn SetupDiOpenDevRegKey(
    set: HANDLE,
    data: *const u8,
    scope: u32,
    profile: u32,
    kind: u32,
    access: u32,
) -> HANDLE {
    setup_key(setup_node(
        set,
        data,
        scope,
        profile,
        kind,
        access,
        OPEN_EXISTING,
    ))
}

fn no_inf<T>(inf: HANDLE, section: *const T) -> Result<(), u32> {
    if inf.is_null() {
        Ok(())
    } else if section.is_null() {
        Err(ERROR_INVALID_PARAMETER)
    } else {
        // Never create keys or report success for an unexecuted INF section.
        Err(120) // ERROR_CALL_NOT_IMPLEMENTED
    }
}

pub unsafe extern "win64" fn SetupDiCreateDevRegKeyA(
    set: HANDLE,
    data: *const u8,
    scope: u32,
    profile: u32,
    kind: u32,
    inf: HANDLE,
    section: LPCSTR,
) -> HANDLE {
    setup_key(
        no_inf(inf, section)
            .and_then(|_| setup_node(set, data, scope, profile, kind, KEY_READ_WRITE, OPEN_ALWAYS)),
    )
}

pub unsafe extern "win64" fn SetupDiCreateDevRegKeyW(
    set: HANDLE,
    data: *const u8,
    scope: u32,
    profile: u32,
    kind: u32,
    inf: HANDLE,
    section: LPCWSTR,
) -> HANDLE {
    setup_key(
        no_inf(inf, section)
            .and_then(|_| setup_node(set, data, scope, profile, kind, KEY_READ_WRITE, OPEN_ALWAYS)),
    )
}

fn interface_path(entry: &DevEntry) -> Result<String, u32> {
    // The optional reference string is one validated component below the
    // device link. An empty reference uses the single-character "#" key.
    let name = entry
        .interface_path()
        .and_then(|p| p.strip_prefix(r"\\?\"))
        .ok_or(CR_NO_SUCH_DEVICE_INTERFACE)?;
    let class = entry.interface_guid().ok_or(CR_NO_SUCH_DEVICE_INTERFACE)?;
    let base = class_path(Some(*class), true);
    let (name, reference) = name.split_once('\\').unwrap_or((name, ""));
    Ok(format!(r"{base}\##?#{name}\#{reference}"))
}

fn open_interface(entry: &DevEntry, access: u32, disposition: u32) -> Result<HANDLE, u32> {
    open(HKLM, &parameter_path(entry, true)?, access, disposition)
}

// Only SetupDiCreateDeviceInterface uses this path. An explicit registration
// request for an already supported interface opens its guest storage on demand.
pub(in super::super) fn ensure_interface_parameters(entry: &DevEntry) -> Result<(), u32> {
    let _key = OwnedKey(open_interface(entry, KEY_READ_WRITE, OPEN_ALWAYS).map_err(setup_status)?);
    Ok(())
}

fn parameter_path(entry: &DevEntry, interface: bool) -> Result<String, u32> {
    let base = if interface {
        interface_path(entry)?
    } else if matches!(entry, DevEntry::Root) {
        return Err(CR_NO_SUCH_REGISTRY_KEY);
    } else {
        format!(r"{ENUM}\{}", entry.instance_id())
    };
    Ok(format!(r"{base}\Device Parameters"))
}

unsafe fn resolve_interface<T: Unit>(path: *const T) -> Result<DevEntry, u32> {
    let path = devices::optional_input(path)
        .map_err(|_| CR_INVALID_POINTER)?
        .ok_or(CR_INVALID_POINTER)?;
    if !path.starts_with(r"\\?\") || !path.contains('#') {
        return Err(CR_INVALID_DATA);
    }
    interface_entry(&path).ok_or(CR_NO_SUCH_DEVICE_INTERFACE)
}

unsafe fn cm_interface<T: Unit>(
    path: *const T,
    access: u32,
    disposition: u32,
    out: *mut HANDLE,
    flags: u32,
) -> u32 {
    cm_key(out, || {
        if flags != 0 {
            return Err(CR_INVALID_FLAG);
        }
        let entry = resolve_interface(path)?;
        open_interface(&entry, access, disposition)
    })
}

local_cm!(CM_Open_Device_Interface_KeyA, CM_Open_Device_Interface_Key_ExA,
(path: LPCSTR, access: u32, disposition: u32, out: *mut HANDLE, flags: u32), {
    cm_interface(path, access, disposition, out, flags)
});
local_cm!(CM_Open_Device_Interface_KeyW, CM_Open_Device_Interface_Key_ExW,
(path: LPCWSTR, access: u32, disposition: u32, out: *mut HANDLE, flags: u32), {
    cm_interface(path, access, disposition, out, flags)
});

unsafe fn setup_interface(
    set: HANDLE,
    data: *const u8,
    reserved: u32,
    access: u32,
    disposition: u32,
) -> Result<HANDLE, u32> {
    if reserved != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let entry = devices::entry(set, data, true)?;
    open_interface(&entry, access, disposition).map_err(setup_status)
}

pub unsafe extern "win64" fn SetupDiOpenDeviceInterfaceRegKey(
    set: HANDLE,
    data: *const u8,
    reserved: u32,
    access: u32,
) -> HANDLE {
    setup_key(setup_interface(set, data, reserved, access, OPEN_EXISTING))
}

pub unsafe extern "win64" fn SetupDiCreateDeviceInterfaceRegKeyA(
    set: HANDLE,
    data: *const u8,
    reserved: u32,
    access: u32,
    inf: HANDLE,
    section: LPCSTR,
) -> HANDLE {
    setup_key(
        no_inf(inf, section)
            .and_then(|_| setup_interface(set, data, reserved, access, OPEN_ALWAYS)),
    )
}

pub unsafe extern "win64" fn SetupDiCreateDeviceInterfaceRegKeyW(
    set: HANDLE,
    data: *const u8,
    reserved: u32,
    access: u32,
    inf: HANDLE,
    section: LPCWSTR,
) -> HANDLE {
    setup_key(
        no_inf(inf, section)
            .and_then(|_| setup_interface(set, data, reserved, access, OPEN_ALWAYS)),
    )
}

// Delete exactly the guest-only Device Parameters leaf opened above. No
// recursive deletion, profile-wide operations or removal of a driver key.
// Neither the parent instance, its Properties branch nor the interface
// registration can be affected by removing this application metadata.
fn delete_parameters(entry: &DevEntry, interface: bool) -> u32 {
    let path = match parameter_path(entry, interface) {
        Ok(path) => to_wide_z(&path),
        Err(cr) => return cr,
    };
    match unsafe { crate::advapi32::RegDeleteKeyW(HKLM, path.as_ptr()) } {
        0 => CR_SUCCESS,
        status => map_status(status),
    }
}

local_cm!(CM_Delete_DevNode_Key, CM_Delete_DevNode_Key_Ex,
(node: u32, profile: u32, flags: u32), {
    let Some(entry) = device(node) else { return CR_NO_SUCH_DEVNODE; };
    match flags & !CM_REGISTRY_SOFTWARE {
        0 => (),
        CM_REGISTRY_CONFIG | CM_REGISTRY_USER => return CR_CALL_NOT_IMPLEMENTED,
        _ => return CR_INVALID_FLAG,
    }
    if flags & CM_REGISTRY_SOFTWARE != 0 { return CR_ACCESS_DENIED; }
    if profile != 0 { return CR_CALL_NOT_IMPLEMENTED; }
    delete_parameters(&entry, false)
});

unsafe fn cm_delete_interface<T: Unit>(path: *const T, flags: u32) -> u32 {
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    match resolve_interface(path) {
        Ok(entry) => delete_parameters(&entry, true),
        Err(cr) => cr,
    }
}

local_cm!(CM_Delete_Device_Interface_KeyA, CM_Delete_Device_Interface_Key_ExA,
(path: LPCSTR, flags: u32), { cm_delete_interface(path, flags) });
local_cm!(CM_Delete_Device_Interface_KeyW, CM_Delete_Device_Interface_Key_ExW,
(path: LPCWSTR, flags: u32), { cm_delete_interface(path, flags) });

pub unsafe extern "win64" fn SetupDiDeleteDevRegKey(
    set: HANDLE,
    data: *const u8,
    scope: u32,
    profile: u32,
    kind: u32,
) -> BOOL {
    let entry = match devices::entry(set, data, false) {
        Ok(entry) => entry,
        Err(error) => return setup_error(error),
    };
    if !matches!(scope, 1 | 2) || !matches!(kind, 1 | DIREG_DRV | 4) {
        return setup_error(ERROR_INVALID_FLAGS);
    }
    if kind != 1 {
        return setup_result(CR_ACCESS_DENIED);
    }
    if scope != 1 || profile != 0 {
        return setup_result(CR_CALL_NOT_IMPLEMENTED);
    }
    setup_result(delete_parameters(&entry, false))
}

pub use self::SetupDiDeleteDevRegKey as SetupDiDeleteDeviceRegKey;

pub unsafe extern "win64" fn SetupDiDeleteDeviceInterfaceRegKey(
    set: HANDLE,
    data: *const u8,
    reserved: u32,
) -> BOOL {
    if reserved != 0 {
        return setup_error(ERROR_INVALID_PARAMETER);
    }
    match devices::entry(set, data, true) {
        Ok(entry) => setup_result(delete_parameters(&entry, true)),
        Err(error) => setup_error(error),
    }
}

const CLASS_REGISTRY: [u8; 16] =
    crate::com::guid("4321918b-f69e-470d-a5de-4d88c75ad24b").to_bytes();
const DEVPROP_TYPE_INT32: u32 = 6;
const CLASS_COINSTALLERS: Key = (
    crate::com::guid("713d1703-a2e2-49f5-9214-56472ef3da5c").to_bytes(),
    2,
);
const CLASS_MARKERS: &[(Key, &str)] = &[
    ((DEVICE_CLASS, 7), "NoInstallClass"),
    ((DEVICE_CLASS, 8), "NoDisplayClass"),
    ((DEVICE_CLASS, 9), "SilentInstall"),
    ((DEVICE_CLASS, 10), "NoUseClass"),
];
const REG_BINARY: u32 = 3;
pub(super) const REG_DWORD: u32 = 4;
const DEVPROP_TYPE_SECURITY_DESCRIPTOR: u32 = 0x13;
const DEVPROP_TYPE_SECURITY_DESCRIPTOR_STRING: u32 = 0x14;

// Only advertise properties backed by a value in the guest class key.
// Each tuple is a DEVPROPKEY, registry value, registry type and DEVPROPTYPE.
const ATTRIBUTES: &[(Key, &str, u32, u32)] = &[
    (CLASS_NAME, "Class", REG_SZ, DEVPROP_TYPE_STRING),
    (CLASS_DESCRIPTION, "", REG_SZ, DEVPROP_TYPE_STRING),
    (NAME, "", REG_SZ, DEVPROP_TYPE_STRING),
    (
        (CLASS_REGISTRY, 19),
        "UpperFilters",
        REG_MULTI_SZ,
        DEVPROP_TYPE_STRING_LIST,
    ),
    (
        (CLASS_REGISTRY, 20),
        "LowerFilters",
        REG_MULTI_SZ,
        DEVPROP_TYPE_STRING_LIST,
    ),
    (
        (CLASS_REGISTRY, 25),
        "Security",
        REG_BINARY,
        DEVPROP_TYPE_SECURITY_DESCRIPTOR,
    ),
    (
        (CLASS_REGISTRY, 26),
        "SecuritySDS",
        REG_SZ,
        DEVPROP_TYPE_SECURITY_DESCRIPTOR_STRING,
    ),
    (
        (CLASS_REGISTRY, 27),
        "DevType",
        REG_DWORD,
        DEVPROP_TYPE_UINT32,
    ),
    (
        (CLASS_REGISTRY, 28),
        "Exclusive",
        REG_DWORD,
        DEVPROP_TYPE_BOOLEAN,
    ),
    (
        (CLASS_REGISTRY, 29),
        "Characteristics",
        REG_DWORD,
        DEVPROP_TYPE_INT32,
    ),
    ((DEVICE_CLASS, 4), "Icon", REG_SZ, DEVPROP_TYPE_STRING),
    (
        (DEVICE_CLASS, 5),
        "Installer32",
        REG_SZ,
        DEVPROP_TYPE_STRING,
    ),
    (
        (DEVICE_CLASS, 6),
        "EnumPropPages32",
        REG_SZ,
        DEVPROP_TYPE_STRING,
    ),
    (
        (DEVICE_CLASS, 11),
        "Default Service",
        REG_SZ,
        DEVPROP_TYPE_STRING,
    ),
    (
        (DEVICE_CLASS, 12),
        "IconPath",
        REG_MULTI_SZ,
        DEVPROP_TYPE_STRING_LIST,
    ),
];

fn read_attribute(key: &OwnedKey, property: Key, ansi: bool, raw: bool) -> Result<Value, u32> {
    let &(_, name, expected, ty) = ATTRIBUTES
        .iter()
        .find(|a| a.0 == property)
        .ok_or(CR_NO_SUCH_VALUE)?;
    let (kind, bytes) = key.query(name, ansi)?;
    if kind != expected || (kind == REG_DWORD && bytes.len() != 4) {
        return Err(CR_WRONG_TYPE);
    }
    if raw {
        Ok((kind, bytes))
    } else if ty == DEVPROP_TYPE_BOOLEAN {
        Ok((
            ty,
            vec![if bytes.iter().any(|&b| b != 0) {
                0xff
            } else {
                0
            }],
        ))
    } else {
        Ok((ty, bytes))
    }
}

fn class_handle(guid: [u8; 16], flags: u32) -> Result<OwnedKey, u32> {
    open_class(Some(guid), KEY_QUERY_VALUE, OPEN_EXISTING, flags).map(OwnedKey)
}

fn class_coinstallers(guid: [u8; 16]) -> Result<Value, u32> {
    let key = match open(HKLM, CLASS_INSTALLERS, KEY_QUERY_VALUE, OPEN_EXISTING) {
        Ok(key) => OwnedKey(key),
        Err(CR_NO_SUCH_REGISTRY_KEY) => return Err(CR_NO_SUCH_VALUE),
        Err(cr) => return Err(cr),
    };
    let guid = unsafe { guid.as_ptr().cast::<GUID>().read_unaligned() };
    let (kind, bytes) = key.query(&format_guid(&guid), false)?;
    if kind != REG_MULTI_SZ {
        return Err(CR_WRONG_TYPE);
    }
    Ok((DEVPROP_TYPE_STRING_LIST, bytes))
}

pub(super) fn class_value(guid: [u8; 16], property: Key, flags: u32) -> Result<Value, u32> {
    let key = class_handle(guid, flags)?;
    // Interface class keys do not describe the device setup class.
    if flags == 0 {
        if ATTRIBUTES.iter().any(|a| a.0 == property) {
            return read_attribute(&key, property, false, false);
        }
        if let Some((_, name)) = CLASS_MARKERS.iter().find(|a| a.0 == property) {
            return if key.contains(name)? {
                Ok((DEVPROP_TYPE_BOOLEAN, vec![0xff]))
            } else {
                Err(CR_NO_SUCH_VALUE)
            };
        }
        if property == CLASS_COINSTALLERS {
            return class_coinstallers(guid);
        }
    }
    properties::Target::Class(guid, flags == 1)
        .get(property)
        .ok_or(CR_NO_SUCH_VALUE)
}

// Enumerate supported registrations in stable CM order. SetupAPI only applies
// NoUseClass and the two DIBCI filters when building a class info list.
// A direct name lookup can still find a registered but hidden setup class.
pub(super) enum ClassQuery<'a> {
    All,
    ByName(&'a str),
    Visible(u32),
}

const DIBCI_NOINSTALLCLASS: u32 = 1;
const DIBCI_NODISPLAYCLASS: u32 = 2;

fn class_visible(flags: u32, has: impl Fn(&str) -> Result<bool, u32>) -> Result<bool, u32> {
    Ok(!has("NoUseClass")?
        && (flags & DIBCI_NOINSTALLCLASS == 0 || !has("NoInstallClass")?)
        && (flags & DIBCI_NODISPLAYCLASS == 0 || !has("NoDisplayClass")?))
}

// SP_DEVINSTALL_PARAMS treats NoUseClass and NoInstallClass as an
// ExcludeFromSelect covering the entire class. NoDisplayClass only affects
// device display and does not hide a driver from the candidate search.
pub(in super::super) fn excluded_class(guid: [u8; 16]) -> Result<bool, u32> {
    let key = match class_handle(guid, 0) {
        Ok(key) => key,
        Err(CR_NO_SUCH_REGISTRY_KEY) => return Ok(false),
        Err(cr) => return Err(setup_status(cr)),
    };
    class_visible(DIBCI_NOINSTALLCLASS, |name| key.contains(name))
        .map(|visible| !visible)
        .map_err(setup_status)
}

pub(super) fn setup_classes(query: ClassQuery<'_>) -> Result<Vec<[u8; 16]>, u32> {
    let mut classes = Vec::new();
    for guid in CLASSES {
        let key = match class_handle(guid, 0) {
            Ok(key) => key,
            Err(CR_NO_SUCH_REGISTRY_KEY) => continue,
            Err(cr) => return Err(cr),
        };
        let include = match query {
            ClassQuery::All => true,
            ClassQuery::ByName(name) => match read_attribute(&key, CLASS_NAME, false, false) {
                Ok((_, data)) => decode_text(&data).is_some_and(|s| s.eq_ignore_ascii_case(name)),
                Err(CR_NO_SUCH_VALUE | CR_WRONG_TYPE) => false,
                Err(cr) => return Err(cr),
            },
            ClassQuery::Visible(flags) => class_visible(flags, |name| key.contains(name))?,
        };
        if include {
            classes.push(guid);
        }
    }
    Ok(classes)
}

pub(super) fn class_text(guid: [u8; 16], property: Key) -> Option<String> {
    let (_, data) = class_value(guid, property, 0).ok()?;
    decode_text(&data)
}

// DEVPKEY_DeviceInterfaceClass_DefaultInterface is a symbolic link, not an
// instance ID or a hardware ID. Only an explicitly published endpoint counts.
pub(in super::super) fn default_interface(guid: [u8; 16]) -> Option<String> {
    let (DEVPROP_TYPE_STRING, data) =
        properties::Target::Class(guid, true).get(properties::DEFAULT_INTERFACE)?
    else {
        return None;
    };
    decode_text(&data).filter(|path| !path.is_empty())
}

pub(in super::super) fn driver_text(entry: &DevEntry, pid: u32) -> Option<String> {
    let (DEVPROP_TYPE_STRING, data) = properties::driver_value(entry, pid)? else {
        return None;
    };
    decode_text(&data).filter(|s| !s.is_empty())
}

fn decode_text(data: &[u8]) -> Option<String> {
    if data.len() % 2 != 0 {
        return None;
    }
    let text: Vec<u16> = data
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .take_while(|&v| v != 0)
        .collect();
    Some(String::from_utf16_lossy(&text))
}

pub(super) fn class_keys(guid: [u8; 16], flags: u32) -> Result<Vec<Key>, u32> {
    let key = class_handle(guid, flags)?;
    let mut keys = Vec::new();
    if flags == 0 {
        keys.extend(
            ATTRIBUTES
                .iter()
                .filter_map(|a| read_attribute(&key, a.0, false, false).ok().map(|_| a.0)),
        );
        for &(property, name) in CLASS_MARKERS {
            if key.contains(name)? {
                keys.push(property);
            }
        }
        if class_coinstallers(guid).is_ok() {
            keys.push(CLASS_COINSTALLERS);
        }
    }
    properties::Target::Class(guid, flags == 1).extend_keys(&mut keys);
    Ok(keys)
}

unsafe fn cm_output(
    ty: *mut u32,
    out: *mut u8,
    size: *mut u32,
    read: impl FnOnce() -> Result<Value, u32>,
) -> u32 {
    if !accessible(size as usize, 4, true) || (out.is_null() && size.read_unaligned() != 0) {
        return CR_INVALID_POINTER;
    }
    match read() {
        Ok(value) => write_value(ty, out, size.read_unaligned(), size, Some(value)),
        Err(cr) => {
            if matches!(cr, CR_NO_SUCH_VALUE | CR_NO_SUCH_REGISTRY_KEY) {
                size.write_unaligned(0);
            }
            cr
        }
    }
}

unsafe fn class_registry(
    class: *const u8,
    prop: u32,
    ty: *mut u32,
    out: *mut u8,
    size: *mut u32,
    flags: u32,
    machine: HANDLE,
    ansi: bool,
) -> u32 {
    if !local_machine(machine) {
        return CR_CALL_NOT_IMPLEMENTED;
    }
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    let Some(guid) = read_guid(class) else {
        return CR_INVALID_POINTER;
    };
    cm_output(ty, out, size, || {
        // CM_CRP numbers are one higher than SPCRP and one lower than the
        // DEVPKEY_DeviceClass property IDs.
        if !matches!(prop, 0x12 | 0x13 | 0x18..=0x1c) {
            return Err(CR_INVALID_PROPERTY);
        }
        let key = class_handle(guid, 0)?;
        read_attribute(&key, (CLASS_REGISTRY, prop + 1), ansi, true)
    })
}

pub unsafe extern "win64" fn CM_Get_Class_Registry_PropertyA(
    class: *const u8,
    prop: u32,
    ty: *mut u32,
    out: *mut u8,
    size: *mut u32,
    flags: u32,
    machine: HANDLE,
) -> u32 {
    class_registry(class, prop, ty, out, size, flags, machine, true)
}

pub unsafe extern "win64" fn CM_Get_Class_Registry_PropertyW(
    class: *const u8,
    prop: u32,
    ty: *mut u32,
    out: *mut u8,
    size: *mut u32,
    flags: u32,
    machine: HANDLE,
) -> u32 {
    class_registry(class, prop, ty, out, size, flags, machine, false)
}

unsafe fn setup_output(
    required: *mut u32,
    capacity: u32,
    read: impl FnOnce(*mut u32) -> u32,
) -> BOOL {
    // Validate all outputs before a successful CM read could have modified
    // the data buffer or the returned type.
    if !required.is_null() && !accessible(required as usize, 4, true) {
        return setup_error(ERROR_INVALID_PARAMETER);
    }
    let mut size = capacity;
    let cr = read(&mut size);
    if matches!(cr, CR_SUCCESS | CR_BUFFER_SMALL) && !required.is_null() {
        required.write_unaligned(size);
    }
    match cr {
        CR_NO_SUCH_VALUE | CR_WRONG_TYPE => setup_error(ERROR_INVALID_DATA),
        CR_INVALID_PROPERTY => setup_error(0xe000_0209), // ERROR_INVALID_REG_PROPERTY
        _ => setup_result(cr),
    }
}

pub unsafe extern "win64" fn SetupDiGetClassRegistryPropertyW(
    class: *const u8,
    prop: u32,
    ty: *mut u32,
    out: *mut u8,
    capacity: u32,
    required: *mut u32,
    machine: LPCWSTR,
    reserved: *mut c_void,
) -> BOOL {
    if !local_setup(machine.cast(), reserved) {
        return FALSE;
    }
    if class.is_null() {
        return setup_error(ERROR_INVALID_PARAMETER);
    }
    setup_output(required, capacity, |size| {
        class_registry(
            class,
            prop.saturating_add(1),
            ty,
            out,
            size,
            0,
            null_mut(),
            false,
        )
    })
}

unsafe fn custom_property<T: Unit>(
    entry: &DevEntry,
    name: *const T,
    ty: *mut u32,
    out: *mut u8,
    size: *mut u32,
    flags: u32,
) -> u32 {
    if flags & !1 != 0 {
        return CR_INVALID_FLAG;
    }
    let Ok(Some(name)) = devices::optional_input(name) else {
        return CR_INVALID_POINTER;
    };
    cm_output(ty, out, size, || {
        let key = open_node(entry, KEY_QUERY_VALUE, 0, OPEN_EXISTING, 0).map_err(|cr| {
            if cr == CR_NO_SUCH_REGISTRY_KEY {
                CR_NO_SUCH_VALUE
            } else {
                cr
            }
        })?;
        let value = OwnedKey(key).query(&name, std::mem::size_of::<T>() == 1)?;
        // No system-wide hardware-ID overrides are installed. A merge of
        // REG_MULTI_SZ data therefore consists of the instance list alone.
        if flags == 1 && value.0 != REG_MULTI_SZ {
            return Err(CR_WRONG_TYPE);
        }
        Ok(value)
    })
}

local_cm!(CM_Get_DevNode_Custom_PropertyA, CM_Get_DevNode_Custom_Property_ExA,
(node: u32, name: LPCSTR, ty: *mut u32, out: *mut u8, size: *mut u32, flags: u32), {
    let Some(entry) = device(node) else { return CR_NO_SUCH_DEVNODE; };
    custom_property(&entry, name, ty, out, size, flags)
});
local_cm!(CM_Get_DevNode_Custom_PropertyW, CM_Get_DevNode_Custom_Property_ExW,
(node: u32, name: LPCWSTR, ty: *mut u32, out: *mut u8, size: *mut u32, flags: u32), {
    let Some(entry) = device(node) else { return CR_NO_SUCH_DEVNODE; };
    custom_property(&entry, name, ty, out, size, flags)
});

unsafe fn setup_custom<T: Unit>(
    set: HANDLE,
    data: *const u8,
    name: *const T,
    flags: u32,
    ty: *mut u32,
    out: *mut u8,
    capacity: u32,
    required: *mut u32,
) -> BOOL {
    let entry = match devices::entry(set, data, false) {
        Ok(entry) => entry,
        Err(error) => return setup_error(error),
    };
    if name.is_null() {
        return setup_error(ERROR_INVALID_PARAMETER);
    }
    setup_output(required, capacity, |size| {
        custom_property(&entry, name, ty, out, size, flags)
    })
}

pub unsafe extern "win64" fn SetupDiGetCustomDevicePropertyA(
    set: HANDLE,
    data: *const u8,
    name: LPCSTR,
    flags: u32,
    ty: *mut u32,
    out: *mut u8,
    capacity: u32,
    required: *mut u32,
) -> BOOL {
    setup_custom(set, data, name, flags, ty, out, capacity, required)
}

pub unsafe extern "win64" fn SetupDiGetCustomDevicePropertyW(
    set: HANDLE,
    data: *const u8,
    name: LPCWSTR,
    flags: u32,
    ty: *mut u32,
    out: *mut u8,
    capacity: u32,
    required: *mut u32,
) -> BOOL {
    setup_custom(set, data, name, flags, ty, out, capacity, required)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegDeleteKeyW, RegDeleteValueW, RegSetValueExW};
    use std::ptr::null;

    #[test]
    fn class_visibility_checks_the_two_dibci_flags_independently() {
        for flags in 0..=3 {
            let with = |marker| class_visible(flags, |name| Ok(name == marker));
            assert_eq!(with("NoUseClass"), Ok(false));
            assert_eq!(with("NoInstallClass"), Ok(flags & 1 == 0));
            assert_eq!(with("NoDisplayClass"), Ok(flags & 2 == 0));
            assert_eq!(with("SilentInstall"), Ok(true));
            assert_eq!(
                class_visible(flags, |_| Err(CR_ACCESS_DENIED)),
                Err(CR_ACCESS_DENIED)
            );
        }
    }

    #[test]
    fn class_metadata_and_devtype_share_the_guest_registry() {
        unsafe {
            let class = GUID_DEVCLASS_DISPLAY.as_ptr();
            let mut unaligned = [0xccu8; 10];
            let key_out = unaligned.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(
                CM_Open_Class_KeyA(class, null(), 1, OPEN_EXISTING, key_out, 0),
                CR_SUCCESS
            );
            let key = OwnedKey(key_out.read_unaligned());
            assert_eq!(
                key.query("Class", true),
                Ok((REG_SZ, b"Display\0".to_vec()))
            );
            assert_eq!((unaligned[0], unaligned[9]), (0xcc, 0xcc));
            let mut buf = [0xccu8; 6];
            let p = buf.as_mut_ptr().add(1);
            let mut ty = 0;
            let mut size = 0;
            assert_eq!(
                CM_Get_Class_Registry_PropertyA(
                    class,
                    0x1a,
                    &mut ty,
                    null_mut(),
                    &mut size,
                    0,
                    null_mut()
                ),
                CR_BUFFER_SMALL
            );
            assert_eq!((size, ty), (4, REG_DWORD));
            assert_eq!(
                CM_Get_Class_Registry_PropertyW(class, 0x1a, &mut ty, p, &mut size, 0, null_mut()),
                CR_SUCCESS
            );
            assert_eq!(buf, [0xcc, 0x23, 0, 0, 0, 0xcc]);
            buf.fill(0xcc);
            ty = u32::MAX;
            assert_eq!(
                SetupDiGetClassRegistryPropertyW(
                    class,
                    0x19,
                    &mut ty,
                    p,
                    4,
                    std::ptr::dangling_mut(),
                    null(),
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!((buf, ty), ([0xcc; 6], u32::MAX));
            assert_eq!(
                SetupDiGetClassRegistryPropertyW(
                    class,
                    0x19,
                    &mut ty,
                    p,
                    3,
                    &mut size,
                    null(),
                    null_mut()
                ),
                FALSE
            );
            assert_eq!(
                (crate::teb::last_error(), size),
                (ERROR_INSUFFICIENT_BUFFER, 4)
            );
            assert_eq!(
                SetupDiGetClassRegistryPropertyW(
                    class,
                    0x19,
                    &mut ty,
                    p,
                    4,
                    &mut size,
                    null(),
                    null_mut()
                ),
                TRUE
            );
            assert_eq!(p.cast::<u32>().read_unaligned(), 0x23);
            let mut prop = [0u8; 20];
            prop[..16].copy_from_slice(&CLASS_REGISTRY);
            prop[16] = 27;
            assert_eq!(
                CM_Get_Class_PropertyW(class, prop.as_ptr(), &mut ty, p, &mut size, 0),
                CR_SUCCESS
            );
            assert_eq!((size, ty), (4, DEVPROP_TYPE_UINT32));
            assert_eq!(
                CM_Get_Class_Registry_PropertyW(class, 0, &mut ty, p, &mut size, 0, null_mut()),
                CR_INVALID_PROPERTY
            );
            assert_eq!(
                CM_Open_Class_KeyW(class, null(), 1, OPEN_EXISTING, key_out, 2),
                CR_INVALID_FLAG
            );
            assert_eq!(
                CM_Open_Class_KeyW(class, null(), 1, 99, key_out, 0),
                CR_INVALID_DATA
            );
            assert_eq!(
                CM_Open_Class_KeyW([0x99; 16].as_ptr(), null(), 1, OPEN_EXISTING, key_out, 0),
                CR_NO_SUCH_REGISTRY_KEY
            );
            let hid = SetupDiOpenClassRegKeyExW(GUID_HIDCLASS.as_ptr(), 1, 1, null(), null_mut());
            assert_ne!(hid, INVALID_HANDLE_VALUE);
            assert_eq!(
                OwnedKey(hid).query("Class", true),
                Ok((REG_SZ, b"HIDClass\0".to_vec()))
            );
            assert_eq!(
                SetupDiOpenClassRegKeyExA(class, 1, 0, null(), null_mut()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                crate::lookup("cfgmgr32.dll", "CM_Open_Class_Key_ExA"),
                Some(CM_Open_Class_Key_ExA as *const ())
            );
        }
    }

    // The test writes only a unique, transient value in the process-local
    // registry. Delete a Device Parameters key only when the test created it.
    struct ParameterKey {
        handle: HANDLE,
        path: Vec<u16>,
        created: bool,
        name: Vec<u16>,
    }

    impl Drop for ParameterKey {
        fn drop(&mut self) {
            unsafe {
                if !self.handle.is_null() {
                    RegDeleteValueW(self.handle, self.name.as_ptr());
                    RegCloseKey(self.handle);
                }
                if self.created {
                    RegDeleteKeyW(HKLM, self.path.as_ptr());
                }
            }
        }
    }

    #[test]
    fn devnode_custom_property_round_trips_through_device_parameters() {
        unsafe {
            let set = SetupDiGetClassDevsA(GUID_DEVCLASS_DISPLAY.as_ptr(), null(), null_mut(), 2);
            let mut data = [0u8; 32];
            data[0] = 32;
            let p = data.as_mut_ptr();
            assert_eq!(SetupDiEnumDeviceInfo(set, 0, p), TRUE);
            let mut driver = null_mut();
            assert_eq!(
                CM_Open_DevNode_Key(
                    DISPLAY_DEVINST,
                    1,
                    0,
                    OPEN_EXISTING,
                    &mut driver,
                    CM_REGISTRY_SOFTWARE
                ),
                CR_SUCCESS
            );
            assert_eq!(RegCloseKey(driver), 0);
            assert_eq!(
                CM_Open_DevNode_Key(DISPLAY_DEVINST, 1, 0, OPEN_EXISTING, &mut driver, 0x300),
                CR_INVALID_FLAG
            );
            assert_eq!(
                SetupDiOpenDevRegKey(set, p, 42, 0, DIREG_DRV, 1),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_FLAGS);
            let existing = SetupDiOpenDevRegKey(set, p, 1, 0, 1, 1);
            let created = existing == INVALID_HANDLE_VALUE;
            if created {
                assert_eq!(crate::teb::last_error(), ERROR_KEY_DOES_NOT_EXIST);
            } else {
                assert_eq!(RegCloseKey(existing), 0);
            }
            let key = SetupDiCreateDevRegKeyW(set, p, 1, 0, 1, null_mut(), null());
            assert_ne!(key, INVALID_HANDLE_VALUE);
            let name = format!("SetupApiTest{:x}", devices::new_cookie());
            let name_a = format!("{name}\0");
            let mut key = ParameterKey {
                handle: key,
                name: to_wide_z(&name),
                path: to_wide_z(&format!(
                    r"{ENUM}\{}\Device Parameters",
                    primary_display_adapter().instance_id
                )),
                created,
            };
            let bytes = wide_bytes("one\0two\0\0");
            assert_eq!(
                RegSetValueExW(
                    key.handle,
                    key.name.as_ptr(),
                    0,
                    REG_MULTI_SZ,
                    bytes.as_ptr(),
                    bytes.len() as u32
                ),
                0
            );
            let mut ty = 0;
            let mut size = 0;
            let mut buf = [0xccu8; 20];
            let out = buf.as_mut_ptr().add(1);
            assert_eq!(
                SetupDiGetCustomDevicePropertyA(
                    set,
                    p,
                    name_a.as_ptr(),
                    1,
                    &mut ty,
                    null_mut(),
                    0,
                    &mut size
                ),
                FALSE
            );
            assert_eq!(
                (crate::teb::last_error(), size, ty),
                (ERROR_INSUFFICIENT_BUFFER, 9, REG_MULTI_SZ)
            );
            assert_eq!(
                SetupDiGetCustomDevicePropertyA(
                    set,
                    p,
                    name_a.as_ptr(),
                    1,
                    &mut ty,
                    out,
                    size,
                    null_mut()
                ),
                TRUE
            );
            assert_eq!(&buf[1..10], b"one\0two\0\0");
            size = 18;
            assert_eq!(
                CM_Get_DevNode_Custom_Property_ExW(
                    DISPLAY_DEVINST,
                    key.name.as_ptr(),
                    &mut ty,
                    out,
                    &mut size,
                    0,
                    null_mut()
                ),
                CR_SUCCESS
            );
            assert_eq!(&buf[1..19], bytes.as_slice());
            assert_eq!((buf[0], buf[19]), (0xcc, 0xcc));
            assert_eq!(
                CM_Get_DevNode_Custom_PropertyA(
                    DISPLAY_DEVINST,
                    name_a.as_ptr(),
                    &mut ty,
                    out,
                    &mut size,
                    2
                ),
                CR_INVALID_FLAG
            );
            assert_eq!(
                CM_Delete_DevNode_Key(DISPLAY_DEVINST, 0, CM_REGISTRY_SOFTWARE),
                CR_ACCESS_DENIED
            );
            assert_eq!(SetupDiDeleteDevRegKey(set, p, 1, 0, 4), FALSE);
            assert_eq!(crate::teb::last_error(), 5);
            assert_eq!(SetupDiDeleteDevRegKey(set, p, 2, u32::MAX, 1), FALSE);
            if created {
                assert_eq!(RegCloseKey(key.handle), 0);
                key.handle = null_mut();
                assert_eq!(SetupDiDeleteDevRegKey(set, p, 1, 0, 1), TRUE);
                assert_eq!(
                    SetupDiOpenDevRegKey(set, p, 1, 0, 1, 1),
                    INVALID_HANDLE_VALUE
                );
                assert_eq!(crate::teb::last_error(), ERROR_KEY_DOES_NOT_EXIST);
                assert_eq!(
                    CM_Open_DevNode_Key(DISPLAY_DEVINST, 1, 0, OPEN_ALWAYS, &mut driver, 0),
                    CR_SUCCESS
                );
                assert_eq!(RegCloseKey(driver), 0);
                assert_eq!(
                    CM_Delete_DevNode_Key_Ex(DISPLAY_DEVINST, 0, 0, null_mut()),
                    CR_SUCCESS
                );
                key.created = false;
            }
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }

    #[test]
    fn interface_key_checks_identity_before_opening_guest_storage() {
        unsafe {
            let class = GUID_DEVINTERFACE_DISPLAY_ADAPTER.as_ptr();
            let set = SetupDiGetClassDevsW(class, null(), null_mut(), DIGCF_DEVICEINTERFACE);
            let mut data = [0u8; 32];
            data[0] = 32;
            let p = data.as_mut_ptr();
            assert_eq!(SetupDiEnumDeviceInterfaces(set, null(), class, 0, p), TRUE);
            assert_eq!(
                SetupDiCreateDeviceInterfaceRegKeyA(set, p, 0, 1, std::ptr::dangling_mut(), null()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            let entry = devices::entry(set, p, true).unwrap();
            let path = entry.interface_path().unwrap();
            let previous = SetupDiOpenDeviceInterfaceRegKey(set, p, 0, 1);
            let created = previous == INVALID_HANDLE_VALUE;
            if created {
                assert_eq!(crate::teb::last_error(), 2);
            } else {
                assert_eq!(RegCloseKey(previous), 0);
            }
            let mut device = [0u8; 32];
            device[0] = 32;
            let d = device.as_mut_ptr();
            assert_eq!(SetupDiEnumDeviceInfo(set, 0, d), TRUE);
            let previous_token = data;
            assert_eq!(SetupDiDeleteDeviceInterfaceData(set, p), TRUE);
            assert_eq!(
                SetupDiCreateDeviceInterfaceW(set, d, class, null(), 1, null_mut()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_FLAGS);
            assert_eq!(
                SetupDiCreateDeviceInterfaceA(set, d, GUID_DEVINTERFACE_HID.as_ptr(), null(), 0, p),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), 50);
            assert_eq!(
                SetupDiCreateDeviceInterfaceA(set, d, class, b"other\0".as_ptr(), 0, p),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), 50);
            assert_eq!(data, previous_token);
            assert_eq!(SetupDiEnumDeviceInterfaces(set, d, class, 0, p), FALSE);
            let mut invalid = [0u8; 32];
            assert_eq!(
                SetupDiCreateDeviceInterfaceW(set, d, class, null(), 0, invalid.as_mut_ptr()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_USER_BUFFER);
            assert_eq!(SetupDiEnumDeviceInterfaces(set, d, class, 0, p), TRUE);
            assert_ne!(previous_token, data);
            assert_eq!(data[20], SPINT_ACTIVE as u8);
            let first = data;
            assert_eq!(
                SetupDiCreateDeviceInterfaceA(set, d, class, b"\0".as_ptr(), 0, p),
                TRUE
            );
            assert_eq!(data, first);
            assert_eq!(SetupDiEnumDeviceInterfaces(set, d, class, 1, p), FALSE);
            let registered = SetupDiOpenDeviceInterfaceRegKey(set, p, 0, 1);
            assert_ne!(registered, INVALID_HANDLE_VALUE);
            assert_eq!(RegCloseKey(registered), 0);
            let key =
                SetupDiCreateDeviceInterfaceRegKeyW(set, p, 0, KEY_READ_WRITE, null_mut(), null());
            assert_ne!(key, INVALID_HANDLE_VALUE);
            let name = to_wide_z(&format!("SetupApiTest{:x}", devices::new_cookie()));
            let sub = class_path(Some(GUID_DEVINTERFACE_DISPLAY_ADAPTER), true);
            let mut key = ParameterKey {
                handle: key,
                name,
                path: to_wide_z(&format!(r"{sub}\##?#{}\#\Device Parameters", &path[4..])),
                created,
            };
            let value = 0x12345678u32.to_le_bytes();
            assert_eq!(
                RegSetValueExW(
                    key.handle,
                    key.name.as_ptr(),
                    0,
                    REG_DWORD,
                    value.as_ptr(),
                    4
                ),
                0
            );
            let mut key2 = null_mut();
            assert_eq!(
                CM_Open_Device_Interface_KeyW(
                    to_wide_z(path).as_ptr(),
                    1,
                    OPEN_EXISTING,
                    &mut key2,
                    0
                ),
                CR_SUCCESS
            );
            assert_eq!(
                OwnedKey(key2).query(&crate::strings::from_wide(key.name.as_ptr()), false),
                Ok((REG_DWORD, value.to_vec()))
            );
            assert_eq!(
                CM_Open_Device_Interface_KeyA(b"invalid\0".as_ptr(), 1, OPEN_ALWAYS, &mut key2, 0),
                CR_INVALID_DATA
            );
            assert_eq!(SetupDiDeleteDeviceInterfaceRegKey(set, p, 1), FALSE);
            if created {
                assert_eq!(RegCloseKey(key.handle), 0);
                key.handle = null_mut();
                let path = to_wide_z(path);
                assert_eq!(
                    CM_Delete_Device_Interface_KeyW(path.as_ptr(), 0),
                    CR_SUCCESS
                );
                assert_eq!(
                    SetupDiOpenDeviceInterfaceRegKey(set, p, 0, 1),
                    INVALID_HANDLE_VALUE
                );
                assert_eq!(
                    CM_Open_Device_Interface_KeyW(path.as_ptr(), 1, OPEN_ALWAYS, &mut key2, 0),
                    CR_SUCCESS
                );
                assert_eq!(RegCloseKey(key2), 0);
                assert_eq!(SetupDiDeleteDeviceInterfaceRegKey(set, p, 0), TRUE);
                key.created = false;
                assert_eq!(SetupDiEnumDeviceInterfaces(set, null(), class, 0, p), TRUE);
            }
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }
}
