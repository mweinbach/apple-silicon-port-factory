//! setupapi.dll: device enumeration for HID game controllers and the primary
//! PCI display adapter.
//!
//! `SetupDiGetClassDevsW`/`A` snapshots:
//! - HID devices from `misc::hid` for `GUID_DEVINTERFACE_HID` (with
//!   `DIGCF_DEVICEINTERFACE`), the `HIDClass` setup class, or `DIGCF_ALLCLASSES`
//!   when the optional `Enumerator` filter is `NULL` or `"HID"`.
//! - The host PCI display adapter (matching `dxgi::adapter` and the seeded
//!   `HKLM\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-...}\0000` driver
//!   registry key in `advapi32`) for `GUID_DEVCLASS_DISPLAY`,
//!   `GUID_DEVINTERFACE_DISPLAY_ADAPTER`, or `DIGCF_ALLCLASSES` when the
//!   optional `Enumerator` filter is `NULL` or `"PCI"`.
//!
//! Device `i` of a single-class set exposes exactly one interface at index `i`,
//! as on Windows for single-collection HID devices; callers such as pad
//! libraries rely on interface and device indices lining up.

pub use crate::audio::mmdevapi::{dualsense_usb_container_id, format_guid};
use crate::misc::hid::{self, Device, GUID_DEVINTERFACE_HID};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_INVALID_DATA: u32 = 13;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_USER_BUFFER: u32 = 1784;
const ERROR_INVALID_FLAGS: u32 = 1004;
const ERROR_NOT_FOUND: u32 = 1168;
const ERROR_NO_SUCH_DEVICE_INTERFACE: u32 = 0xE000_0225;

const DIGCF_ALLCLASSES: u32 = 0x4;
const DIGCF_DEVICEINTERFACE: u32 = 0x10;
const DIODI_NO_ADD: u32 = 0x1;
const DIREG_DRV: u32 = 2;
const SPINT_ACTIVE: u32 = 1;
const SPINT_REMOVED: u32 = 4;
const REG_SZ: u32 = 1;
const REG_MULTI_SZ: u32 = 7;
const SPDRP_BASE_CONTAINERID: u32 = 0x24;
const DEVPROP_TYPE_GUID: u32 = 13;
const DEVPROP_TYPE_BOOLEAN: u32 = 17;
const DEVPROP_TYPE_STRING: u32 = 18;

/// HIDClass setup class {745A17A0-74D3-11D0-B6FE-00A0C90F57DA}.
const GUID_HIDCLASS: [u8; 16] = [0xA0, 0x17, 0x5A, 0x74, 0xD3, 0x74, 0xD0, 0x11, 0xB6, 0xFE, 0x00, 0xA0, 0xC9, 0x0F, 0x57, 0xDA];

/// Display adapter setup class {4D36E968-E325-11CE-BFC1-08002BE10318}.
const GUID_DEVCLASS_DISPLAY: [u8; 16] =
    [0x68, 0xE9, 0x36, 0x4D, 0x25, 0xE3, 0xCE, 0x11, 0xBF, 0xC1, 0x08, 0x00, 0x2B, 0xE1, 0x03, 0x18];

/// Display adapter device interface {5B45201D-F2F2-4F3B-85BB-30FF1F953599}.
const GUID_DEVINTERFACE_DISPLAY_ADAPTER: [u8; 16] =
    [0x1D, 0x20, 0x45, 0x5B, 0xF2, 0xF2, 0x3B, 0x4F, 0x85, 0xBB, 0x30, 0xFF, 0x1F, 0x95, 0x35, 0x99];

/// Standard Windows internal chassis container ID `{00000000-0000-0000-ffff-ffffffffffff}`.
const INTERNAL_CONTAINER_GUID: GUID = GUID::new(0, 0, 0, [0xFF; 8]);
const DISPLAY_CLASS_GUID_STR: &str = "{4d36e968-e325-11ce-bfc1-08002be10318}";
const DISPLAY_DRIVER_KEY_STR: &str = "{4d36e968-e325-11ce-bfc1-08002be10318}\\0000";
const DISPLAY_DRIVER_REG_SUBKEY: &str =
    "SYSTEM\\CurrentControlSet\\Control\\Class\\{4d36e968-e325-11ce-bfc1-08002be10318}\\0000";
const DISPLAY_DEVINST: u32 = 0x4450_0001;

/// Host PCI display adapter identity shared across `setupapi`, `user32::monitor`,
/// `dxgi::adapter`, and `advapi32` display class registry seeding.
#[derive(Clone, Debug)]
pub(crate) struct DisplayAdapterInfo {
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub subsys_id: u32,
    pub pci_id: String,
    pub instance_id: String,
    pub interface_path: String,
}

pub(crate) fn primary_display_adapter() -> DisplayAdapterInfo {
    let (name, device_id) = match crate::d3d12::mtl::device() {
        Some(d) => (d.name.clone(), d.pci_device_id()),
        None => ("Apple Silicon GPU".to_string(), 0xc140),
    };
    let vendor_id = crate::dxgi::adapter::reported_vendor_id();
    let subsys_id = crate::dxgi::adapter::SUBSYS_APPLE;
    let revision = crate::dxgi::adapter::REVISION_APPLE;
    let pci_id = format!(
        "PCI\\VEN_{vendor_id:04X}&DEV_{device_id:04X}&SUBSYS_{subsys_id:08X}&REV_{revision:02X}"
    );
    let instance_id = format!("{pci_id}\\3&11583659&0&00");
    let interface_path = format!(
        "\\\\?\\pci#ven_{vendor_id:04x}&dev_{device_id:04x}&subsys_{subsys_id:08x}&rev_{revision:02x}#3&11583659&0&00#{{5b45201d-f2f2-4f3b-85bb-30ff1f953599}}"
    );
    DisplayAdapterInfo {
        name,
        vendor_id,
        device_id,
        subsys_id,
        pci_id,
        instance_id,
        interface_path,
    }
}

/// DEVPKEY_Device_ContainerId {8C7ED206-3F8A-4827-B3AB-AE9E1FAEFC6C}, 2.
const DEVPKEY_DEVICE_CONTAINERID_FMTID: [u8; 16] =
    [0x06, 0xD2, 0x7E, 0x8C, 0x8A, 0x3F, 0x27, 0x48, 0xB3, 0xAB, 0xAE, 0x9E, 0x1F, 0xAE, 0xFC, 0x6C];
const DEVPKEY_DEVICE_CONTAINERID_PID: u32 = 2;

/// DEVPKEY_Device_InstanceId {78C34FC8-104A-4ACA-9EA4-524D52996E57}, 256.
const DEVPKEY_DEVICE_INSTANCEID_FMTID: [u8; 16] =
    [0xC8, 0x4F, 0xC3, 0x78, 0x4A, 0x10, 0xCA, 0x4A, 0x9E, 0xA4, 0x52, 0x4D, 0x52, 0x99, 0x6E, 0x57];
const DEVPKEY_DEVICE_INSTANCEID_PID: u32 = 256;

/// DEVPKEY_DeviceInterface_Enabled (pid 3) and DEVPKEY_DeviceInterface_ClassGuid (pid 4)
/// {026E516E-B814-414B-83CD-856D6FEF4822}.
const DEVPKEY_DEVICEINTERFACE_FMTID: [u8; 16] =
    [0x6E, 0x51, 0x6E, 0x02, 0x14, 0xB8, 0x4B, 0x41, 0x83, 0xCD, 0x85, 0x6D, 0x6F, 0xEF, 0x48, 0x22];
const DEVPKEY_DEVICEINTERFACE_ENABLED_PID: u32 = 3;
const DEVPKEY_DEVICEINTERFACE_CLASSGUID_PID: u32 = 4;

const SONY_VID: u16 = 0x054C;
const DUALSENSE_PID: u16 = 0x0CE6;
const DUALSENSE_EDGE_PID: u16 = 0x0DF2;

fn is_dualsense_usb(d: &Device) -> bool {
    !d.desc.bluetooth && d.desc.vendor_id == SONY_VID && matches!(d.desc.product_id, DUALSENSE_PID | DUALSENSE_EDGE_PID)
}

fn guid_to_bytes(g: &GUID) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[0..4].copy_from_slice(&g.data1.to_le_bytes());
    b[4..6].copy_from_slice(&g.data2.to_le_bytes());
    b[6..8].copy_from_slice(&g.data3.to_le_bytes());
    b[8..16].copy_from_slice(&g.data4);
    b
}

#[derive(Clone)]
enum DevEntry {
    // The existing CM tree root can be opened explicitly. It is neither a
    // physical device nor a candidate for HID/display enumeration.
    Root,
    Hid {
        dev: Arc<Device>,
        hid_index: usize,
        dualsense_slot: u32,
    },
    Display(DisplayAdapterInfo),
    // A root-enumerated record can publish multiple inactive interfaces.
    Guest(Arc<cfgmgr::local::Node>, Option<Arc<cfgmgr::local::Interface>>),
}

impl DevEntry {
    fn class_guid(&self) -> &[u8; 16] {
        match self {
            DevEntry::Root => &[0; 16],
            DevEntry::Guest(node, _) => &node.class,
            DevEntry::Hid { .. } => &GUID_HIDCLASS,
            DevEntry::Display(_) => &GUID_DEVCLASS_DISPLAY,
        }
    }

    fn interface_guid(&self) -> Option<&[u8; 16]> {
        match self {
            DevEntry::Root => None,
            DevEntry::Hid { .. } => Some(&GUID_DEVINTERFACE_HID),
            DevEntry::Display(_) => Some(&GUID_DEVINTERFACE_DISPLAY_ADAPTER),
            DevEntry::Guest(_, endpoint) => endpoint.as_ref().map(|e| &e.class),
        }
    }

    fn interface_active(&self) -> bool {
        match self {
            DevEntry::Root => false,
            DevEntry::Hid { dev, .. } => dev.connected(),
            DevEntry::Display(_) => true,
            DevEntry::Guest(node, link) => link.as_ref().is_some_and(|i| node.active(i)),
        }
    }

    fn dev_inst(&self) -> u32 {
        match self {
            DevEntry::Root => cfgmgr::ROOT_DEVINST,
            DevEntry::Guest(node, _) => node.inst,
            DevEntry::Hid { dev, .. } => dev.inst,
            DevEntry::Display(_) => DISPLAY_DEVINST,
        }
    }

    fn interface_path(&self) -> Option<&str> {
        match self {
            DevEntry::Root => None,
            DevEntry::Hid { dev, .. } => Some(&dev.path),
            DevEntry::Display(d) => Some(&d.interface_path),
            DevEntry::Guest(_, endpoint) => endpoint.as_ref().map(|e| e.path.as_str()),
        }
    }

    fn instance_id(&self) -> String {
        match self {
            DevEntry::Root => cfgmgr::ROOT_ID.to_owned(),
            DevEntry::Guest(node, _) => node.id.clone(),
            DevEntry::Hid { dev, hid_index, .. } => hid_instance_id(dev, *hid_index),
            DevEntry::Display(d) => d.instance_id.clone(),
        }
    }
}

// Use the HID registry's monotonic index. A vector position would renumber
// every later device when a different controller disconnects.
fn hid_index(dev: &Device) -> usize {
    dev.inst.saturating_sub(1) as usize
}

fn hid_instance_id(dev: &Device, index: usize) -> String {
    format!("HID\\VID_{:04X}&PID_{:04X}\\{index}", dev.desc.vendor_id, dev.desc.product_id)
}

/// Snapshot HID devices with their original index and USB DualSense slot so
/// instance-ID filtering and single-interface opens preserve stable identity.
fn hid_entries_with_identity(devs: Vec<Arc<Device>>) -> Vec<DevEntry> {
    let mut ds_slot = 0u32;
    devs.into_iter()
        .map(|dev| {
            let hid_index = hid_index(&dev);
            let dualsense_slot = if is_dualsense_usb(&dev) {
                let slot = ds_slot;
                ds_slot += 1;
                slot
            } else {
                0
            };
            DevEntry::Hid { dev, hid_index, dualsense_slot }
        })
        .collect()
}

/// Deterministic Windows container GUID for a HID device `d` at USB DualSense slot `slot`.
fn hid_container_guid(d: &Device, dualsense_slot: u32) -> GUID {
    if is_dualsense_usb(d) {
        return dualsense_usb_container_id(dualsense_slot);
    }
    let desc = &d.desc;
    let a = 0xa2c0_0000u32 ^ desc.location;
    let d3 = (0x8000 | ((desc.bluetooth as u16) << 12) | (desc.version & 0x0fff)).to_be_bytes();
    let hi = ((desc.id >> 32) as u16).to_be_bytes();
    let lo = (desc.id as u32).to_be_bytes();
    GUID::new(a, desc.vendor_id, desc.product_id, [d3[0], d3[1], hi[0], hi[1], lo[0], lo[1], lo[2], lo[3]])
}

