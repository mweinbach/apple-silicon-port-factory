//! Configuration Manager PnP error mapping, object property writes, and local
//! service readiness/install-flag queries.
//!
//! ABI and constants verified against:
//! - MinGW-w64 `lib32/cfgmgr32.def` (`CM_MapCrToSpErr@8`, `DevSetObjectProperties@16`,
//!   `CMP_GetServerSideDeviceInstallFlags@12`, `CMP_WaitServicesAvailable@4`)
//! - Windows SDK `SetupAPI.h` (`ERROR_*` SetupAPI error codes), `cfgmgr32.h`,
//!   and `devquery.h` / `devpropdef.h` (`DEV_OBJECT_TYPE`, `DEVPROPERTY`)
//! - ReactOS `dll/win32/setupapi/cfgmgr.c`, `sdk/include/psdk/cfgmgr32.h`,
//!   and `sdk/include/reactos/idl/pnp.idl` (LGPL-2.1-or-later)
//! - Microsoft `[MS-PNPR]` 3.1.4.37 (`PNP_GetServerSideDeviceInstallFlags`)

use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::misc::setupapi::cfgmgr;
use crate::strings::to_wide_z;
use crate::types::*;
use std::ptr::null_mut;

const CR_SUCCESS: u32 = 0x00;
const CR_OUT_OF_MEMORY: u32 = 0x02;
const CR_INVALID_POINTER: u32 = 0x03;
const CR_INVALID_FLAG: u32 = 0x04;
const CR_INVALID_DEVNODE: u32 = 0x05;
const CR_NO_SUCH_DEVNODE: u32 = 0x0d;
const CR_ALREADY_SUCH_DEVNODE: u32 = 0x10;
const CR_BUFFER_SMALL: u32 = 0x1a;
const CR_NO_REGISTRY_HANDLE: u32 = 0x1c;
const CR_REGISTRY_ERROR: u32 = 0x1d;
const CR_INVALID_DEVICE_ID: u32 = 0x1e;
const CR_INVALID_DATA: u32 = 0x1f;
const CR_NO_SUCH_VALUE: u32 = 0x25;
const CR_NOT_DISABLEABLE: u32 = 0x28;
const CR_NO_SUCH_REGISTRY_KEY: u32 = 0x2e;
const CR_INVALID_MACHINENAME: u32 = 0x2f;
const CR_REMOTE_COMM_FAILURE: u32 = 0x30;
const CR_MACHINE_UNAVAILABLE: u32 = 0x31;
const CR_NO_CM_SERVICES: u32 = 0x32;
const CR_ACCESS_DENIED: u32 = 0x33;
const CR_CALL_NOT_IMPLEMENTED: u32 = 0x34;
const CR_INVALID_PROPERTY: u32 = 0x35;
const CR_DEVICE_INTERFACE_ACTIVE: u32 = 0x36;
const CR_NO_SUCH_DEVICE_INTERFACE: u32 = 0x37;
const CR_INVALID_REFERENCE_STRING: u32 = 0x38;

const ERROR_KEY_DOES_NOT_EXIST: u32 = 0xe000_0204;
const ERROR_INVALID_DEVINST_NAME: u32 = 0xe000_0205;
const ERROR_DEVINST_ALREADY_EXISTS: u32 = 0xe000_0207;
const ERROR_INVALID_REG_PROPERTY: u32 = 0xe000_0209;
const ERROR_NO_SUCH_DEVINST: u32 = 0xe000_020b;
const ERROR_DEVICE_INTERFACE_ACTIVE: u32 = 0xe000_021b;
const ERROR_INVALID_REFERENCE_STRING: u32 = 0xe000_021f;
const ERROR_INVALID_MACHINENAME: u32 = 0xe000_0220;
const ERROR_REMOTE_COMM_FAILURE: u32 = 0xe000_0221;
const ERROR_MACHINE_UNAVAILABLE: u32 = 0xe000_0222;
const ERROR_NO_CONFIGMGR_SERVICES: u32 = 0xe000_0223;
const ERROR_NO_SUCH_DEVICE_INTERFACE: u32 = 0xe000_0225;
const ERROR_NOT_DISABLEABLE: u32 = 0xe000_0231;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_QUERY_VALUE: u32 = 0x0001;
const REG_DWORD: u32 = 4;