/// Deterministic Windows container GUID for `entry`.
/// USB DualSense controllers share [`dualsense_usb_container_id`] with their
/// paired USB audio-haptics endpoint in `audio::mmdevapi`.
fn device_container_guid(entry: &DevEntry) -> Option<GUID> {
    match entry {
        DevEntry::Root => None,
        DevEntry::Guest(node, _) => node.container(),
        DevEntry::Hid { dev, dualsense_slot, .. } => Some(hid_container_guid(dev, *dualsense_slot)),
        DevEntry::Display(_) => Some(INTERNAL_CONTAINER_GUID),
    }
}

fn set_err(e: u32) {
    crate::teb::set_last_error(e);
}

unsafe fn read_guid(p: *const u8) -> Option<[u8; 16]> {
    if !cfgmgr::accessible(p as usize, 16, false) {
        return None;
    }
    let mut g = [0u8; 16];
    std::ptr::copy_nonoverlapping(p, g.as_mut_ptr(), 16);
    Some(g)
}

pub use devices::{
    SetupDiCreateDeviceInfoA, SetupDiCreateDeviceInfoW, SetupDiRegisterDeviceInfo,
    SetupDiRemoveDevice, SetupDiRemoveDeviceInterface, SetupDiGetDeviceInterfaceAlias,
};
// @exports SetupDiCreateDeviceInfoA SetupDiCreateDeviceInfoW SetupDiRegisterDeviceInfo
// @exports SetupDiRemoveDevice SetupDiRemoveDeviceInterface SetupDiGetDeviceInterfaceAlias

mod devices;
mod setup150;
mod runonce153;
pub use runonce153::{pSetupAccessRunOnceNodeList, pSetupDestroyRunOnceNodeList};
// @exports pSetupAccessRunOnceNodeList pSetupDestroyRunOnceNodeList
mod mini153;
pub use mini153::{AddMiniIconToList, pSetupAddMiniIconToList};
// @exports AddMiniIconToList pSetupAddMiniIconToList
pub use setup150::AcquireSCMLock;
// @exports AcquireSCMLock
pub use devices::{
    SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoListExA, SetupDiCreateDeviceInfoListExW,
    SetupDiDestroyDeviceInfoList, SetupDiGetDeviceInfoListClass, SetupDiGetDeviceInfoListDetailA,
    SetupDiGetDeviceInfoListDetailW, SetupDiGetClassDevsW, SetupDiGetClassDevsA,
    SetupDiGetClassDevsExA, SetupDiGetClassDevsExW, SetupDiEnumDeviceInfo,
    SetupDiEnumDeviceInterfaces, SetupDiOpenDeviceInfoA, SetupDiOpenDeviceInfoW,
    SetupDiOpenDeviceInterfaceW, SetupDiCreateDeviceInterfaceA, SetupDiCreateDeviceInterfaceW,
    SetupDiDeleteDeviceInfo, SetupDiDeleteDeviceInterfaceData,
    SetupDiSetSelectedDevice, SetupDiGetSelectedDevice, SetupDiGetDeviceInterfaceDetailW,
    SetupDiGetDeviceInterfaceDetailA, SetupDiGetDeviceInstanceIdW, SetupDiGetDeviceInstanceIdA,
    SetupDiGetDeviceRegistryPropertyW, SetupDiGetDeviceRegistryPropertyA,
};
// @exports SetupDiCreateDeviceInfoList SetupDiCreateDeviceInfoListExA
// @exports SetupDiCreateDeviceInfoListExW SetupDiDestroyDeviceInfoList
// @exports SetupDiGetDeviceInfoListClass SetupDiGetDeviceInfoListDetailA
// @exports SetupDiGetDeviceInfoListDetailW SetupDiGetClassDevsW
// @exports SetupDiGetClassDevsA SetupDiGetClassDevsExA
// @exports SetupDiGetClassDevsExW SetupDiEnumDeviceInfo
// @exports SetupDiEnumDeviceInterfaces SetupDiOpenDeviceInfoA
// @exports SetupDiOpenDeviceInfoW SetupDiOpenDeviceInterfaceW
// @exports SetupDiCreateDeviceInterfaceA SetupDiCreateDeviceInterfaceW
// @exports SetupDiDeleteDeviceInfo SetupDiDeleteDeviceInterfaceData
// @exports SetupDiSetSelectedDevice SetupDiGetSelectedDevice
// @exports SetupDiGetDeviceInterfaceDetailW SetupDiGetDeviceInterfaceDetailA
// @exports SetupDiGetDeviceInstanceIdW SetupDiGetDeviceInstanceIdA
// @exports SetupDiGetDeviceRegistryPropertyW SetupDiGetDeviceRegistryPropertyA

mod install;
pub use install::{
    SetupDiGetDeviceInstallParamsA, SetupDiGetDeviceInstallParamsW, SetupDiSetDeviceInstallParamsA,
    SetupDiSetDeviceInstallParamsW, SetupDiSetClassInstallParamsA, SetupDiSetClassInstallParamsW,
    SetupDiGetClassInstallParamsA, SetupDiGetClassInstallParamsW,
};
// @exports SetupDiGetDeviceInstallParamsA SetupDiGetDeviceInstallParamsW
// @exports SetupDiSetDeviceInstallParamsA SetupDiSetDeviceInstallParamsW
// @exports SetupDiSetClassInstallParamsA SetupDiSetClassInstallParamsW
// @exports SetupDiGetClassInstallParamsA SetupDiGetClassInstallParamsW

// Enumerate the setup classes exposed by get_class_devs, independent of whether
// a device is currently connected. The capacity and required size count GUIDs.
unsafe fn class_guids_from_name(name: Option<String>, out: *mut u8, capacity: u32, required: *mut u32) -> BOOL {
    let Some(name) = name else {
        set_err(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if required.is_null() || (capacity != 0 && out.is_null()) {
        set_err(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    cfgmgr::write_class_list(Some(&name), 0, out, capacity, required)
}

pub unsafe extern "win64" fn SetupDiClassGuidsFromNameA(name: LPCSTR, out: *mut u8, capacity: u32, required: *mut u32) -> BOOL {
    class_guids_from_name(devices::optional_input(name).ok().flatten(), out, capacity, required)
}

pub unsafe extern "win64" fn SetupDiClassGuidsFromNameW(name: LPCWSTR, out: *mut u8, capacity: u32, required: *mut u32) -> BOOL {
    class_guids_from_name(devices::optional_input(name).ok().flatten(), out, capacity, required)
}

/// Registry properties of a HID or PCI Display device node.
fn property(entry: &DevEntry, prop: u32) -> Option<(u32, Vec<String>)> {
    let sz = |s: String| Some((REG_SZ, vec![s]));
    match entry {
        DevEntry::Root => None,
        DevEntry::Guest(node, _) => node.property(prop),
        DevEntry::Hid { dev: d, .. } => {
            let x = &d.desc;
            match prop {
                0x00 => {
                    // SPDRP_DEVICEDESC
                    let desc = x
                        .product
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("HID-compliant game controller")
                        .to_string();
                    sz(desc)
                }
                0x01 => {
                    // SPDRP_HARDWAREID
                    let bus = if x.bluetooth {
                        format!("HID\\{{00001124-0000-1000-8000-00805f9b34fb}}_VID&0002{:04X}_PID&{:04X}", x.vendor_id, x.product_id)
                    } else {
                        format!("HID\\VID_{:04X}&PID_{:04X}", x.vendor_id, x.product_id)
                    };
                    let up = format!("HID_DEVICE_UP:{:04X}_U:{:04X}", d.caps.usage_page, d.caps.usage);
                    Some((REG_MULTI_SZ, vec![format!("{bus}&REV_{:04X}", x.version), bus, "HID_DEVICE_SYSTEM_GAME".into(), up, "HID_DEVICE".into()]))
                }
                0x07 => sz("HIDClass".into()),                                           // SPDRP_CLASS
                0x08 => sz("{745a17a0-74d3-11d0-b6fe-00a0c90f57da}".into()),             // SPDRP_CLASSGUID
                0x0B => sz("(Standard system devices)".into()),                          // SPDRP_MFG
                0x16 => sz("HID".into()),                                                // SPDRP_ENUMERATOR_NAME
                SPDRP_BASE_CONTAINERID => sz(format_guid(&device_container_guid(entry)?)),
                _ => None,
            }
        }
        DevEntry::Display(d) => match prop {
            0x00 => sz(d.name.clone()),                                                  // SPDRP_DEVICEDESC
            0x01 => {
                // SPDRP_HARDWAREID
                let ven_dev = format!("PCI\\VEN_{:04X}&DEV_{:04X}", d.vendor_id, d.device_id);
                let ven_dev_subsys = format!("{ven_dev}&SUBSYS_{:08X}", d.subsys_id);
                Some((
                    REG_MULTI_SZ,
                    vec![
                        d.pci_id.clone(),
                        ven_dev_subsys,
                        format!("{ven_dev}&CC_030000"),
                        format!("{ven_dev}&CC_0300"),
                        ven_dev,
                    ],
                ))
            }
            0x07 => sz("Display".into()),                                                // SPDRP_CLASS
            0x08 => sz(DISPLAY_CLASS_GUID_STR.into()),                                   // SPDRP_CLASSGUID
            0x09 => sz(DISPLAY_DRIVER_KEY_STR.into()),                                   // SPDRP_DRIVER
            0x0B => sz(crate::dxgi::adapter::reported_vendor_name().into()),              // SPDRP_MFG
            0x0C => sz(d.name.clone()),                                                  // SPDRP_FRIENDLYNAME
            0x16 => sz("PCI".into()),                                                    // SPDRP_ENUMERATOR_NAME
            SPDRP_BASE_CONTAINERID => sz(format_guid(&INTERNAL_CONTAINER_GUID)),
            _ => None,
        },
    }
}

pub unsafe extern "win64" fn SetupDiGetDevicePropertyW(
    set: *mut c_void,
    devinfo: *const u8,
    prop_key: *const u8,
    prop_type: *mut u32,
    buf: *mut u8,
    size: u32,
    required: *mut u32,
    flags: u32,
) -> BOOL {
    cfgmgr::setup_property(set, devinfo, prop_key, prop_type, buf, size, required, flags, false)
}

pub unsafe extern "win64" fn SetupDiGetDeviceInterfacePropertyW(
    set: *mut c_void,
    iface: *const u8,
    prop_key: *const u8,
    prop_type: *mut u32,
    buf: *mut u8,
    size: u32,
    required: *mut u32,
    flags: u32,
) -> BOOL {
    cfgmgr::setup_property(set, iface, prop_key, prop_type, buf, size, required, flags, true)
}

pub use inf::store::{
    DriverStoreAddDriverPackageA, DriverStoreAddDriverPackageW,
    DriverStoreDeleteDriverPackageA, DriverStoreDeleteDriverPackageW,
    SetupCopyOEMInfA, SetupCopyOEMInfW,
    SetupUninstallOEMInfA, SetupUninstallOEMInfW,
};
// @exports DriverStoreAddDriverPackageA DriverStoreAddDriverPackageW
// @exports DriverStoreDeleteDriverPackageA DriverStoreDeleteDriverPackageW
// @exports SetupCopyOEMInfA SetupCopyOEMInfW
// @exports SetupUninstallOEMInfA SetupUninstallOEMInfW

pub use inf::store::{DriverStoreFindDriverPackageA, DriverStoreFindDriverPackageW};
// @exports DriverStoreFindDriverPackageA DriverStoreFindDriverPackageW

pub unsafe extern "win64" fn SetupGetInfDriverStoreLocationW(
    file_name: LPCWSTR,
    alt_platform: *const c_void,
    locale_name: LPCWSTR,
    return_buf: LPWSTR,
    return_buf_size: u32,
    required: *mut u32,
) -> BOOL {
    inf::store::location(file_name, alt_platform, locale_name, return_buf, return_buf_size, required)
}

mod oemdisk269;
pub use oemdisk269::SetupDiAskForOEMDisk;
// @exports SetupDiAskForOEMDisk

mod drivers;
pub use drivers::*;
// @exports SetupDiBuildDriverInfoList SetupDiDestroyDriverInfoList
// @exports SetupDiEnumDriverInfoA SetupDiEnumDriverInfoW
// @exports SetupDiGetDriverInfoDetailA SetupDiGetDriverInfoDetailW
// @exports SetupDiCancelDriverInfoSearch SetupDiSelectBestCompatDrv SetupDiCallClassInstaller
// @exports SetupDiSelectDevice SetupDiSelectOEMDrv
// @exports SetupDiChangeState SetupDiUnremoveDevice
// @exports SetupDiGetSelectedDriverA SetupDiGetSelectedDriverW
// @exports SetupDiSetSelectedDriverA SetupDiSetSelectedDriverW
// @exports SetupDiGetDriverInstallParamsA SetupDiGetDriverInstallParamsW
// @exports SetupDiSetDriverInstallParamsA SetupDiSetDriverInstallParamsW

pub use cfgmgr::{
    CM_Set_Class_Registry_PropertyA, CM_Set_Class_Registry_PropertyW,
    CM_Delete_Class_Key, CM_Delete_Class_Key_Ex,
};
// @exports CM_Set_Class_Registry_PropertyA CM_Set_Class_Registry_PropertyW
// @exports CM_Delete_Class_Key CM_Delete_Class_Key_Ex

pub use cfgmgr::{
    CM_Get_Hardware_Profile_InfoA, CM_Get_Hardware_Profile_Info_ExA,
    CM_Get_Hardware_Profile_InfoW, CM_Get_Hardware_Profile_Info_ExW,
    CM_Set_HW_Prof_FlagsA, CM_Set_HW_Prof_Flags_ExA, CM_Set_HW_Prof_FlagsW, CM_Set_HW_Prof_Flags_ExW,
    CM_Set_HW_Prof, CM_Set_HW_Prof_Ex, CM_Request_Eject_PC, CM_Request_Eject_PC_Ex,
};
// @exports CM_Get_Hardware_Profile_InfoA CM_Get_Hardware_Profile_Info_ExA
// @exports CM_Get_Hardware_Profile_InfoW CM_Get_Hardware_Profile_Info_ExW
// @exports CM_Set_HW_Prof_FlagsA CM_Set_HW_Prof_Flags_ExA CM_Set_HW_Prof_FlagsW CM_Set_HW_Prof_Flags_ExW
// @exports CM_Set_HW_Prof CM_Set_HW_Prof_Ex CM_Request_Eject_PC CM_Request_Eject_PC_Ex

pub use cfgmgr::{
    CMP_WaitNoPendingInstallEvents, CM_Create_DevNodeA, CM_Create_DevNodeW,
    CM_Create_DevNode_ExA, CM_Create_DevNode_ExW,
    CM_Get_Device_Interface_AliasA, CM_Get_Device_Interface_AliasW,
    CM_Get_Device_Interface_Alias_ExA, CM_Get_Device_Interface_Alias_ExW,
    CM_Register_Device_InterfaceA, CM_Register_Device_InterfaceW,
    CM_Register_Device_Interface_ExA, CM_Register_Device_Interface_ExW,
    CM_Unregister_Device_InterfaceA, CM_Unregister_Device_InterfaceW,
    CM_Unregister_Device_Interface_ExA, CM_Unregister_Device_Interface_ExW,
    CM_Reenumerate_DevNode, CM_Reenumerate_DevNode_Ex,
    CM_Request_Device_EjectA, CM_Request_Device_EjectW, CM_Request_Device_Eject_ExA, CM_Request_Device_Eject_ExW,
    CM_Get_Global_State, CM_Get_Global_State_Ex,
    CM_Query_And_Remove_SubTreeA, CM_Query_And_Remove_SubTreeW,
    CM_Query_And_Remove_SubTree_ExA, CM_Query_And_Remove_SubTree_ExW,
    CM_Query_Remove_SubTree, CM_Query_Remove_SubTree_Ex, CM_Remove_SubTree, CM_Remove_SubTree_Ex,
    CM_Uninstall_DevNode, CM_Uninstall_DevNode_Ex, CM_Move_DevNode, CM_Move_DevNode_Ex,
    CM_Disable_DevNode, CM_Disable_DevNode_Ex, CM_Enable_DevNode, CM_Enable_DevNode_Ex,
    CM_Set_DevNode_Problem, CM_Set_DevNode_Problem_Ex, CM_Setup_DevNode, CM_Setup_DevNode_Ex,
    CM_Register_Device_Driver, CM_Register_Device_Driver_Ex,
    CM_Add_IDA, CM_Add_IDW, CM_Add_ID_ExA, CM_Add_ID_ExW,
};
// @exports CMP_WaitNoPendingInstallEvents CM_Create_DevNodeA CM_Create_DevNodeW
// @exports CM_Create_DevNode_ExA CM_Create_DevNode_ExW
// @exports CM_Get_Device_Interface_AliasA CM_Get_Device_Interface_AliasW
// @exports CM_Get_Device_Interface_Alias_ExA CM_Get_Device_Interface_Alias_ExW
// @exports CM_Register_Device_InterfaceA CM_Register_Device_InterfaceW
// @exports CM_Register_Device_Interface_ExA CM_Register_Device_Interface_ExW
// @exports CM_Unregister_Device_InterfaceA CM_Unregister_Device_InterfaceW
// @exports CM_Unregister_Device_Interface_ExA CM_Unregister_Device_Interface_ExW
// @exports CM_Reenumerate_DevNode CM_Reenumerate_DevNode_Ex
// @exports CM_Request_Device_EjectA CM_Request_Device_EjectW CM_Request_Device_Eject_ExA CM_Request_Device_Eject_ExW
// @exports CM_Get_Global_State CM_Get_Global_State_Ex
// @exports CM_Query_And_Remove_SubTreeA CM_Query_And_Remove_SubTreeW
// @exports CM_Query_And_Remove_SubTree_ExA CM_Query_And_Remove_SubTree_ExW
// @exports CM_Query_Remove_SubTree CM_Query_Remove_SubTree_Ex CM_Remove_SubTree CM_Remove_SubTree_Ex
// @exports CM_Uninstall_DevNode CM_Uninstall_DevNode_Ex CM_Move_DevNode CM_Move_DevNode_Ex
// @exports CM_Disable_DevNode CM_Disable_DevNode_Ex CM_Enable_DevNode CM_Enable_DevNode_Ex
// @exports CM_Set_DevNode_Problem CM_Set_DevNode_Problem_Ex CM_Setup_DevNode CM_Setup_DevNode_Ex
// @exports CM_Register_Device_Driver CM_Register_Device_Driver_Ex
// @exports CM_Add_IDA CM_Add_IDW CM_Add_ID_ExA CM_Add_ID_ExW

pub use drivers::{
    SetupDiInstallClassA, SetupDiInstallClassW, SetupDiInstallClassExA, SetupDiInstallClassExW,
    SetupDiInstallDevice, SetupDiInstallDeviceInterfaces,
    SetupDiInstallDriverFiles, SetupDiRegisterCoDeviceInstallers,
};
// @exports SetupDiInstallClassA SetupDiInstallClassW SetupDiInstallClassExA SetupDiInstallClassExW
// @exports SetupDiInstallDevice SetupDiInstallDeviceInterfaces
// @exports SetupDiInstallDriverFiles SetupDiRegisterCoDeviceInstallers

pub use cfgmgr::{
    CM_Create_Range_List, CM_Free_Range_List, CM_Dup_Range_List,
    CM_Add_Range, CM_Delete_Range, CM_Test_Range_Available, CM_Find_Range, CM_First_Range, CM_Next_Range,
    CM_Intersect_Range_List, CM_Merge_Range_List, CM_Invert_Range_List,
};
// @exports CM_Create_Range_List CM_Free_Range_List CM_Dup_Range_List
// @exports CM_Add_Range CM_Delete_Range CM_Test_Range_Available CM_Find_Range CM_First_Range CM_Next_Range
// @exports CM_Intersect_Range_List CM_Merge_Range_List CM_Invert_Range_List

pub use cfgmgr::{
    CM_Add_Empty_Log_Conf, CM_Add_Empty_Log_Conf_Ex,
    CM_Free_Log_Conf, CM_Free_Log_Conf_Ex,
    CM_Add_Res_Des, CM_Add_Res_Des_Ex,
    CM_Modify_Res_Des, CM_Modify_Res_Des_Ex,
    CM_Free_Res_Des, CM_Free_Res_Des_Ex,
    CM_Get_First_Log_Conf, CM_Get_First_Log_Conf_Ex,
    CM_Get_Next_Log_Conf, CM_Get_Next_Log_Conf_Ex,
    CM_Get_Log_Conf_Priority, CM_Get_Log_Conf_Priority_Ex,
    CM_Get_Next_Res_Des, CM_Get_Next_Res_Des_Ex,
    CM_Get_Res_Des_Data, CM_Get_Res_Des_Data_Ex,
    CM_Get_Res_Des_Data_Size, CM_Get_Res_Des_Data_Size_Ex,
    CM_Detect_Resource_Conflict, CM_Detect_Resource_Conflict_Ex,
    CM_Query_Arbitrator_Free_Data, CM_Query_Arbitrator_Free_Data_Ex,
    CM_Query_Arbitrator_Free_Size, CM_Query_Arbitrator_Free_Size_Ex,
    CM_Free_Log_Conf_Handle, CM_Free_Res_Des_Handle,
    CM_Query_Resource_Conflict_List, CM_Free_Resource_Conflict_Handle, CM_Get_Resource_Conflict_Count,
    CM_Get_Resource_Conflict_DetailsA, CM_Get_Resource_Conflict_DetailsW,
};
// @exports CM_Add_Empty_Log_Conf CM_Add_Empty_Log_Conf_Ex
// @exports CM_Free_Log_Conf CM_Free_Log_Conf_Ex
// @exports CM_Add_Res_Des CM_Add_Res_Des_Ex
// @exports CM_Modify_Res_Des CM_Modify_Res_Des_Ex
// @exports CM_Free_Res_Des CM_Free_Res_Des_Ex
// @exports CM_Get_First_Log_Conf CM_Get_First_Log_Conf_Ex
// @exports CM_Get_Next_Log_Conf CM_Get_Next_Log_Conf_Ex
// @exports CM_Get_Log_Conf_Priority CM_Get_Log_Conf_Priority_Ex
// @exports CM_Get_Next_Res_Des CM_Get_Next_Res_Des_Ex
// @exports CM_Get_Res_Des_Data CM_Get_Res_Des_Data_Ex
// @exports CM_Get_Res_Des_Data_Size CM_Get_Res_Des_Data_Size_Ex
// @exports CM_Detect_Resource_Conflict CM_Detect_Resource_Conflict_Ex
// @exports CM_Query_Arbitrator_Free_Data CM_Query_Arbitrator_Free_Data_Ex
// @exports CM_Query_Arbitrator_Free_Size CM_Query_Arbitrator_Free_Size_Ex
// @exports CM_Free_Log_Conf_Handle CM_Free_Res_Des_Handle
// @exports CM_Query_Resource_Conflict_List CM_Free_Resource_Conflict_Handle CM_Get_Resource_Conflict_Count
// @exports CM_Get_Resource_Conflict_DetailsA CM_Get_Resource_Conflict_DetailsW

pub use cfgmgr::{
    SwDeviceCreate, SwDeviceClose, SwDeviceGetLifetime, SwDeviceSetLifetime,
    SwDeviceInterfaceRegister, SwDeviceInterfaceSetState, SwDevicePropertySet, SwDeviceInterfacePropertySet, SwMemFree,
};
// @exports SwDeviceCreate SwDeviceClose SwDeviceGetLifetime SwDeviceSetLifetime
// @exports SwDeviceInterfaceRegister SwDeviceInterfaceSetState SwDevicePropertySet SwDeviceInterfacePropertySet SwMemFree

pub(crate) mod cfgmgr;
pub(crate) use cfgmgr::notify_hid_change;
pub use cfgmgr::{
    SetupDiDrawMiniIcon, SetupDiGetClassBitmapIndex, SetupDiLoadClassIcon, SetupDiGetClassImageList,
    SetupDiGetClassImageListExA, SetupDiGetClassImageListExW,
    SetupDiGetClassImageIndex, SetupDiDestroyClassImageList,
    DevCreateObjectQuery, DevCreateObjectQueryEx, DevCloseObjectQuery,
    DevCreateObjectQueryFromId, DevCreateObjectQueryFromIdEx,
    DevCreateObjectQueryFromIds, DevCreateObjectQueryFromIdsEx,
    DevFindProperty, DevFreeObjects, DevFreeObjectProperties,
    DevGetObjects, DevGetObjectsEx, DevGetObjectProperties, DevGetObjectPropertiesEx,
    CM_Register_Notification, CM_Unregister_Notification,
    SetupDiGetHwProfileList, SetupDiGetHwProfileListExA, SetupDiGetHwProfileListExW,
    SetupDiGetHwProfileFriendlyNameA, SetupDiGetHwProfileFriendlyNameW,
    SetupDiGetHwProfileFriendlyNameExA, SetupDiGetHwProfileFriendlyNameExW,
    CM_Get_HW_Prof_FlagsA, CM_Get_HW_Prof_Flags_ExA,
    CM_Get_HW_Prof_FlagsW, CM_Get_HW_Prof_Flags_ExW,
    CM_Is_Dock_Station_Present, CM_Is_Dock_Station_Present_Ex,
    SetupDiDeleteDevRegKey, SetupDiDeleteDeviceRegKey, SetupDiDeleteDeviceInterfaceRegKey,
    CM_Delete_DevNode_Key, CM_Delete_DevNode_Key_Ex,
    CM_Delete_Device_Interface_KeyA, CM_Delete_Device_Interface_Key_ExA,
    CM_Delete_Device_Interface_KeyW, CM_Delete_Device_Interface_Key_ExW,
    SetupDiSetDevicePropertyW, SetupDiSetDeviceInterfacePropertyW,
    SetupDiSetDeviceRegistryPropertyA, SetupDiSetDeviceRegistryPropertyW,
    CM_Set_Class_PropertyW, CM_Set_Class_Property_ExW,
    CM_Set_DevNode_PropertyW, CM_Set_DevNode_Property_ExW,
    CM_Set_Device_Interface_PropertyW, CM_Set_Device_Interface_Property_ExW,
    CM_Set_DevNode_Registry_PropertyA, CM_Set_DevNode_Registry_Property_ExA,
    CM_Set_DevNode_Registry_PropertyW, CM_Set_DevNode_Registry_Property_ExW,
    CM_Open_Class_KeyA, CM_Open_Class_Key_ExA,
    CM_Open_Class_KeyW, CM_Open_Class_Key_ExW,
    SetupDiOpenClassRegKey, SetupDiOpenClassRegKeyExA,
    SetupDiOpenClassRegKeyExW, CM_Open_DevNode_Key,
    CM_Open_DevNode_Key_Ex, SetupDiOpenDevRegKey,
    SetupDiCreateDevRegKeyA, SetupDiCreateDevRegKeyW,
    CM_Open_Device_Interface_KeyA, CM_Open_Device_Interface_Key_ExA,
    CM_Open_Device_Interface_KeyW, CM_Open_Device_Interface_Key_ExW,
    SetupDiOpenDeviceInterfaceRegKey, SetupDiCreateDeviceInterfaceRegKeyA,
    SetupDiCreateDeviceInterfaceRegKeyW, CM_Get_Class_Registry_PropertyA,
    CM_Get_Class_Registry_PropertyW, SetupDiGetClassRegistryPropertyW,
    CM_Get_DevNode_Custom_PropertyA, CM_Get_DevNode_Custom_Property_ExA,
    CM_Get_DevNode_Custom_PropertyW, CM_Get_DevNode_Custom_Property_ExW,
    SetupDiGetCustomDevicePropertyA, SetupDiGetCustomDevicePropertyW,
    CM_Connect_MachineA, CM_Connect_MachineW, CM_Disconnect_Machine,
    CM_Get_Class_PropertyW, CM_Get_Class_Property_ExW,
    CM_Get_Class_Property_Keys, CM_Get_Class_Property_Keys_Ex,
    SetupDiGetClassDescriptionA, SetupDiGetClassDescriptionW,
    SetupDiGetClassDescriptionExA, SetupDiGetClassDescriptionExW,
    CM_Get_Version_Ex, CM_Is_Version_Available, CM_Is_Version_Available_Ex,
    CM_Get_Class_NameA, CM_Get_Class_Name_ExA,
    CM_Get_Class_NameW, CM_Get_Class_Name_ExW,
    CM_Get_Child, CM_Get_Child_Ex,
    CM_Get_Parent, CM_Get_Parent_Ex,
    CM_Get_Sibling, CM_Get_Sibling_Ex,
    CM_Get_Depth, CM_Get_Depth_Ex,
    CM_Get_DevNode_Status, CM_Get_DevNode_Status_Ex,
    CM_MapCrToWin32Err, CM_Get_Version,
    CM_Enumerate_Classes, CM_Enumerate_Classes_Ex,
    CM_Get_Class_Key_NameA, CM_Get_Class_Key_Name_ExA,
    CM_Get_Class_Key_NameW, CM_Get_Class_Key_Name_ExW,
    CM_Locate_DevNodeA, CM_Locate_DevNode_ExA,
    CM_Locate_DevNodeW, CM_Locate_DevNode_ExW,
    CM_Get_Device_ID_Size, CM_Get_Device_ID_Size_Ex,
    CM_Get_Device_IDA, CM_Get_Device_ID_ExA,
    CM_Get_Device_IDW, CM_Get_Device_ID_ExW,
    CM_Get_Device_ID_List_SizeA, CM_Get_Device_ID_List_Size_ExA,
    CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_List_Size_ExW,
    CM_Get_Device_ID_ListA, CM_Get_Device_ID_List_ExA,
    CM_Get_Device_ID_ListW, CM_Get_Device_ID_List_ExW,
    CM_Get_Device_Interface_List_SizeA, CM_Get_Device_Interface_List_Size_ExA,
    CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_List_Size_ExW,
    CM_Get_Device_Interface_ListA, CM_Get_Device_Interface_List_ExA,
    CM_Get_Device_Interface_ListW, CM_Get_Device_Interface_List_ExW,
    CM_Enumerate_EnumeratorsA, CM_Enumerate_Enumerators_ExA,
    CM_Enumerate_EnumeratorsW, CM_Enumerate_Enumerators_ExW,
    CM_Get_DevNode_Registry_PropertyA, CM_Get_DevNode_Registry_Property_ExA,
    CM_Get_DevNode_Registry_PropertyW, CM_Get_DevNode_Registry_Property_ExW,
    CM_Get_DevNode_PropertyW, CM_Get_DevNode_Property_ExW,
    CM_Get_DevNode_Property_Keys, CM_Get_DevNode_Property_Keys_Ex,
    CM_Get_Device_Interface_PropertyW, CM_Get_Device_Interface_Property_ExW,
    CM_Get_Device_Interface_Property_KeysW, CM_Get_Device_Interface_Property_Keys_ExW,
    SetupDiGetDevicePropertyKeys, SetupDiGetDeviceInterfacePropertyKeys,
    SetupDiOpenDeviceInterfaceA, SetupDiBuildClassInfoList,
    SetupDiClassNameFromGuidA, SetupDiClassNameFromGuidW,
    SetupDiClassNameFromGuidExA, SetupDiClassNameFromGuidExW,
    SetupDiClassGuidsFromNameExA, SetupDiClassGuidsFromNameExW,
    SetupDiBuildClassInfoListExA, SetupDiBuildClassInfoListExW,
};

// @exports DevCreateObjectQuery DevCreateObjectQueryEx DevCloseObjectQuery
// @exports DevCreateObjectQueryFromId DevCreateObjectQueryFromIdEx
// @exports DevCreateObjectQueryFromIds DevCreateObjectQueryFromIdsEx
// @exports DevFindProperty DevFreeObjects DevFreeObjectProperties
// @exports DevGetObjects DevGetObjectsEx DevGetObjectProperties DevGetObjectPropertiesEx
// @exports CM_Register_Notification CM_Unregister_Notification
// @exports SetupDiGetHwProfileList SetupDiGetHwProfileListExA SetupDiGetHwProfileListExW
// @exports SetupDiGetHwProfileFriendlyNameA SetupDiGetHwProfileFriendlyNameW
// @exports SetupDiGetHwProfileFriendlyNameExA SetupDiGetHwProfileFriendlyNameExW
// @exports CM_Get_HW_Prof_FlagsA CM_Get_HW_Prof_Flags_ExA
// @exports CM_Get_HW_Prof_FlagsW CM_Get_HW_Prof_Flags_ExW
// @exports CM_Is_Dock_Station_Present CM_Is_Dock_Station_Present_Ex
// @exports SetupDiDeleteDevRegKey SetupDiDeleteDeviceRegKey SetupDiDeleteDeviceInterfaceRegKey
// @exports CM_Delete_DevNode_Key CM_Delete_DevNode_Key_Ex
// @exports CM_Delete_Device_Interface_KeyA CM_Delete_Device_Interface_Key_ExA
// @exports CM_Delete_Device_Interface_KeyW CM_Delete_Device_Interface_Key_ExW
// @exports SetupDiSetDevicePropertyW SetupDiSetDeviceInterfacePropertyW
// @exports SetupDiSetDeviceRegistryPropertyA SetupDiSetDeviceRegistryPropertyW
// @exports CM_Set_Class_PropertyW CM_Set_Class_Property_ExW
// @exports CM_Set_DevNode_PropertyW CM_Set_DevNode_Property_ExW
// @exports CM_Set_Device_Interface_PropertyW CM_Set_Device_Interface_Property_ExW
// @exports CM_Set_DevNode_Registry_PropertyA CM_Set_DevNode_Registry_Property_ExA
// @exports CM_Set_DevNode_Registry_PropertyW CM_Set_DevNode_Registry_Property_ExW
// @exports CM_Open_Class_KeyA CM_Open_Class_Key_ExA
// @exports CM_Open_Class_KeyW CM_Open_Class_Key_ExW
// @exports SetupDiOpenClassRegKey SetupDiOpenClassRegKeyExA
// @exports SetupDiOpenClassRegKeyExW CM_Open_DevNode_Key
// @exports CM_Open_DevNode_Key_Ex SetupDiOpenDevRegKey
// @exports SetupDiCreateDevRegKeyA SetupDiCreateDevRegKeyW
// @exports CM_Open_Device_Interface_KeyA CM_Open_Device_Interface_Key_ExA
// @exports CM_Open_Device_Interface_KeyW CM_Open_Device_Interface_Key_ExW
// @exports SetupDiOpenDeviceInterfaceRegKey SetupDiCreateDeviceInterfaceRegKeyA
// @exports SetupDiCreateDeviceInterfaceRegKeyW CM_Get_Class_Registry_PropertyA
// @exports CM_Get_Class_Registry_PropertyW SetupDiGetClassRegistryPropertyW
// @exports CM_Get_DevNode_Custom_PropertyA CM_Get_DevNode_Custom_Property_ExA
// @exports CM_Get_DevNode_Custom_PropertyW CM_Get_DevNode_Custom_Property_ExW
// @exports SetupDiGetCustomDevicePropertyA SetupDiGetCustomDevicePropertyW
// @exports CM_Connect_MachineA CM_Connect_MachineW CM_Disconnect_Machine
// @exports CM_Get_Class_PropertyW CM_Get_Class_Property_ExW
// @exports CM_Get_Class_Property_Keys CM_Get_Class_Property_Keys_Ex
// @exports SetupDiDrawMiniIcon SetupDiGetClassBitmapIndex SetupDiLoadClassIcon SetupDiGetClassImageList
// @exports SetupDiGetClassImageListExA SetupDiGetClassImageListExW
// @exports SetupDiGetClassImageIndex SetupDiDestroyClassImageList
// @exports SetupDiGetClassDescriptionA SetupDiGetClassDescriptionW
// @exports SetupDiGetClassDescriptionExA SetupDiGetClassDescriptionExW
// @exports CM_MapCrToWin32Err CM_Get_Version
// @exports CM_Get_Version_Ex CM_Is_Version_Available CM_Is_Version_Available_Ex
// @exports CM_Get_Class_NameA CM_Get_Class_Name_ExA
// @exports CM_Get_Class_NameW CM_Get_Class_Name_ExW
// @exports CM_Get_Child CM_Get_Child_Ex
// @exports CM_Get_Parent CM_Get_Parent_Ex
// @exports CM_Get_Sibling CM_Get_Sibling_Ex
// @exports CM_Get_Depth CM_Get_Depth_Ex
// @exports CM_Get_DevNode_Status CM_Get_DevNode_Status_Ex
// @exports CM_Enumerate_Classes CM_Enumerate_Classes_Ex
// @exports CM_Get_Class_Key_NameA CM_Get_Class_Key_Name_ExA
// @exports CM_Get_Class_Key_NameW CM_Get_Class_Key_Name_ExW
// @exports CM_Locate_DevNodeA CM_Locate_DevNode_ExA
// @exports CM_Locate_DevNodeW CM_Locate_DevNode_ExW
// @exports CM_Get_Device_ID_Size CM_Get_Device_ID_Size_Ex
// @exports CM_Get_Device_IDA CM_Get_Device_ID_ExA
// @exports CM_Get_Device_IDW CM_Get_Device_ID_ExW
// @exports CM_Get_Device_ID_List_SizeA CM_Get_Device_ID_List_Size_ExA
// @exports CM_Get_Device_ID_List_SizeW CM_Get_Device_ID_List_Size_ExW
// @exports CM_Get_Device_ID_ListA CM_Get_Device_ID_List_ExA
// @exports CM_Get_Device_ID_ListW CM_Get_Device_ID_List_ExW
// @exports CM_Get_Device_Interface_List_SizeA CM_Get_Device_Interface_List_Size_ExA
// @exports CM_Get_Device_Interface_List_SizeW CM_Get_Device_Interface_List_Size_ExW
// @exports CM_Get_Device_Interface_ListA CM_Get_Device_Interface_List_ExA
// @exports CM_Get_Device_Interface_ListW CM_Get_Device_Interface_List_ExW
// @exports CM_Enumerate_EnumeratorsA CM_Enumerate_Enumerators_ExA
// @exports CM_Enumerate_EnumeratorsW CM_Enumerate_Enumerators_ExW
// @exports CM_Get_DevNode_Registry_PropertyA CM_Get_DevNode_Registry_Property_ExA
// @exports CM_Get_DevNode_Registry_PropertyW CM_Get_DevNode_Registry_Property_ExW
// @exports CM_Get_DevNode_PropertyW CM_Get_DevNode_Property_ExW
// @exports CM_Get_DevNode_Property_Keys CM_Get_DevNode_Property_Keys_Ex
// @exports CM_Get_Device_Interface_PropertyW CM_Get_Device_Interface_Property_ExW
// @exports CM_Get_Device_Interface_Property_KeysW CM_Get_Device_Interface_Property_Keys_ExW
// @exports SetupDiGetDevicePropertyKeys SetupDiGetDeviceInterfacePropertyKeys
// @exports SetupDiOpenDeviceInterfaceA SetupDiBuildClassInfoList
// @exports SetupDiClassNameFromGuidA SetupDiClassNameFromGuidW
// @exports SetupDiClassNameFromGuidExA SetupDiClassNameFromGuidExW
// @exports SetupDiClassGuidsFromNameExA SetupDiClassGuidsFromNameExW
// @exports SetupDiBuildClassInfoListExA SetupDiBuildClassInfoListExW

mod security;
pub use security::*;
// @exports RetreiveFileSecurity StampFileSecurity TakeOwnershipOfFile
// @exports InstallCatalog pSetupInstallCatalog

mod support;
pub use support::*;
// @exports AssertFail DelayedMove DoesUserHavePrivilege EnablePrivilege IsUserAdmin pSetupIsUserAdmin
// @exports pSetupGetGlobalFlags pSetupSetGlobalFlags RegistryDelnode
// @exports SetupOpenLog SetupCloseLog SetupLogErrorA SetupLogErrorW
// @exports pSetupGuidFromString pSetupStringFromGuid pSetupIsGuidNull
// @exports ConcatenatePaths MyGetFileTitle GetSetFileTimestamp
// @exports CenterWindowRelativeToParent GetVersionInfoFromImage pSetupMakeSurePathExists
// @exports AddTagToGroupOrderListEntry pSetupAddTagToGroupOrderListEntry

mod propsheets;
pub use propsheets::*;
// @exports SetupDiGetClassDevPropertySheetsA SetupDiGetClassDevPropertySheetsW
// @exports ExtensionPropSheetPageProc SetupDiGetWizardPage

mod strings;
mod text71;
mod paths75;
mod txt98;
mod dev110;
pub use dev110::ShouldDeviceBeExcluded;
// @exports ShouldDeviceBeExcluded
pub use txt98::*;
// @exports pSetupAppendStringToMultiSz AppendStringToMultiSz ReadAsciiOrUnicodeTextFile DestroyTextFileReadBuffer GetCurrentDriverSigningPolicy
// @exports InfIsFromOemLocation pSetupDirectoryIdToPath pSetupGetOsLoaderDriveAndPath pSetupGetVersionDatum
pub use paths75::{InfIsFromOemLocation, pSetupDirectoryIdToPath, pSetupGetOsLoaderDriveAndPath, pSetupGetVersionDatum};
pub use text71::{DelimStringToMultiSz, FreeStringArray, LookUpStringInTable, MultiSzFromSearchControl};
// @exports DelimStringToMultiSz FreeStringArray LookUpStringInTable MultiSzFromSearchControl
mod retail;
pub use retail::*;
// @exports pSetupStringTableEnum StringTableEnum DriverStoreEnumDriverPackageW DriverStoreEnumDriverPackageA
// @exports QueryMultiSzValueToArray SetArrayToMultiSzValue RetrieveServiceConfig
pub use strings::*;
// @exports StringTableInitialize StringTableInitializeEx StringTableDuplicate StringTableDestroy
// @exports StringTableAddString StringTableAddStringEx StringTableLookUpString StringTableLookUpStringEx
// @exports StringTableGetExtraData StringTableSetExtraData StringTableStringFromId StringTableStringFromIdEx StringTableTrim
// @exports pSetupStringTableInitialize pSetupStringTableInitializeEx pSetupStringTableDuplicate pSetupStringTableDestroy
// @exports pSetupStringTableAddString pSetupStringTableAddStringEx pSetupStringTableLookUpString pSetupStringTableLookUpStringEx
// @exports pSetupStringTableGetExtraData pSetupStringTableSetExtraData
// @exports MyMalloc MyRealloc MyFree pSetupMalloc pSetupRealloc pSetupFree
// @exports DuplicateString MultiByteToUnicode UnicodeToMultiByte CaptureStringArg CaptureAndConvertAnsiArg
// @exports SetupGetNonInteractiveMode SetupSetNonInteractiveMode

mod file_sections;
mod diskspace;
pub use diskspace::*;
// @exports SetupCreateDiskSpaceListA SetupCreateDiskSpaceListW SetupDestroyDiskSpaceList
// @exports SetupDuplicateDiskSpaceListA SetupDuplicateDiskSpaceListW
// @exports SetupAddToDiskSpaceListA SetupAddToDiskSpaceListW
// @exports SetupQueryDrivesInDiskSpaceListA SetupQueryDrivesInDiskSpaceListW
// @exports SetupQuerySpaceRequiredOnDriveA SetupQuerySpaceRequiredOnDriveW
// @exports SetupAdjustDiskSpaceListA SetupAdjustDiskSpaceListW
// @exports SetupRemoveFromDiskSpaceListA SetupRemoveFromDiskSpaceListW

// @exports SetupAddSectionToDiskSpaceListA SetupAddSectionToDiskSpaceListW
// @exports SetupRemoveSectionFromDiskSpaceListA SetupRemoveSectionFromDiskSpaceListW
// @exports SetupAddInstallSectionToDiskSpaceListA SetupAddInstallSectionToDiskSpaceListW
// @exports SetupRemoveInstallSectionFromDiskSpaceListA SetupRemoveInstallSectionFromDiskSpaceListW

mod read_only;
pub use read_only::*;
// @exports FileExists QueryRegistryValue OpenAndMapFileForRead UnmapAndCloseFile

mod queue;
pub use queue::*;
// @exports SetupOpenFileQueue SetupCloseFileQueue SetupGetFileQueueCount SetupGetFileQueueFlags SetupSetFileQueueFlags
// @exports SetupInstallFileA SetupInstallFileW SetupInstallFileExA SetupInstallFileExW
// @exports SetupCopyErrorA SetupCopyErrorW SetupDeleteErrorA SetupDeleteErrorW SetupRenameErrorA SetupRenameErrorW
// @exports SetupSetFileQueueAlternatePlatformA SetupSetFileQueueAlternatePlatformW SetupPromptReboot
// @exports pSetupGetQueueFlags pSetupSetQueueFlags
// @exports SetupQueueCopyA SetupQueueCopyW SetupQueueCopyIndirectA SetupQueueCopyIndirectW
// @exports SetupQueueDeleteA SetupQueueDeleteW SetupQueueRenameA SetupQueueRenameW
// @exports SetupScanFileQueue SetupScanFileQueueA SetupScanFileQueueW
// @exports SetupGetBackupInformationA SetupGetBackupInformationW
// @exports SetupQueueDefaultCopyA SetupQueueDefaultCopyW SetupQueueCopySectionA SetupQueueCopySectionW
// @exports SetupQueueDeleteSectionA SetupQueueDeleteSectionW SetupQueueRenameSectionA SetupQueueRenameSectionW
// @exports SetupInstallFilesFromInfSectionA SetupInstallFilesFromInfSectionW
// @exports SetupInitDefaultQueueCallback SetupInitDefaultQueueCallbackEx SetupTermDefaultQueueCallback
// @exports SetupCommitFileQueue SetupCommitFileQueueA SetupCommitFileQueueW
// @exports SetupDefaultQueueCallback SetupDefaultQueueCallbackA SetupDefaultQueueCallbackW
// @exports SetupSetPlatformPathOverrideA SetupSetPlatformPathOverrideW SetupSetDirectoryIdExA SetupSetDirectoryIdExW

pub(super) mod staged;

mod compression;
pub use compression::*;
// @exports SetupGetFileCompressionInfoA SetupGetFileCompressionInfoW SetupGetFileCompressionInfoExA SetupGetFileCompressionInfoExW
// @exports SetupIterateCabinetA SetupIterateCabinetW
// @exports SetupDecompressOrCopyFileA SetupDecompressOrCopyFileW

mod source_list;
pub use source_list::*;
// @exports SetupSetSourceListA SetupSetSourceListW SetupCancelTemporarySourceList
// @exports SetupAddToSourceListA SetupAddToSourceListW SetupRemoveFromSourceListA SetupRemoveFromSourceListW
// @exports SetupQuerySourceListA SetupQuerySourceListW SetupFreeSourceListA SetupFreeSourceListW
// @exports SetupPromptForDiskA SetupPromptForDiskW

pub use inf::file_log::{
    SetupLogFileA, SetupLogFileW, SetupRemoveFileLogEntryA, SetupRemoveFileLogEntryW,
    SetupInitializeFileLogA, SetupInitializeFileLogW, SetupQueryFileLogA, SetupQueryFileLogW,
    SetupTerminateFileLog,
};
// @exports SetupLogFileA SetupLogFileW SetupRemoveFileLogEntryA SetupRemoveFileLogEntryW
// @exports SetupInitializeFileLogA SetupInitializeFileLogW SetupQueryFileLogA SetupQueryFileLogW SetupTerminateFileLog

mod inf;
pub use inf::actions::{
    InstallHinfSection, InstallHinfSectionA, InstallHinfSectionW, SetupInstallFromInfSectionA,
    SetupInstallFromInfSectionW, SetupInstallServicesFromInfSectionA,
    SetupInstallServicesFromInfSectionExA, SetupInstallServicesFromInfSectionExW,
    SetupInstallServicesFromInfSectionW,
};
// @exports InstallHinfSection InstallHinfSectionA InstallHinfSectionW
// @exports SetupInstallFromInfSectionA SetupInstallFromInfSectionW
// @exports SetupInstallServicesFromInfSectionA SetupInstallServicesFromInfSectionW
// @exports SetupInstallServicesFromInfSectionExA SetupInstallServicesFromInfSectionExW

pub use inf::{
    SetupCloseInfFile, SetupDiGetActualSectionToInstallA, SetupDiGetActualSectionToInstallExA,
    SetupDiGetActualSectionToInstallExW, SetupDiGetActualSectionToInstallW, SetupDiGetINFClassA,
    SetupDiGetINFClassW, SetupEnumInfSectionsA, SetupEnumInfSectionsW, SetupFindFirstLineA, SetupFindFirstLineW,
    SetupFindNextLine, SetupFindNextMatchLineA, SetupFindNextMatchLineW, SetupGetBinaryField, SetupGetFieldCount,
    SetupGetInfFileListA, SetupGetInfFileListW, SetupGetInfInformationA, SetupGetInfInformationW,
    SetupGetInfSections, SetupGetIntField, SetupGetLineByIndexA, SetupGetLineByIndexW, SetupGetLineCountA, SetupGetLineCountW,
    SetupGetLineTextA, SetupGetLineTextW, SetupGetMultiSzFieldA, SetupGetMultiSzFieldW,
    SetupGetSourceFileLocationA, SetupGetSourceFileLocationW, SetupGetSourceFileSizeA, SetupGetSourceFileSizeW,
    SetupGetSourceInfoA, SetupGetSourceInfoW, SetupGetStringFieldA, SetupGetStringFieldW, SetupGetTargetPathA,
    SetupGetTargetPathW, SetupOpenAppendInfFileA, SetupOpenAppendInfFileW, SetupOpenInfFileA, SetupOpenInfFileW,
    SetupOpenMasterInf, SetupQueryInfFileInformationA, SetupQueryInfFileInformationW,
    SetupQueryInfOriginalFileInformationA, SetupQueryInfOriginalFileInformationW,
    SetupQueryInfVersionInformationA, SetupQueryInfVersionInformationW, SetupSetDirectoryIdA,
    SetupSetDirectoryIdW, pSetupGetField,
};
// @exports SetupCloseInfFile SetupDiGetActualSectionToInstallA SetupDiGetActualSectionToInstallExA
// @exports SetupDiGetActualSectionToInstallExW SetupDiGetActualSectionToInstallW SetupDiGetINFClassA
// @exports SetupDiGetINFClassW SetupEnumInfSectionsA SetupEnumInfSectionsW SetupFindFirstLineA
// @exports SetupFindFirstLineW SetupFindNextLine SetupFindNextMatchLineA SetupFindNextMatchLineW
// @exports SetupGetBinaryField SetupGetFieldCount SetupGetInfFileListA SetupGetInfFileListW
// @exports SetupGetInfInformationA SetupGetInfInformationW SetupGetInfSections SetupGetIntField SetupGetLineByIndexA
// @exports SetupGetLineByIndexW SetupGetLineCountA SetupGetLineCountW SetupGetLineTextA SetupGetLineTextW
// @exports SetupGetMultiSzFieldA SetupGetMultiSzFieldW SetupGetSourceFileLocationA SetupGetSourceFileLocationW
// @exports SetupGetSourceFileSizeA SetupGetSourceFileSizeW SetupGetSourceInfoA SetupGetSourceInfoW
// @exports SetupGetStringFieldA SetupGetStringFieldW SetupGetTargetPathA SetupGetTargetPathW
// @exports SetupOpenAppendInfFileA SetupOpenAppendInfFileW SetupOpenInfFileA SetupOpenInfFileW
// @exports SetupOpenMasterInf SetupQueryInfFileInformationA SetupQueryInfFileInformationW
// @exports SetupQueryInfOriginalFileInformationA SetupQueryInfOriginalFileInformationW
// @exports SetupQueryInfVersionInformationA SetupQueryInfVersionInformationW SetupSetDirectoryIdA
// @exports SetupSetDirectoryIdW pSetupGetField

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::backend::{self, Backend};
    use crate::audio::com::{CLSID_MMDeviceEnumerator, IID_IMMDeviceEnumerator};
    use crate::audio::propsys::{PKEY_Device_ContainerId, PROPERTYKEY, VT_CLSID};
    use crate::misc::ole32::{CoCreateInstance, PropVariantClear, StringFromGUID2};

    struct FakeDualSenseGuard(u64);
    impl Drop for FakeDualSenseGuard {
        fn drop(&mut self) {
            hid::device_removed(self.0);
        }
    }

    #[test]
    fn setup_class_name_lookup_counts_guids_and_accepts_unaligned_outputs() {
        unsafe {
            let mut buf = [0xcc_u8; 22];
            let required = buf.as_mut_ptr().add(1).cast::<u32>();
            let guid = buf.as_mut_ptr().add(5);
            let name = b"hidCLASS\0".as_ptr();
            assert_eq!(SetupDiClassGuidsFromNameA(name, std::ptr::null_mut(), 0, required), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(required.read_unaligned(), 1);
            assert_eq!(SetupDiClassGuidsFromNameA(name, guid, 1, required), TRUE);
            assert_eq!(&buf[5..21], &GUID_HIDCLASS);
            let wide = crate::strings::to_wide_z("Display");
            assert_eq!(SetupDiClassGuidsFromNameW(wide.as_ptr(), guid, 1, required), TRUE);
            assert_eq!(&buf[5..21], &GUID_DEVCLASS_DISPLAY);
            assert_eq!(SetupDiClassGuidsFromNameA(b"absent\0".as_ptr(), guid, 1, required), TRUE);
            assert_eq!(required.read_unaligned(), 0);
            assert_eq!(&buf[5..21], &GUID_DEVCLASS_DISPLAY);
            assert_eq!((buf[0], buf[21]), (0xcc, 0xcc));
            assert_eq!(SetupDiClassGuidsFromNameA(name, guid, 1, std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn setupdi_clears_last_error_on_success_and_reports_product_desc() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _backend = hid::tests::preserve_backend();
        hid::tests::install_fake_dualsense(0xD5_0099);
        let _ds = FakeDualSenseGuard(0xD5_0099);
        unsafe {
            let set = SetupDiGetClassDevsW(GUID_DEVINTERFACE_HID.as_ptr(), std::ptr::null(), std::ptr::null_mut(), 0x12);
            assert!(!set.is_null());
            let mut i = 0u32;
            let mut checked = false;
            loop {
                let mut dd = [0u8; 32];
                dd[0] = 32;
                // Poison LastError before calling SetupDiEnumDeviceInfo & SetupDiGetDeviceRegistryPropertyW.
                crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
                if SetupDiEnumDeviceInfo(set, i, dd.as_mut_ptr()) == FALSE {
                    break;
                }
                assert_eq!(crate::teb::last_error(), 0, "SetupDiEnumDeviceInfo must clear stale LastError on success");

                let mut ty = 0u32;
                let mut req = 0u32;
                assert_eq!(
                    SetupDiGetDeviceRegistryPropertyW(set, dd.as_ptr(), 0x00, &mut ty, std::ptr::null_mut(), 0, &mut req),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);

                let mut buf = vec![0u8; req as usize];
                assert_eq!(
                    SetupDiGetDeviceRegistryPropertyW(set, dd.as_ptr(), 0x00, &mut ty, buf.as_mut_ptr(), req, &mut req),
                    TRUE
                );
                assert_eq!(
                    crate::teb::last_error(),
                    0,
                    "SetupDiGetDeviceRegistryPropertyW must clear stale LastError on success"
                );
                let w: Vec<u16> = buf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
                let desc = String::from_utf16(&w).unwrap();
                if desc.contains("Wireless Controller") || desc.contains("DualSense") {
                    checked = true;
                    break;
                }
                i += 1;
            }
            assert!(checked, "SPDRP_DEVICEDESC should report device product string");
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }

    #[test]
    fn enumerates_hid_devices_like_windows() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _backend = hid::tests::preserve_backend();
        hid::tests::install_fake_dualsense(0xD5_0002);
        let _ds = FakeDualSenseGuard(0xD5_0002);
        unsafe {
            let set = SetupDiGetClassDevsW(GUID_DEVINTERFACE_HID.as_ptr(), std::ptr::null(), std::ptr::null_mut(), 0x12);
            assert!(!set.is_null());
            let mut found = None;
            let mut i = 0;
            loop {
                let mut ifd = [0u8; 32];
                ifd[0] = 32;
                if SetupDiEnumDeviceInterfaces(set, std::ptr::null(), GUID_DEVINTERFACE_HID.as_ptr(), i, ifd.as_mut_ptr()) == FALSE {
                    assert_eq!(crate::teb::last_error(), ERROR_NO_MORE_ITEMS);
                    break;
                }
                let mut need = 0u32;
                assert_eq!(SetupDiGetDeviceInterfaceDetailW(set, ifd.as_ptr(), std::ptr::null_mut(), 0, &mut need, std::ptr::null_mut()), FALSE);
                assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
                let mut detail = vec![0u8; need as usize];
                detail[0] = 8;
                assert_eq!(SetupDiGetDeviceInterfaceDetailW(set, ifd.as_ptr(), detail.as_mut_ptr(), need, &mut need, std::ptr::null_mut()), TRUE);
                let wpath: Vec<u16> = detail[4..].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
                let path = String::from_utf16(&wpath).unwrap();
                if path.contains("vid_054c&pid_0ce6") {
                    // Device i, same index: container ID property.
                    let mut dd = [0u8; 32];
                    dd[0] = 32;
                    assert_eq!(SetupDiEnumDeviceInfo(set, i, dd.as_mut_ptr()), TRUE);
                    let mut buf = [0u8; 0x2000];
                    let (mut ty, mut got) = (0u32, 0u32);
                    assert_eq!(SetupDiGetDeviceRegistryPropertyW(set, dd.as_ptr(), SPDRP_BASE_CONTAINERID, &mut ty, buf.as_mut_ptr(), 0x2000, &mut got), TRUE);
                    assert_eq!(ty, REG_SZ);
                    assert_eq!(got, 39 * 2, "\"{{8-4-4-4-12}}\" + NUL");
                    found = Some(path);
                }
                i += 1;
            }
            let path = found.expect("fake DualSense enumerated");
            assert!(path.starts_with("\\\\?\\hid#vid_054c&pid_0ce6#"));
            assert!(path.ends_with("#{4d1e55b2-f16f-11cf-88cb-001111000030}"));
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), FALSE);
            // Other classes: valid but empty.
            let other = [0x11u8; 16];
            let set = SetupDiGetClassDevsW(other.as_ptr(), std::ptr::null(), std::ptr::null_mut(), 0x12);
            let mut ifd = [0u8; 32];
            ifd[0] = 32;
            assert_eq!(SetupDiEnumDeviceInterfaces(set, std::ptr::null(), other.as_ptr(), 0, ifd.as_mut_ptr()), FALSE);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }

    #[test]
    fn dualsense_usb_container_id_pairs_setupapi_and_mmdevapi() {
        // Strict lock order: TEST_SERIAL first, audio_test_lock second.
        let _hid_guard = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _audio_guard = crate::audio::audio_test_lock();
        backend::force_backend(Some(Backend::Null));
        backend::force_output_devices(Some(vec![backend::null_device(), backend::dualsense_usb_device(0)]));

        let _backend = hid::tests::preserve_backend();
        hid::tests::install_fake_dualsense(0xD5_0042);
        let _ds = FakeDualSenseGuard(0xD5_0042);

        unsafe {
            // 1. SetupAPI side: SPDRP_BASE_CONTAINERID (W + A) and DEVPKEY_Device_ContainerId.
            let set = SetupDiGetClassDevsW(GUID_DEVINTERFACE_HID.as_ptr(), std::ptr::null(), std::ptr::null_mut(), 0x12);
            assert!(!set.is_null());

            let mut setup_cid_w = None;
            let mut setup_cid_a = None;
            let mut setup_devprop_guid = None;

            let mut i = 0u32;
            loop {
                let mut ifd = [0u8; 32];
                ifd[0] = 32;
                if SetupDiEnumDeviceInterfaces(set, std::ptr::null(), GUID_DEVINTERFACE_HID.as_ptr(), i, ifd.as_mut_ptr()) == FALSE {
                    break;
                }
                let mut need = 0u32;
                let _ = SetupDiGetDeviceInterfaceDetailW(set, ifd.as_ptr(), std::ptr::null_mut(), 0, &mut need, std::ptr::null_mut());
                let mut detail = vec![0u8; need as usize];
                detail[0] = 8;
                assert_eq!(SetupDiGetDeviceInterfaceDetailW(set, ifd.as_ptr(), detail.as_mut_ptr(), need, &mut need, std::ptr::null_mut()), TRUE);
                let wpath: Vec<u16> = detail[4..].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
                let path = String::from_utf16(&wpath).unwrap();
                if path.contains("vid_054c&pid_0ce6") {
                    let mut dd = [0u8; 32];
                    dd[0] = 32;
                    assert_eq!(SetupDiEnumDeviceInfo(set, i, dd.as_mut_ptr()), TRUE);

                    // SPDRP_BASE_CONTAINERID (W): size probe -> ERROR_INSUFFICIENT_BUFFER, then read.
                    let (mut ty, mut req) = (0u32, 0u32);
                    assert_eq!(
                        SetupDiGetDeviceRegistryPropertyW(set, dd.as_ptr(), SPDRP_BASE_CONTAINERID, &mut ty, std::ptr::null_mut(), 0, &mut req),
                        FALSE
                    );
                    assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
                    assert_eq!(ty, REG_SZ);
                    assert_eq!(req, 39 * 2);
                    let mut wbuf = vec![0u8; req as usize];
                    assert_eq!(
                        SetupDiGetDeviceRegistryPropertyW(set, dd.as_ptr(), SPDRP_BASE_CONTAINERID, &mut ty, wbuf.as_mut_ptr(), req, &mut req),
                        TRUE
                    );
                    let wide_chars: Vec<u16> = wbuf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
                    setup_cid_w = Some(String::from_utf16(&wide_chars).unwrap());

                    // SPDRP_BASE_CONTAINERID (A): Windows returns UTF-16LE bytes even from the ANSI API.
                    let (mut tya, mut reqa) = (0u32, 0u32);
                    assert_eq!(
                        SetupDiGetDeviceRegistryPropertyA(set, dd.as_ptr(), SPDRP_BASE_CONTAINERID, &mut tya, std::ptr::null_mut(), 0, &mut reqa),
                        FALSE
                    );
                    assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
                    assert_eq!(tya, REG_SZ);
                    assert_eq!(reqa, 39 * 2);
                    let mut abuf = vec![0u8; reqa as usize];
                    assert_eq!(
                        SetupDiGetDeviceRegistryPropertyA(set, dd.as_ptr(), SPDRP_BASE_CONTAINERID, &mut tya, abuf.as_mut_ptr(), reqa, &mut reqa),
                        TRUE
                    );
                    let wide_a: Vec<u16> = abuf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
                    setup_cid_a = Some(String::from_utf16(&wide_a).unwrap());

                    // SetupDiGetDevicePropertyW(DEVPKEY_Device_ContainerId): DEVPROP_TYPE_GUID (13).
                    let mut key_bytes = [0u8; 20];
                    key_bytes[0..16].copy_from_slice(&DEVPKEY_DEVICE_CONTAINERID_FMTID);
                    key_bytes[16..20].copy_from_slice(&DEVPKEY_DEVICE_CONTAINERID_PID.to_le_bytes());
                    let (mut pty, mut preq) = (0u32, 0u32);
                    assert_eq!(
                        SetupDiGetDevicePropertyW(set, dd.as_ptr(), key_bytes.as_ptr(), &mut pty, std::ptr::null_mut(), 0, &mut preq, 0),
                        FALSE
                    );
                    assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
                    assert_eq!(pty, DEVPROP_TYPE_GUID);
                    assert_eq!(preq, 16);
                    let mut gbuf = [0u8; 16];
                    assert_eq!(
                        SetupDiGetDevicePropertyW(set, dd.as_ptr(), key_bytes.as_ptr(), &mut pty, gbuf.as_mut_ptr(), 16, &mut preq, 0),
                        TRUE
                    );
                    setup_devprop_guid = Some(gbuf);

                    // Unknown DEVPKEY -> ERROR_NOT_FOUND.
                    let mut bad_key = [0u8; 20];
                    bad_key[16..20].copy_from_slice(&99u32.to_le_bytes());
                    assert_eq!(
                        SetupDiGetDevicePropertyW(set, dd.as_ptr(), bad_key.as_ptr(), &mut pty, gbuf.as_mut_ptr(), 16, &mut preq, 0),
                        FALSE
                    );
                    assert_eq!(crate::teb::last_error(), ERROR_NOT_FOUND);
                    break;
                }
                i += 1;
            }
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);

            let setup_cid_w = setup_cid_w.expect("DualSense SPDRP_BASE_CONTAINERID W");
            let setup_cid_a = setup_cid_a.expect("DualSense SPDRP_BASE_CONTAINERID A");
            let setup_devprop_guid = setup_devprop_guid.expect("DualSense DEVPKEY_Device_ContainerId");
            assert_eq!(setup_cid_w, setup_cid_a);
            assert_eq!(setup_cid_w, format_guid(&dualsense_usb_container_id(0)));
            let mut devprop_str_w = [0u16; 64];
            assert_eq!(StringFromGUID2(setup_devprop_guid.as_ptr(), devprop_str_w.as_mut_ptr(), 64), 39);
            let devprop_str = String::from_utf16_lossy(&devprop_str_w[..38]);
            assert_eq!(devprop_str, setup_cid_w);

            // 2. MMDevAPI side: EnumAudioEndpoints(eRender) -> IPropertyStore::GetValue(PKEY_Device_ContainerId).
            type P = *mut c_void;
            let slot = |obj: P, idx: usize| -> usize { *(*(obj as *const *const usize)).add(idx) };
            let mut enum_obj: P = std::ptr::null_mut();
            assert_eq!(
                CoCreateInstance(
                    &CLSID_MMDeviceEnumerator as *const GUID as *const u8,
                    std::ptr::null_mut(),
                    0x17,
                    &IID_IMMDeviceEnumerator as *const GUID as *const u8,
                    &mut enum_obj,
                ),
                S_OK
            );
            let enum_ep: unsafe extern "win64" fn(P, u32, u32, *mut P) -> HRESULT = std::mem::transmute(slot(enum_obj, 3));
            let mut coll: P = std::ptr::null_mut();
            assert_eq!(enum_ep(enum_obj, 0 /* eRender */, 0xF, &mut coll), S_OK);
            let get_count: unsafe extern "win64" fn(P, *mut u32) -> HRESULT = std::mem::transmute(slot(coll, 3));
            let get_item: unsafe extern "win64" fn(P, u32, *mut P) -> HRESULT = std::mem::transmute(slot(coll, 4));
            let mut count = 0u32;
            assert_eq!(get_count(coll, &mut count), S_OK);
            assert_eq!(count, 2);

            let mut matched_audio_cid = None;
            for idx in 0..count {
                let mut dev: P = std::ptr::null_mut();
                assert_eq!(get_item(coll, idx, &mut dev), S_OK);
                let open_ps: unsafe extern "win64" fn(P, u32, *mut P) -> HRESULT = std::mem::transmute(slot(dev, 4));
                let mut ps: P = std::ptr::null_mut();
                assert_eq!(open_ps(dev, 0, &mut ps), S_OK);
                let get_val: unsafe extern "win64" fn(P, *const PROPERTYKEY, *mut u8) -> HRESULT = std::mem::transmute(slot(ps, 5));
                let mut pv = [0u8; 24];
                assert_eq!(get_val(ps, &PKEY_Device_ContainerId, pv.as_mut_ptr()), S_OK);
                assert_eq!(u16::from_le_bytes([pv[0], pv[1]]), VT_CLSID);
                let puuid = usize::from_le_bytes(pv[8..16].try_into().unwrap()) as *const u8;
                assert!(!puuid.is_null());
                let mut audio_guid_bytes = [0u8; 16];
                std::ptr::copy_nonoverlapping(puuid, audio_guid_bytes.as_mut_ptr(), 16);
                let mut audio_str_w = [0u16; 64];
                assert_eq!(StringFromGUID2(puuid, audio_str_w.as_mut_ptr(), 64), 39);
                let audio_cid = String::from_utf16_lossy(&audio_str_w[..38]);
                assert_eq!(PropVariantClear(pv.as_mut_ptr()), S_OK);
                if audio_cid == setup_cid_w {
                    assert_eq!(audio_guid_bytes, setup_devprop_guid);
                    matched_audio_cid = Some(audio_cid);
                }
                let rel_ps: unsafe extern "win64" fn(P) -> u32 = std::mem::transmute(slot(ps, 2));
                rel_ps(ps);
                let rel_dev: unsafe extern "win64" fn(P) -> u32 = std::mem::transmute(slot(dev, 2));
                rel_dev(dev);
            }
            assert_eq!(matched_audio_cid.as_deref(), Some(setup_cid_w.as_str()));

            let rel_coll: unsafe extern "win64" fn(P) -> u32 = std::mem::transmute(slot(coll, 2));
            rel_coll(coll);
            let rel_enum: unsafe extern "win64" fn(P) -> u32 = std::mem::transmute(slot(enum_obj, 2));
            rel_enum(enum_obj);
        }
    }

    #[test]
    fn open_device_interface_and_get_interface_property_w() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _backend = hid::tests::preserve_backend();
        hid::tests::install_fake_dualsense(0xD5_0099);
        let _ds = FakeDualSenseGuard(0xD5_0099);
        unsafe {
            let ds_path = hid::devices()
                .into_iter()
                .find(|d| d.desc.id == 0xD5_0099)
                .expect("fake DualSense installed")
                .path
                .clone();
            let ds_path_upper = crate::strings::to_wide_z(&ds_path.to_ascii_uppercase());

            // Start with an empty device set (unrelated class), then open interface into it.
            let other_guid = [0x22u8; 16];
            let set = SetupDiGetClassDevsW(other_guid.as_ptr(), std::ptr::null(), std::ptr::null_mut(), DIGCF_DEVICEINTERFACE);
            assert!(!set.is_null());

            // DIODI_NO_ADD fails when interface is not yet in the set.
            let mut ifd = [0u8; 32];
            ifd[0] = 32;
            assert_eq!(SetupDiOpenDeviceInterfaceW(set, ds_path_upper.as_ptr(), DIODI_NO_ADD, ifd.as_mut_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_SUCH_DEVICE_INTERFACE);

            // Default open adds and populates SP_DEVICE_INTERFACE_DATA.
            assert_eq!(SetupDiOpenDeviceInterfaceW(set, ds_path_upper.as_ptr(), 0, ifd.as_mut_ptr()), TRUE);
            assert_eq!(&ifd[4..20], &GUID_DEVINTERFACE_HID);

            // DEVPKEY_DeviceInterface_Enabled -> DEVPROP_TYPE_BOOLEAN (0xFF).
            let mut key_en = [0u8; 20];
            key_en[0..16].copy_from_slice(&DEVPKEY_DEVICEINTERFACE_FMTID);
            key_en[16..20].copy_from_slice(&DEVPKEY_DEVICEINTERFACE_ENABLED_PID.to_le_bytes());
            let (mut ty, mut req) = (0u32, 0u32);
            let mut bval = 0u8;
            assert_eq!(
                SetupDiGetDeviceInterfacePropertyW(set, ifd.as_ptr(), key_en.as_ptr(), &mut ty, &mut bval, 1, &mut req, 0),
                TRUE
            );
            assert_eq!(ty, DEVPROP_TYPE_BOOLEAN);
            assert_eq!(req, 1);
            assert_eq!(bval, 0xFF);

            // DEVPKEY_Device_InstanceId -> DEVPROP_TYPE_STRING.
            let mut key_id = [0u8; 20];
            key_id[0..16].copy_from_slice(&DEVPKEY_DEVICE_INSTANCEID_FMTID);
            key_id[16..20].copy_from_slice(&DEVPKEY_DEVICE_INSTANCEID_PID.to_le_bytes());
            assert_eq!(
                SetupDiGetDeviceInterfacePropertyW(set, ifd.as_ptr(), key_id.as_ptr(), &mut ty, std::ptr::null_mut(), 0, &mut req, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(ty, DEVPROP_TYPE_STRING);
            let mut sbuf = vec![0u8; req as usize];
            assert_eq!(
                SetupDiGetDeviceInterfacePropertyW(set, ifd.as_ptr(), key_id.as_ptr(), &mut ty, sbuf.as_mut_ptr(), req, &mut req, 0),
                TRUE
            );
            let inst_str = crate::strings::from_wide(sbuf.as_ptr() as *const u16);
            assert!(inst_str.starts_with("HID\\VID_054C&PID_0CE6\\"));

            // Unknown property -> ERROR_NOT_FOUND.
            let bad_key = [0x99u8; 20];
            assert_eq!(
                SetupDiGetDeviceInterfacePropertyW(set, ifd.as_ptr(), bad_key.as_ptr(), &mut ty, sbuf.as_mut_ptr(), req, &mut req, 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_NOT_FOUND);

            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }

    #[test]
    fn enumerates_pci_display_adapter_and_opens_driver_key() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _backend = hid::tests::preserve_backend();
        hid::tests::install_fake_dualsense(0xD5_00B1);
        let _ds = FakeDualSenseGuard(0xD5_00B1);
        let expected = primary_display_adapter();

        unsafe {
            // 1. SetupDiGetClassDevsW(NULL, L"PCI", NULL, DIGCF_ALLCLASSES): returns only PCI display adapter (excludes HID).
            let pci_w = crate::strings::to_wide_z("PCI");
            let set = SetupDiGetClassDevsW(std::ptr::null(), pci_w.as_ptr(), std::ptr::null_mut(), DIGCF_ALLCLASSES);
            assert!(!set.is_null());

            let mut dd = [0u8; 32];
            dd[0] = 32;
            assert_eq!(SetupDiEnumDeviceInfo(set, 0, dd.as_mut_ptr()), TRUE);
            assert_eq!(&dd[4..20], &GUID_DEVCLASS_DISPLAY);
            assert_eq!(SetupDiEnumDeviceInfo(set, 1, dd.as_mut_ptr()), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NO_MORE_ITEMS);

            // Helper to read REG_SZ / first entry of REG_MULTI_SZ via SetupDiGetDeviceRegistryPropertyW.
            let read_prop = |prop: u32| -> (u32, String) {
                let mut ty = 0u32;
                let mut req = 0u32;
                let mut buf = [0u8; 1024];
                assert_eq!(
                    SetupDiGetDeviceRegistryPropertyW(set, dd.as_ptr(), prop, &mut ty, buf.as_mut_ptr(), buf.len() as u32, &mut req),
                    TRUE
                );
                assert_eq!(crate::teb::last_error(), 0);
                let w: Vec<u16> = buf[..req as usize]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .take_while(|&u| u != 0)
                    .collect();
                (ty, String::from_utf16(&w).unwrap())
            };

            assert_eq!(read_prop(0x07), (REG_SZ, "Display".to_string()));
            assert_eq!(read_prop(0x08), (REG_SZ, DISPLAY_CLASS_GUID_STR.to_string()));
            assert_eq!(read_prop(0x09), (REG_SZ, DISPLAY_DRIVER_KEY_STR.to_string()));
            assert_eq!(read_prop(0x00), (REG_SZ, expected.name.clone()));
            assert_eq!(read_prop(0x0C), (REG_SZ, expected.name.clone()));
            assert_eq!(read_prop(0x16), (REG_SZ, "PCI".to_string()));
            assert_eq!(read_prop(0x01), (REG_MULTI_SZ, expected.pci_id.clone()));
            assert_eq!(read_prop(SPDRP_BASE_CONTAINERID), (REG_SZ, format_guid(&INTERNAL_CONTAINER_GUID)));

            // Instance ID matches PCI\VEN_...
            let mut inst_w = [0u16; 256];
            let mut req_ch = 0u32;
            assert_eq!(
                SetupDiGetDeviceInstanceIdW(set, dd.as_ptr(), inst_w.as_mut_ptr(), inst_w.len() as u32, &mut req_ch),
                TRUE
            );
            assert_eq!(crate::strings::from_wide(inst_w.as_ptr()), expected.instance_id);

            // SetupDiOpenDevRegKey(..., DIREG_DRV, ...) opens the seeded display driver registry key.
            let hkey = SetupDiOpenDevRegKey(set, dd.as_ptr(), 1, 0, DIREG_DRV, 0x20019);
            assert_ne!(hkey, INVALID_HANDLE_VALUE);
            let val_name = crate::strings::to_wide_z("DriverVersion");
            let mut rty = 0u32;
            let mut rbuf = [0u8; 128];
            let mut rlen = rbuf.len() as u32;
            assert_eq!(
                crate::advapi32::RegQueryValueExW(hkey, val_name.as_ptr(), std::ptr::null_mut(), &mut rty, rbuf.as_mut_ptr(), &mut rlen),
                0
            );
            assert_eq!(
                crate::strings::from_wide(rbuf.as_ptr() as *const u16),
                crate::dxgi::adapter::UMD_DRIVER_VERSION_STR
            );
            assert_eq!(crate::advapi32::RegCloseKey(hkey), 0);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);

            // 2. SetupDiGetClassDevsA(NULL, "PCI", NULL, DIGCF_ALLCLASSES) & GUID_DEVINTERFACE_DISPLAY_ADAPTER.
            let set_a = SetupDiGetClassDevsA(std::ptr::null(), b"PCI\0".as_ptr(), std::ptr::null_mut(), DIGCF_ALLCLASSES);
            assert!(!set_a.is_null());
            let mut dd_a = [0u8; 32];
            dd_a[0] = 32;
            assert_eq!(SetupDiEnumDeviceInfo(set_a, 0, dd_a.as_mut_ptr()), TRUE);
            let mut ifd = [0u8; 32];
            ifd[0] = 32;
            assert_eq!(
                SetupDiEnumDeviceInterfaces(set_a, std::ptr::null(), GUID_DEVINTERFACE_DISPLAY_ADAPTER.as_ptr(), 0, ifd.as_mut_ptr()),
                TRUE
            );
            let mut need = 0u32;
            assert_eq!(
                SetupDiGetDeviceInterfaceDetailW(set_a, ifd.as_ptr(), std::ptr::null_mut(), 0, &mut need, std::ptr::null_mut()),
                FALSE
            );
            let mut detail = vec![0u8; need as usize];
            detail[0] = 8;
            assert_eq!(
                SetupDiGetDeviceInterfaceDetailW(set_a, ifd.as_ptr(), detail.as_mut_ptr(), need, &mut need, std::ptr::null_mut()),
                TRUE
            );
            let wpath: Vec<u16> = detail[4..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
            assert_eq!(String::from_utf16(&wpath).unwrap(), expected.interface_path);
            assert_eq!(SetupDiDestroyDeviceInfoList(set_a), TRUE);

            // 3. EnumDisplayDevicesW reports matching GPU name and PCI hardware ID.
            let mut disp_dev = [0u8; 840];
            std::ptr::write_unaligned(disp_dev.as_mut_ptr() as *mut u32, 840u32);
            assert_eq!(
                crate::user32::monitor::EnumDisplayDevicesW(std::ptr::null(), 0, disp_dev.as_mut_ptr(), 0),
                TRUE
            );
            let dev_str = crate::strings::from_wide(disp_dev.as_ptr().add(68) as *const u16);
            let dev_id = crate::strings::from_wide(disp_dev.as_ptr().add(328) as *const u16);
            assert_eq!(dev_str, expected.name);
            assert_eq!(dev_id, expected.pci_id);
        }
    }

    #[test]
    fn filtered_hid_snapshot_preserves_instance_id_and_dualsense_slot() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _backend = hid::tests::preserve_backend();
        hid::tests::install_fake_dualsense(0xD5_00C1);
        let _ds1 = FakeDualSenseGuard(0xD5_00C1);
        hid::tests::install_fake_dualsense(0xD5_00C2);
        let _ds2 = FakeDualSenseGuard(0xD5_00C2);

        let all = hid_entries_with_identity(hid::devices());
        let second = all
            .iter()
            .find(|e| matches!(e, DevEntry::Hid { dev, .. } if dev.desc.id == 0xD5_00C2))
            .expect("second fake DualSense present");
        let (expected_inst_id, expected_dev_inst, expected_slot, expected_path) = match second {
            DevEntry::Hid { dev, hid_index, dualsense_slot } => {
                assert!(*hid_index >= 1, "second DualSense must have nonzero hid_index");
                assert!(*dualsense_slot >= 1, "second USB DualSense must have nonzero slot");
                (second.instance_id(), dev.inst, *dualsense_slot, dev.path.clone())
            }
            DevEntry::Display(_) | DevEntry::Root | DevEntry::Guest(..) => unreachable!(),
        };
        let expected_cid = dualsense_usb_container_id(expected_slot);
        let expected_cid_bytes = guid_to_bytes(&expected_cid);
        let expected_cid_str = format_guid(&expected_cid);

        unsafe {
            // Confirm CM_Get_DevNode_PropertyW agrees on the second DualSense's container ID.
            let mut key_cid = [0u8; 20];
            key_cid[0..16].copy_from_slice(&DEVPKEY_DEVICE_CONTAINERID_FMTID);
            key_cid[16..20].copy_from_slice(&DEVPKEY_DEVICE_CONTAINERID_PID.to_le_bytes());
            let mut cm_ty = 0u32;
            let mut cm_buf = [0u8; 16];
            let mut cm_len = 16u32;
            assert_eq!(
                CM_Get_DevNode_PropertyW(
                    expected_dev_inst,
                    key_cid.as_ptr(),
                    &mut cm_ty,
                    cm_buf.as_mut_ptr(),
                    &mut cm_len,
                    0
                ),
                0
            );
            assert_eq!(cm_buf, expected_cid_bytes);

            // 1. Instance-ID enumerator filter selects only the second DualSense into index 0.
            let enum_w = crate::strings::to_wide_z(&expected_inst_id);
            let set = SetupDiGetClassDevsW(
                std::ptr::null(),
                enum_w.as_ptr(),
                std::ptr::null_mut(),
                DIGCF_ALLCLASSES,
            );
            assert!(!set.is_null());
            let mut dd = [0u8; 32];
            dd[0] = 32;
            assert_eq!(SetupDiEnumDeviceInfo(set, 0, dd.as_mut_ptr()), TRUE);
            assert_eq!(SetupDiEnumDeviceInfo(set, 1, dd.as_mut_ptr()), FALSE);

            let mut inst_w = [0u16; 256];
            let mut req_ch = 0u32;
            assert_eq!(
                SetupDiGetDeviceInstanceIdW(set, dd.as_ptr(), inst_w.as_mut_ptr(), inst_w.len() as u32, &mut req_ch),
                TRUE
            );
            assert_eq!(crate::strings::from_wide(inst_w.as_ptr()), expected_inst_id);

            let mut inst_a = [0u8; 256];
            assert_eq!(
                SetupDiGetDeviceInstanceIdA(set, dd.as_ptr(), inst_a.as_mut_ptr(), inst_a.len() as u32, &mut req_ch),
                TRUE
            );
            let nul = inst_a.iter().position(|&b| b == 0).unwrap();
            assert_eq!(std::str::from_utf8(&inst_a[..nul]).unwrap(), expected_inst_id);

            let mut pty = 0u32;
            let mut preq = 0u32;
            let mut gbuf = [0u8; 16];
            assert_eq!(
                SetupDiGetDevicePropertyW(set, dd.as_ptr(), key_cid.as_ptr(), &mut pty, gbuf.as_mut_ptr(), 16, &mut preq, 0),
                TRUE
            );
            assert_eq!(gbuf, expected_cid_bytes);

            let mut rty = 0u32;
            let mut rreq = 0u32;
            let mut wbuf = [0u8; 256];
            assert_eq!(
                SetupDiGetDeviceRegistryPropertyW(set, dd.as_ptr(), SPDRP_BASE_CONTAINERID, &mut rty, wbuf.as_mut_ptr(), 256, &mut rreq),
                TRUE
            );
            assert_eq!(crate::strings::from_wide(wbuf.as_ptr() as *const u16), expected_cid_str);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);

            // 2. Opening the second DualSense interface into an empty set also preserves its identity & slot.
            let empty_guid = [0x33u8; 16];
            let set2 = SetupDiGetClassDevsW(empty_guid.as_ptr(), std::ptr::null(), std::ptr::null_mut(), DIGCF_DEVICEINTERFACE);
            let path_w = crate::strings::to_wide_z(&expected_path);
            let mut ifd = [0u8; 32];
            ifd[0] = 32;
            assert_eq!(SetupDiOpenDeviceInterfaceW(set2, path_w.as_ptr(), 0, ifd.as_mut_ptr()), TRUE);

            let mut gbuf2 = [0u8; 16];
            assert_eq!(
                SetupDiGetDeviceInterfacePropertyW(set2, ifd.as_ptr(), key_cid.as_ptr(), &mut pty, gbuf2.as_mut_ptr(), 16, &mut preq, 0),
                TRUE
            );
            assert_eq!(gbuf2, expected_cid_bytes);

            let mut key_id = [0u8; 20];
            key_id[0..16].copy_from_slice(&DEVPKEY_DEVICE_INSTANCEID_FMTID);
            key_id[16..20].copy_from_slice(&DEVPKEY_DEVICE_INSTANCEID_PID.to_le_bytes());
            let mut sbuf = [0u8; 256];
            assert_eq!(
                SetupDiGetDeviceInterfacePropertyW(set2, ifd.as_ptr(), key_id.as_ptr(), &mut pty, sbuf.as_mut_ptr(), 256, &mut preq, 0),
                TRUE
            );
            assert_eq!(crate::strings::from_wide(sbuf.as_ptr() as *const u16), expected_inst_id);
            assert_eq!(SetupDiDestroyDeviceInfoList(set2), TRUE);
        }
    }

    #[test]
    fn setupdi_registry_property_a_returns_utf16_for_base_container_id() {
        let _g = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let set = SetupDiGetClassDevsA(std::ptr::null(), b"PCI\0".as_ptr(), std::ptr::null_mut(), DIGCF_ALLCLASSES);
            assert!(!set.is_null());
            let mut dd = [0u8; 32];
            dd[0] = 32;
            assert_eq!(SetupDiEnumDeviceInfo(set, 0, dd.as_mut_ptr()), TRUE);

            // Regular REG_SZ property (SPDRP_CLASS = 0x07) stays ANSI bytes.
            let mut ty_cls = 0u32;
            let mut req_cls = 0u32;
            let mut cls_buf = [0u8; 64];
            assert_eq!(
                SetupDiGetDeviceRegistryPropertyA(set, dd.as_ptr(), 0x07, &mut ty_cls, cls_buf.as_mut_ptr(), cls_buf.len() as u32, &mut req_cls),
                TRUE
            );
            assert_eq!(ty_cls, REG_SZ);
            assert_eq!(&cls_buf[..req_cls as usize], b"Display\0");

            // SPDRP_BASE_CONTAINERID returns UTF-16LE bytes identically from both A and W APIs.
            let mut ty_a = 0u32;
            let mut req_a = 0u32;
            let mut buf_a = [0u8; 256];
            assert_eq!(
                SetupDiGetDeviceRegistryPropertyA(set, dd.as_ptr(), SPDRP_BASE_CONTAINERID, &mut ty_a, buf_a.as_mut_ptr(), buf_a.len() as u32, &mut req_a),
                TRUE
            );
            let mut ty_w = 0u32;
            let mut req_w = 0u32;
            let mut buf_w = [0u8; 256];
            assert_eq!(
                SetupDiGetDeviceRegistryPropertyW(set, dd.as_ptr(), SPDRP_BASE_CONTAINERID, &mut ty_w, buf_w.as_mut_ptr(), buf_w.len() as u32, &mut req_w),
                TRUE
            );
            assert_eq!(ty_a, REG_SZ);
            assert_eq!(ty_a, ty_w);
            assert_eq!(req_a, req_w);
            assert_eq!(&buf_a[..req_a as usize], &buf_w[..req_w as usize]);
            assert_eq!(
                crate::strings::from_wide(buf_a.as_ptr() as *const u16),
                format_guid(&INTERNAL_CONTAINER_GUID)
            );

            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }
}