/// Map a Configuration Manager `CONFIGRET` code to its SetupAPI / Win32 error
/// code, returning `default_err` when no specific mapping exists.
pub extern "win64" fn CM_MapCrToSpErr(cr: u32, default_err: u32) -> u32 {
    match cr {
        CR_SUCCESS => err::ERROR_SUCCESS,
        CR_OUT_OF_MEMORY => err::ERROR_NOT_ENOUGH_MEMORY,
        CR_INVALID_POINTER => 1784, // ERROR_INVALID_USER_BUFFER
        CR_INVALID_FLAG => 1004,    // ERROR_INVALID_FLAGS
        CR_INVALID_DEVNODE | CR_NO_SUCH_DEVNODE => ERROR_NO_SUCH_DEVINST,
        CR_ALREADY_SUCH_DEVNODE => ERROR_DEVINST_ALREADY_EXISTS,
        CR_BUFFER_SMALL => err::ERROR_INSUFFICIENT_BUFFER,
        CR_NO_REGISTRY_HANDLE => err::ERROR_INVALID_HANDLE,
        CR_REGISTRY_ERROR => 1015, // ERROR_REGISTRY_CORRUPT
        CR_INVALID_DEVICE_ID => ERROR_INVALID_DEVINST_NAME,
        CR_INVALID_DATA => err::ERROR_INVALID_DATA,
        CR_NO_SUCH_VALUE => err::ERROR_NOT_FOUND,
        CR_NOT_DISABLEABLE => ERROR_NOT_DISABLEABLE,
        CR_NO_SUCH_REGISTRY_KEY => ERROR_KEY_DOES_NOT_EXIST,
        CR_INVALID_MACHINENAME => ERROR_INVALID_MACHINENAME,
        CR_REMOTE_COMM_FAILURE => ERROR_REMOTE_COMM_FAILURE,
        CR_MACHINE_UNAVAILABLE => ERROR_MACHINE_UNAVAILABLE,
        CR_NO_CM_SERVICES => ERROR_NO_CONFIGMGR_SERVICES,
        CR_ACCESS_DENIED => err::ERROR_ACCESS_DENIED,
        CR_CALL_NOT_IMPLEMENTED => 120, // ERROR_CALL_NOT_IMPLEMENTED
        CR_INVALID_PROPERTY => ERROR_INVALID_REG_PROPERTY,
        CR_DEVICE_INTERFACE_ACTIVE => ERROR_DEVICE_INTERFACE_ACTIVE,
        CR_NO_SUCH_DEVICE_INTERFACE => ERROR_NO_SUCH_DEVICE_INTERFACE,
        CR_INVALID_REFERENCE_STRING => ERROR_INVALID_REFERENCE_STRING,
        _ => default_err,
    }
}

/// Write `DEVPROPERTY` values to a local guest device, interface, or class object.
pub unsafe extern "win64" fn DevSetObjectProperties(
    object_type: u32,
    object_id: LPCWSTR,
    property_count: u32,
    properties: *const u8,
) -> HRESULT {
    cfgmgr::query::dev_set_object_properties(object_type, object_id, property_count, properties)
}

/// Query server-side device install policy flags from the local guest registry
/// (`HKLM\SYSTEM\CurrentControlSet\Control\DeviceInstall\Settings`).
pub unsafe extern "win64" fn CMP_GetServerSideDeviceInstallFlags(
    flags_out: *mut u32,
    flags: u32,
    machine: HANDLE,
) -> u32 {
    if !cfgmgr::accessible(flags_out as usize, 4, true) {
        return CR_INVALID_POINTER;
    }
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    if !cfgmgr::local_machine(machine) {
        return CR_CALL_NOT_IMPLEMENTED;
    }
    let subkey = to_wide_z(r"SYSTEM\CurrentControlSet\Control\DeviceInstall\Settings");
    let mut key: HANDLE = null_mut();
    let mut value = 0u32;
    if RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey.as_ptr(),
        0,
        KEY_QUERY_VALUE,
        &mut key,
    ) == 0
    {
        let name = to_wide_z("ServerSideDeviceInstallFlags");
        let mut ty = 0u32;
        let mut raw = [0u8; 4];
        let mut len = 4u32;
        if RegQueryValueExW(
            key,
            name.as_ptr(),
            null_mut(),
            &mut ty,
            raw.as_mut_ptr(),
            &mut len,
        ) == 0
            && ty == REG_DWORD
            && len == 4
        {
            value = u32::from_le_bytes(raw);
        }
        RegCloseKey(key);
    }
    flags_out.write_unaligned(value);
    CR_SUCCESS
}

/// Verify that the local guest Configuration Manager service is ready for `machine`.
pub unsafe extern "win64" fn CMP_WaitServicesAvailable(machine: HANDLE) -> u32 {
    // The service is synchronous in the guest. Resolve the root through
    // the same machine connection used by subsequent device queries.
    let mut root = 0;
    cfgmgr::CM_Locate_DevNode_ExW(&mut root, std::ptr::null(), 0, machine)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteValueW, RegSetValueExW};
    use crate::misc::setupapi::{
        CM_Connect_MachineW, CM_Disconnect_Machine, CM_Get_Device_IDW, DevFreeObjectProperties,
        DevGetObjectProperties, SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoW,
        SetupDiDestroyDeviceInfoList, SetupDiRegisterDeviceInfo, SetupDiRemoveDevice,
    };
    use std::ptr::null;

    #[test]
    fn map_cr_to_sp_err_covers_setupapi_and_default_codes() {
        assert_eq!(CM_MapCrToSpErr(CR_SUCCESS, 99), 0);
        assert_eq!(CM_MapCrToSpErr(CR_NO_SUCH_DEVNODE, 99), ERROR_NO_SUCH_DEVINST);
        assert_eq!(CM_MapCrToSpErr(CR_INVALID_DEVNODE, 99), ERROR_NO_SUCH_DEVINST);
        assert_eq!(CM_MapCrToSpErr(CR_ALREADY_SUCH_DEVNODE, 99), ERROR_DEVINST_ALREADY_EXISTS);
        assert_eq!(CM_MapCrToSpErr(CR_INVALID_DEVICE_ID, 99), ERROR_INVALID_DEVINST_NAME);
        assert_eq!(CM_MapCrToSpErr(CR_NO_SUCH_REGISTRY_KEY, 99), ERROR_KEY_DOES_NOT_EXIST);
        assert_eq!(CM_MapCrToSpErr(CR_INVALID_PROPERTY, 99), ERROR_INVALID_REG_PROPERTY);
        assert_eq!(CM_MapCrToSpErr(CR_DEVICE_INTERFACE_ACTIVE, 99), ERROR_DEVICE_INTERFACE_ACTIVE);
        assert_eq!(
            CM_MapCrToSpErr(CR_NO_SUCH_DEVICE_INTERFACE, 99),
            ERROR_NO_SUCH_DEVICE_INTERFACE
        );
        assert_eq!(CM_MapCrToSpErr(CR_INVALID_REFERENCE_STRING, 99), ERROR_INVALID_REFERENCE_STRING);
        assert_eq!(CM_MapCrToSpErr(CR_MACHINE_UNAVAILABLE, 99), ERROR_MACHINE_UNAVAILABLE);
        assert_eq!(CM_MapCrToSpErr(CR_NO_CM_SERVICES, 99), ERROR_NO_CONFIGMGR_SERVICES);
        assert_eq!(CM_MapCrToSpErr(CR_NOT_DISABLEABLE, 99), ERROR_NOT_DISABLEABLE);
        assert_eq!(CM_MapCrToSpErr(CR_ACCESS_DENIED, 99), err::ERROR_ACCESS_DENIED);
        assert_eq!(CM_MapCrToSpErr(0xFFFF, 0x1234), 0x1234);
    }

    #[test]
    fn cmp_wait_services_and_install_flags_validate_handles_and_read_guest_policy() {
        unsafe {
            assert_eq!(CMP_WaitServicesAvailable(null_mut()), CR_SUCCESS);
            let mut machine: HANDLE = null_mut();
            assert_eq!(CM_Connect_MachineW(null(), &mut machine), CR_SUCCESS);
            assert_eq!(CMP_WaitServicesAvailable(machine), CR_SUCCESS);
            assert_eq!(CMP_WaitServicesAvailable(0xDEADusize as HANDLE), CR_CALL_NOT_IMPLEMENTED);

            // Unaligned output buffer + default zero when policy value is absent.
            let mut raw = [0xAAu8; 6];
            let out = raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(CMP_GetServerSideDeviceInstallFlags(null_mut(), 0, null_mut()), CR_INVALID_POINTER);
            assert_eq!(CMP_GetServerSideDeviceInstallFlags(out, 1, null_mut()), CR_INVALID_FLAG);
            assert_eq!(
                CMP_GetServerSideDeviceInstallFlags(out, 0, 0xDEADusize as HANDLE),
                CR_CALL_NOT_IMPLEMENTED
            );

            let subkey = to_wide_z(r"SYSTEM\CurrentControlSet\Control\DeviceInstall\Settings");
            let val_name = to_wide_z("ServerSideDeviceInstallFlags");
            let mut key: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    subkey.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0xF003F,
                    null_mut(),
                    &mut key,
                    null_mut()
                ),
                0
            );
            let expected: u32 = 0x0000_0005;
            assert_eq!(
                RegSetValueExW(
                    key,
                    val_name.as_ptr(),
                    0,
                    REG_DWORD,
                    expected.to_le_bytes().as_ptr(),
                    4
                ),
                0
            );
            assert_eq!(CMP_GetServerSideDeviceInstallFlags(out, 0, machine), CR_SUCCESS);
            assert_eq!(out.read_unaligned(), expected);
            assert_eq!((raw[0], raw[5]), (0xAA, 0xAA));

            RegDeleteValueW(key, val_name.as_ptr());
            RegCloseKey(key);
            assert_eq!(CMP_GetServerSideDeviceInstallFlags(out, 0, null_mut()), CR_SUCCESS);
            assert_eq!(out.read_unaligned(), 0);

            assert_eq!(CM_Disconnect_Machine(machine), CR_SUCCESS);
            assert_eq!(CMP_WaitServicesAvailable(machine), CR_CALL_NOT_IMPLEMENTED);
        }
    }

    #[test]
    fn dev_set_object_properties_roundtrips_and_deletes_on_guest_devnode() {
        unsafe {
            let class = crate::com::guid("88776655-4433-2211-1020-304050607080").to_bytes();
            let set = SetupDiCreateDeviceInfoList(class.as_ptr(), null_mut());
            assert_ne!(set, INVALID_HANDLE_VALUE);
            let mut dd = [0u8; 32];
            dd[0] = 32;
            let name = to_wide_z("DEVSETPROP");
            assert_eq!(
                SetupDiCreateDeviceInfoW(set, name.as_ptr(), class.as_ptr(), null(), null_mut(), 1, dd.as_mut_ptr()),
                TRUE
            );
            assert_eq!(SetupDiRegisterDeviceInfo(set, dd.as_mut_ptr(), 0, 0, null_mut(), null_mut()), TRUE);
            let dev_inst = dd.as_ptr().add(20).cast::<u32>().read_unaligned();
            let mut id_w = [0u16; 256];
            assert_eq!(CM_Get_Device_IDW(dev_inst, id_w.as_mut_ptr(), 256, 0), CR_SUCCESS);

            // Build an unaligned DEVPROPERTY (48 bytes) for a custom UINT32 property.
            let custom_fmtid = crate::com::guid("a1b2c3d4-e5f6-4789-abcd-ef0123456789").to_bytes();
            let val: u32 = 0xCAFE_BABE;
            let mut prop_raw = [0xCCu8; 52];
            let p = prop_raw.as_mut_ptr().add(1);
            p.copy_from_nonoverlapping(custom_fmtid.as_ptr(), 16);
            p.add(16).cast::<u32>().write_unaligned(7); // pid
            p.add(20).cast::<u32>().write_unaligned(0); // DEVPROP_STORE_SYSTEM
            p.add(24).cast::<usize>().write_unaligned(0); // locale
            p.add(32).cast::<u32>().write_unaligned(7); // DEVPROP_TYPE_UINT32
            p.add(36).cast::<u32>().write_unaligned(4); // size
            p.add(40).cast::<usize>().write_unaligned(&val as *const u32 as usize);

            // Set custom property on DEV_OBJECT_TYPE = 3 (DevObjectTypeDevice).
            assert_eq!(DevSetObjectProperties(3, id_w.as_ptr(), 1, p), S_OK);

            // Read back through DevGetObjectProperties.
            let mut count = 0u32;
            let mut out_props: *const u8 = null();
            assert_eq!(
                DevGetObjectProperties(3, id_w.as_ptr(), 0, 1, p, &mut count, &mut out_props),
                S_OK
            );
            assert_eq!(count, 1);
            assert!(!out_props.is_null());
            assert_eq!(out_props.add(32).cast::<u32>().read_unaligned(), 7);
            assert_eq!(out_props.add(36).cast::<u32>().read_unaligned(), 4);
            let data_ptr = out_props.add(40).cast::<usize>().read_unaligned() as *const u32;
            assert_eq!(data_ptr.read_unaligned(), val);
            DevFreeObjectProperties(count, out_props);

            // Delete with DEVPROP_TYPE_EMPTY (0), size=0, buffer=NULL.
            p.add(32).cast::<u32>().write_unaligned(0);
            p.add(36).cast::<u32>().write_unaligned(0);
            p.add(40).cast::<usize>().write_unaligned(0);
            assert_eq!(DevSetObjectProperties(3, id_w.as_ptr(), 1, p), S_OK);

            // Negative checks: invalid object type, missing device, user store rejected.
            assert_eq!(DevSetObjectProperties(0, id_w.as_ptr(), 0, null()), E_INVALIDARG);
            let missing = to_wide_z(r"ROOT\NO_SUCH_DEV\0000");
            assert_eq!(DevSetObjectProperties(3, missing.as_ptr(), 0, null()), 0x8007_0002u32 as i32);
            p.add(20).cast::<u32>().write_unaligned(1); // DEVPROP_STORE_USER
            assert_eq!(DevSetObjectProperties(3, id_w.as_ptr(), 1, p), E_NOTIMPL);

            assert_eq!(SetupDiRemoveDevice(set, dd.as_ptr()), TRUE);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }
}
