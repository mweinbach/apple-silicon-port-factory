//! Guest-local Bluetooth PnP service instance lookup, BR/LE devnode cleanup,
//! and bulk SDP service enablement for `bluetoothapis.dll`.
//!
//! # Static ABI and behavioral evidence
//! Verified via read-only PE/CodeView/PDB symbol mapping and `llvm-objdump`
//! x86-64 disassembly (zero Microsoft code copied or executed) against three
//! official Microsoft x64 retail `bluetoothapis.dll` builds and exact
//! RSDS-matched `BluetoothApis.pdb` symbols:
//!
//! 1. **Windows 10 RS1 (`10.0.14393.351`)** (SHA-256
//!    `1176b54b454db876de35690cdb83999e84156d0d0981eca5dabd8b99a0fd60eb`,
//!    `BluetoothApis.pdb` `1782341B160E404A8EF83F8C369B06521`):
//!    - `BluetoothGetServicePnpInstance` (ord `#152`, RVA `0x9360..0x9625`):
//!      `(const BLUETOOTH_ADDRESS *pbtAddr, const GUID *pGuidService, DWORD ulInstance,
//!      LPWSTR pszInstanceId, DWORD cchInstanceId, HKEY *phDevKey) -> DWORD`.
//!      Enumerates present `bthenum` devnodes (`DIGCF_PRESENT | DIGCF_ALLCLASSES = 6`),
//!      formats `Bluetooth_UniqueID` as
//!      `{%08lx-%04x-%04x-%02x%02x-%02x%02x%02x%02x%02x%02x}#%04X%08X_%08X`
//!      (RVA `0x19120`), opens each devnode's `Device Parameters` key (`KEY_READ`),
//!      matches `Bluetooth_UniqueID` case-insensitively (`0x7c`-byte buffer), copies
//!      the PnP Device Instance ID (`BTHENUM\<dev>\<inst>`) into `pszInstanceId`,
//!      transfers the open `HKEY` to `*phDevKey` when non-NULL and copy succeeds,
//!      returns `ERROR_INSUFFICIENT_BUFFER` (`122`) if `cchInstanceId` is too small,
//!      and maps `ERROR_NO_MORE_ITEMS` (`0x103`) to `ERROR_SERVICE_NOT_FOUND` (`0x4db` = `1243`).
//!    - `BthpCleanupBRDeviceNode` (ord `#172`, RVA `0xa340..0xa415`):
//!      `(ULONGLONG btAddr) -> void`. Formats
//!      `{00000000-0000-0000-0000-000000000000}#%04x%08x_00000000` (RVA `0x18c00`)
//!      and runs `BthDevnodeSearchAndUninstallEnumerator(L"bthenum", id)` (RVA `0x11d50`),
//!      which enumerates all devnodes (`DIGCF_ALLCLASSES = 4`, present and phantom),
//!      requires `REG_SZ` `Bluetooth_UniqueID` case-insensitive match, and removes
//!      matching devnodes.
//!    - `BthpCleanupLEDeviceNodes` (ord `#175`, RVA `0xa6e0..0xa7da`):
//!      `(ULONGLONG localAddr, ULONGLONG remoteAddr) -> void`. Formats
//!      `Dev_%04x%08x_%04x%08x` (RVA `0x18ba8`, arg1 then arg2) and runs
//!      `BthDevnodeSearchAndUninstallEnumerator` on `BTHLEDevice` (RVA `0x18bd8`)
//!      then `BTHLE` (RVA `0x18bf0`).
//!    - `BthpEnableAllServices` (ord `#177`, RVA `0xaa80..0xacce`):
//!      `(HANDLE hRadio, const BLUETOOTH_DEVICE_INFO *pbdi) -> DWORD`. Enumerates the
//!      device's SDP service records via `BluetoothFindFirstServiceEx`/`Next`/`Close`,
//!      queries `BthpFindPnpInfo(hRadio, pbdi, &pnp, TRUE)`, enables each service's
//!      primary class ID via `BthpSetServiceStateEx(..., BLUETOOTH_SERVICE_ENABLE,
//!      NULL, bCheckServiceGroup=1, bCheckRestriction=0, bForceUninstall=0, bQuiet=1)`,
//!      and for `SerialPortServiceClass_UUID` (`0x1101`) enables by `ulRecordHandle`
//!      and checks `BthpIsIncomingSSPsAllowed(ulClassOfDevice)` (RVA `0x48e4`:
//!      `HKLM\System\CurrentControlSet\Services\BTHPORT\Parameters\Restrictions\COD Major %02x Minor %02x`,
//!      DWORD `DontAddIncomingSPPInWizard`) before calling `FindNextOpenVCOMPort`
//!      and `InstallIncomingComPort`.
//! 2. **Windows 10 2004/22H2 (`10.0.19041.546`)** (SHA-256
//!    `ca8e99e2961492b4a0cea897aa0d4b451fdc4671ace1241395b0ae4558dc5c3a`,
//!    `BluetoothApis.pdb` `D25EAC7EC131E9DDA469B785F1FFB4561`):
//!    - `BluetoothGetServicePnpInstance` (ord `#157`, RVA `0xbd80..0xc0a7`),
//!      `BthpCleanupBRDeviceNode` (ord `#177`, RVA `0xd1e0..0xd2c6`),
//!      `BthpCleanupLEDeviceNodes` (ord `#180`, RVA `0xd5b0..0xd6b7`),
//!      `BthpEnableAllServices` (ord `#181`, RVA `0xd6c0..0xd901`, returns
//!      `ERROR_NOT_FOUND` `0x490` when no services are found).
//! 3. **Windows 11 24H2 (`10.0.26100.712`)** (SHA-256
//!    `79e00b9a9e7831f460b5bd076e9e5a2ea608f46cc333325df88b963b271405e0`,
//!    `BluetoothApis.pdb` `17D7A92BA2356546B4D1757CEC8458BB1`):
//!    - `BluetoothGetServicePnpInstance` (ord `#54`, RVA `0x1b610..0x1b923`),
//!      `BthpCleanupBRDeviceNode` (ord `#84`, RVA `0x1c780..0x1c82b`),
//!      `BthpCleanupLEDeviceNodes` (ord `#87`, RVA `0x1cb30..0x1cbfc`),
//!      `BthpEnableAllServices` (ord `#88`, RVA `0x1cc10..0x1d004`, returns
//!      `ERROR_NOT_FOUND` `0x490` when no services are found).
//!
//! # Scope and limits
//! - Strictly guest-local: reads and updates only the guest HKLM PnP Enum tree
//!   (`HKLM\SYSTEM\CurrentControlSet\Enum\{BTHENUM,BTHLEDevice,BTHLE}`) and
//!   guest `BTHPORT\Parameters\{Devices,LocalServices,ServiceGroups,Restrictions}`
//!   state via `advapi32` and existing `sdp63`/`bt53` helpers.
//! - Never touches host Bluetooth hardware, never executes host commands, never
//!   invokes RPC services, and never fabricates radio handles (non-NULL `hRadio`
//!   returns `ERROR_INVALID_HANDLE`).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;

use crate::advapi32::{
    delete_tree_if_child_string, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW,
};
use crate::kernel32::memory::inaccessible;
use crate::types::{DWORD, FALSE, HANDLE, TRUE, WCHAR};

use super::{
    BluetoothDeviceInfo, BluetoothFindClassIdClose, BluetoothFindFirstClassId,
    BluetoothFindFirstServiceEx, BluetoothFindNextService, BluetoothFindServiceClose,
    BluetoothServiceInfo, BluetoothServiceSearchParams, BthpFindPnpInfo, BthpPnpInfo,
    BthpSetServiceStateEx, FindNextOpenVCOMPort, InstallIncomingComPort, BLUETOOTH_MAX_NAME_SIZE,
};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

const ERROR_SUCCESS: DWORD = 0;
const ERROR_INVALID_HANDLE: DWORD = 6;
const ERROR_INVALID_PARAMETER: DWORD = 87;
const ERROR_INSUFFICIENT_BUFFER: DWORD = 122;
const ERROR_NO_MORE_ITEMS: DWORD = 259;
const ERROR_NOT_FOUND: DWORD = 1168; // 0x490
const ERROR_SERVICE_NOT_FOUND: DWORD = 1243; // 0x4DB

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: DWORD = 0x0002_0019;

const REG_SZ: DWORD = 1;
const REG_DWORD: DWORD = 4;

const BLUETOOTH_SERVICE_ENABLE: DWORD = 1;
const BLUETOOTH_SERVICE_SEARCH_PARAMS_SIZE: DWORD = 0x20;
const BLUETOOTH_SERVICE_INFO_SIZE: DWORD = 0x5C8;
const BLUETOOTH_DEVICE_INFO_SIZE: DWORD = 0x230;

const ENUM_KEY_PREFIX: &str = r"SYSTEM\CurrentControlSet\Enum";
const BTH_RESTRICTIONS_PREFIX: &str =
    r"System\CurrentControlSet\Services\BTHPORT\Parameters\Restrictions";
const UNIQUE_ID_VALUE_NAME: &str = "Bluetooth_UniqueID";
const PHANTOM_VALUE_NAME: &str = "Phantom";
const DONT_ADD_INCOMING_SPP_VALUE: &str = "DontAddIncomingSPPInWizard";

const MAX_UNIQUE_ID_BYTES: usize = 0x7C; // 62 WCHARs (matches retail stack buffer)
const MAX_SUBKEY_CCH: usize = 260;
const MAX_SUBKEYS_PER_LEVEL: usize = 4096;

/// `SerialPortServiceClass_UUID` (`{00001101-0000-1000-8000-00805F9B34FB}`).
const SERIAL_PORT_SERVICE_UUID: [u8; 16] = [
    0x01, 0x11, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34,
    0xFB,
];

// ---------------------------------------------------------------------------
// Checked guest memory & RAII guards
// ---------------------------------------------------------------------------

#[inline]
fn readable(ptr: *const u8, len: usize) -> bool {
    !ptr.is_null()
        && len != 0
        && (ptr as usize).checked_add(len).is_some()
        && inaccessible(ptr as usize, len, false).is_none()
}

#[inline]
fn writable(ptr: *mut u8, len: usize) -> bool {
    !ptr.is_null()
        && len != 0
        && (ptr as usize).checked_add(len).is_some()
        && inaccessible(ptr as usize, len, true).is_none()
}

fn wide_z(s: &str) -> Vec<WCHAR> {
    let mut out: Vec<WCHAR> = s.encode_utf16().collect();
    out.push(0);
    out
}

struct RegKeyGuard(HANDLE);

impl RegKeyGuard {
    #[inline]
    fn raw(&self) -> HANDLE {
        self.0
    }

    #[inline]
    fn into_raw(mut self) -> HANDLE {
        let h = self.0;
        self.0 = ptr::null_mut();
        h
    }
}

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

struct ServiceFindGuard(HANDLE);

impl Drop for ServiceFindGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = BluetoothFindServiceClose(self.0);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Guest-local HKLM registry helpers
// ---------------------------------------------------------------------------

unsafe fn reg_open_hklm(subkey: &str, sam: DWORD) -> Option<RegKeyGuard> {
    let w = wide_z(subkey);
    let mut hkey: HANDLE = ptr::null_mut();
    if RegOpenKeyExW(HKEY_LOCAL_MACHINE, w.as_ptr(), 0, sam, &mut hkey) == ERROR_SUCCESS
        && !hkey.is_null()
    {
        Some(RegKeyGuard(hkey))
    } else {
        None
    }
}

unsafe fn reg_enum_subkeys_bounded(hkey: HANDLE) -> Vec<String> {
    let mut out = Vec::new();
    let mut name_buf = [0u16; MAX_SUBKEY_CCH];
    for idx in 0..MAX_SUBKEYS_PER_LEVEL as DWORD {
        let mut cch: DWORD = MAX_SUBKEY_CCH as DWORD;
        let rc = RegEnumKeyExW(
            hkey,
            idx,
            name_buf.as_mut_ptr(),
            &mut cch,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        );
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc != ERROR_SUCCESS {
            continue;
        }
        let len = (cch as usize).min(MAX_SUBKEY_CCH);
        if let Ok(name) = String::from_utf16(&name_buf[..len]) {
            if !name.is_empty() && !name.contains(['\\', '/', '\0']) {
                out.push(name);
            }
        }
    }
    out.sort();
    out
}

unsafe fn reg_query_dword(hkey: HANDLE, value_name: &str) -> Option<DWORD> {
    let wname = wide_z(value_name);
    let mut ty: DWORD = 0;
    let mut val: DWORD = 0;
    let mut cb: DWORD = size_of::<DWORD>() as DWORD;
    let rc = RegQueryValueExW(
        hkey,
        wname.as_ptr(),
        ptr::null_mut(),
        &mut ty,
        (&mut val as *mut DWORD).cast::<u8>(),
        &mut cb,
    );
    if rc == ERROR_SUCCESS && ty == REG_DWORD && cb == size_of::<DWORD>() as DWORD {
        Some(val)
    } else {
        None
    }
}

unsafe fn reg_query_unique_id(hkey: HANDLE) -> Option<String> {
    let wname = wide_z(UNIQUE_ID_VALUE_NAME);
    let mut ty: DWORD = 0;
    let mut raw = [0u8; MAX_UNIQUE_ID_BYTES];
    let mut cb: DWORD = MAX_UNIQUE_ID_BYTES as DWORD;
    let rc = RegQueryValueExW(
        hkey,
        wname.as_ptr(),
        ptr::null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut cb,
    );
    if rc != ERROR_SUCCESS || ty != REG_SZ || (cb as usize) > MAX_UNIQUE_ID_BYTES || (cb % 2) != 0 {
        return None;
    }
    let slice = &raw[..cb as usize];
    let mut units = Vec::with_capacity(slice.len() / 2);
    for pair in slice.chunks_exact(2) {
        let u = u16::from_le_bytes([pair[0], pair[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    String::from_utf16(&units).ok()
}

unsafe fn is_phantom_devnode(inst_path: &str) -> bool {
    let Some(h_inst) = reg_open_hklm(inst_path, KEY_READ) else {
        return false;
    };
    reg_query_dword(h_inst.raw(), PHANTOM_VALUE_NAME).unwrap_or(0) != 0
}

// ---------------------------------------------------------------------------
// Bluetooth_UniqueID formatters (exact retail format strings)
// ---------------------------------------------------------------------------

fn format_service_unique_id(addr: u64, guid: &[u8; 16], instance: DWORD) -> String {
    let d1 = u32::from_le_bytes([guid[0], guid[1], guid[2], guid[3]]);
    let d2 = u16::from_le_bytes([guid[4], guid[5]]);
    let d3 = u16::from_le_bytes([guid[6], guid[7]]);
    let hi16 = ((addr >> 32) & 0xFFFF) as u16;
    let lo32 = addr as u32;
    format!(
        "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}#{:04X}{:08X}_{:08X}",
        d1, d2, d3, guid[8], guid[9], guid[10], guid[11], guid[12], guid[13], guid[14], guid[15],
        hi16, lo32, instance
    )
}

fn format_br_unique_id(addr: u64) -> String {
    let hi16 = ((addr >> 32) & 0xFFFF) as u16;
    let lo32 = addr as u32;
    format!("{{00000000-0000-0000-0000-000000000000}}#{hi16:04x}{lo32:08x}_00000000")
}

fn format_le_unique_id(local_addr: u64, remote_addr: u64) -> String {
    let l_hi = ((local_addr >> 32) & 0xFFFF) as u16;
    let l_lo = local_addr as u32;
    let r_hi = ((remote_addr >> 32) & 0xFFFF) as u16;
    let r_lo = remote_addr as u32;
    format!("Dev_{l_hi:04x}{l_lo:08x}_{r_hi:04x}{r_lo:08x}")
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

/// Enumerates all guest PnP devnodes under `HKLM\SYSTEM\CurrentControlSet\Enum\<enumerator>`
/// (both present and phantom, matching retail `DIGCF_ALLCLASSES = 4`) and deletes every
/// devnode subtree whose `Device Parameters\Bluetooth_UniqueID` (`REG_SZ`) matches
/// `target_unique_id` case-insensitively.
unsafe fn cleanup_enumerator_devnodes(enumerator: &str, target_unique_id: &str) {
    let enum_path = format!(r"{ENUM_KEY_PREFIX}\{enumerator}");
    let dev_ids = {
        let Some(h_enum) = reg_open_hklm(&enum_path, KEY_READ) else {
            return;
        };
        reg_enum_subkeys_bounded(h_enum.raw())
    };

    let mut remaining = MAX_SUBKEYS_PER_LEVEL;
    for dev_id in dev_ids {
        let dev_path = format!(r"{enum_path}\{dev_id}");
        let inst_ids = {
            let Some(h_dev) = reg_open_hklm(&dev_path, KEY_READ) else {
                continue;
            };
            reg_enum_subkeys_bounded(h_dev.raw())
        };
        for inst_id in inst_ids.into_iter().take(remaining) {
            remaining -= 1;
            let inst_path = format!(r"{dev_path}\{inst_id}");
            let params_path = format!(r"{inst_path}\Device Parameters");
            let Some(h_params) = reg_open_hklm(&params_path, KEY_READ) else {
                continue;
            };
            if let Some(id) = reg_query_unique_id(h_params.raw())
                .filter(|val| val.eq_ignore_ascii_case(target_unique_id))
            {
                delete_tree_if_child_string(
                    HKEY_LOCAL_MACHINE, &inst_path, h_params.raw(), "Device Parameters",
                    UNIQUE_ID_VALUE_NAME, &id,
                );
            }
        }
        if remaining == 0 {
            break;
        }
    }
}

/// Matches retail `BthpIsIncomingSSPsAllowed` (RS1 RVA `0x48e4`, 26100
/// `BthpSppIsIncomingComPortAllowed`): defaults to `true`, returns `false`
/// only when `COD Major %02x Minor %02x\DontAddIncomingSPPInWizard` exists
/// as a 4-byte `REG_DWORD` with a non-zero value.
unsafe fn is_incoming_spp_allowed(cod: u32) -> bool {
    let major = (cod >> 8) & 0x1F;
    let minor = (cod >> 2) & 0x3F;
    let path = format!(r"{BTH_RESTRICTIONS_PREFIX}\COD Major {major:02x} Minor {minor:02x}");
    let Some(h_key) = reg_open_hklm(&path, KEY_READ) else {
        return true;
    };
    match reg_query_dword(h_key.raw(), DONT_ADD_INCOMING_SPP_VALUE) {
        Some(v) => v == 0,
        None => true,
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

/// Looks up the guest PnP Device Instance ID (`BTHENUM\<dev>\<inst>`) and
/// optional `Device Parameters` `HKEY` for a present Bluetooth service devnode
/// matching `(pbtAddr, pGuidService, ulInstance)`.
pub unsafe extern "win64" fn BluetoothGetServicePnpInstance(
    pbt_addr: *const u64,
    p_guid_service: *const [u8; 16],
    ul_instance: DWORD,
    psz_instance_id: *mut WCHAR,
    cch_instance_id: DWORD,
    ph_dev_key: *mut HANDLE,
) -> DWORD {
    if !readable(pbt_addr.cast::<u8>(), size_of::<u64>())
        || !readable(p_guid_service.cast::<u8>(), 16)
    {
        return ERROR_INVALID_PARAMETER;
    }
    if !ph_dev_key.is_null() && !writable(ph_dev_key.cast::<u8>(), size_of::<HANDLE>()) {
        return ERROR_INVALID_PARAMETER;
    }
    if cch_instance_id > 0 {
        let Some(cap_bytes) = (cch_instance_id as usize).checked_mul(size_of::<WCHAR>()) else {
            return ERROR_INVALID_PARAMETER;
        };
        if !writable(psz_instance_id.cast::<u8>(), cap_bytes) {
            return ERROR_INVALID_PARAMETER;
        }
        let key = ph_dev_key as usize;
        let text = psz_instance_id as usize;
        if key != 0 && key < text + cap_bytes && text < key + size_of::<HANDLE>() {
            return ERROR_INVALID_PARAMETER;
        }
    }

    let addr = ptr::read_unaligned(pbt_addr);
    let guid = ptr::read_unaligned(p_guid_service);
    let target_unique_id = format_service_unique_id(addr, &guid, ul_instance);

    let enum_path = format!(r"{ENUM_KEY_PREFIX}\BTHENUM");
    let mut remaining = MAX_SUBKEYS_PER_LEVEL;
    let dev_ids = {
        let Some(h_enum) = reg_open_hklm(&enum_path, KEY_READ) else {
            return ERROR_SERVICE_NOT_FOUND;
        };
        reg_enum_subkeys_bounded(h_enum.raw())
    };

    for dev_id in dev_ids {
        let dev_path = format!(r"{enum_path}\{dev_id}");
        let inst_ids = {
            let Some(h_dev) = reg_open_hklm(&dev_path, KEY_READ) else {
                continue;
            };
            reg_enum_subkeys_bounded(h_dev.raw())
        };
        for inst_id in inst_ids {
            if remaining == 0 {
                return ERROR_SERVICE_NOT_FOUND;
            }
            remaining -= 1;
            let inst_path = format!(r"{dev_path}\{inst_id}");
            // Matches DIGCF_PRESENT | DIGCF_ALLCLASSES (0x6): skip phantom devnodes.
            if is_phantom_devnode(&inst_path) {
                continue;
            }
            let params_path = format!(r"{inst_path}\Device Parameters");
            let Some(h_params) = reg_open_hklm(&params_path, KEY_READ) else {
                continue;
            };
            let matches = reg_query_unique_id(h_params.raw())
                .is_some_and(|val| val.eq_ignore_ascii_case(&target_unique_id));
            if !matches {
                continue;
            }

            let full_id = format!(r"BTHENUM\{dev_id}\{inst_id}");
            let units = wide_z(&full_id);
            if (cch_instance_id as usize) < units.len() {
                return ERROR_INSUFFICIENT_BUFFER;
            }
            for (i, &ch) in units.iter().enumerate() {
                ptr::write_unaligned(psz_instance_id.add(i), ch);
            }
            if !ph_dev_key.is_null() {
                ptr::write_unaligned(ph_dev_key, h_params.into_raw());
            }
            return ERROR_SUCCESS;
        }
    }

    ERROR_SERVICE_NOT_FOUND
}

/// Removes all guest `BTHENUM` device nodes (present and phantom) whose
/// `Device Parameters\Bluetooth_UniqueID` matches the classic BR/EDR device
/// identifier `{00000000-0000-0000-0000-000000000000}#%04x%08x_00000000`.
pub unsafe extern "win64" fn BthpCleanupBRDeviceNode(bt_addr: u64) {
    let target = format_br_unique_id(bt_addr);
    cleanup_enumerator_devnodes("BTHENUM", &target);
}

/// Removes all guest `BTHLEDevice` and `BTHLE` device nodes (present and phantom)
/// whose `Device Parameters\Bluetooth_UniqueID` matches
/// `Dev_%04x%08x_%04x%08x` for `(local_addr, remote_addr)`.
pub unsafe extern "win64" fn BthpCleanupLEDeviceNodes(local_addr: u64, remote_addr: u64) {
    let target = format_le_unique_id(local_addr, remote_addr);
    cleanup_enumerator_devnodes("BTHLEDevice", &target);
    cleanup_enumerator_devnodes("BTHLE", &target);
}

/// Enables all eligible cached SDP services for a guest Bluetooth device and,
/// when Serial Port Profile (`0x1101`) is enabled and permitted by guest COD
/// restrictions, installs an incoming local VCOM port in the next open slot.
pub unsafe extern "win64" fn BthpEnableAllServices(
    h_radio: HANDLE,
    pbdi: *const BluetoothDeviceInfo,
) -> DWORD {
    if !h_radio.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    if !readable(pbdi.cast::<u8>(), BLUETOOTH_DEVICE_INFO_SIZE as usize) {
        return ERROR_INVALID_PARAMETER;
    }

    let mut local_bdi = std::mem::zeroed::<BluetoothDeviceInfo>();
    local_bdi.dw_size = BLUETOOTH_DEVICE_INFO_SIZE;
    let pbdi_bytes = pbdi.cast::<u8>();
    local_bdi.address = ptr::read_unaligned(pbdi_bytes.add(0x08).cast::<u64>());
    local_bdi.ul_class_of_device = ptr::read_unaligned(pbdi_bytes.add(0x10).cast::<u32>());
    let name_src = pbdi_bytes.add(0x40).cast::<WCHAR>();
    for i in 0..(BLUETOOTH_MAX_NAME_SIZE - 1) {
        let ch = ptr::read_unaligned(name_src.add(i));
        local_bdi.sz_name[i] = ch;
        if ch == 0 {
            break;
        }
    }
    local_bdi.sz_name[BLUETOOTH_MAX_NAME_SIZE - 1] = 0;

    let sp = BluetoothServiceSearchParams {
        dw_size: BLUETOOTH_SERVICE_SEARCH_PARAMS_SIZE,
        _pad0: 0,
        pbdi: &local_bdi,
        h_radio: ptr::null_mut(),
        f_issue_inquiry: FALSE,
        _pad1: 0,
    };
    let mut svc = std::mem::zeroed::<BluetoothServiceInfo>();
    svc.dw_size = BLUETOOTH_SERVICE_INFO_SIZE;

    // Query guest-local cached SDP service records (no physical radio inquiry).
    let h_svc = BluetoothFindFirstServiceEx(&sp, &mut svc, 2);
    if h_svc.is_null() {
        return ERROR_NOT_FOUND;
    }
    let _svc_guard = ServiceFindGuard(h_svc);

    let mut pnp_info = std::mem::zeroed::<BthpPnpInfo>();
    BthpFindPnpInfo(ptr::null_mut(), &local_bdi, &mut pnp_info, TRUE);

    // 19041.546 RVAs d86c..d8d7: individual activation failures do not
    // stop enumeration. SPP failure skips its VCOM setup; enumeration
    // returns success after the final record, even if a service failed.
    loop {
        let mut class_guid = [0u8; 16];
        let h_cls = BluetoothFindFirstClassId(
            (&svc as *const BluetoothServiceInfo).cast::<c_void>(),
            &mut class_guid,
        );
        if !h_cls.is_null() {
            let _ = BluetoothFindClassIdClose(h_cls);
            if class_guid == SERIAL_PORT_SERVICE_UUID {
                let rc = BthpSetServiceStateEx(
                    ptr::null_mut(),
                    &local_bdi,
                    svc.ul_record_handle,
                    ptr::null(),
                    BLUETOOTH_SERVICE_ENABLE,
                    ptr::null(),
                    1,
                    0,
                    0,
                    1,
                );
                if rc == ERROR_SUCCESS && is_incoming_spp_allowed(local_bdi.ul_class_of_device) {
                    let mut next_vcom: DWORD = 0;
                    if FindNextOpenVCOMPort(&mut next_vcom) == ERROR_SUCCESS {
                        let _ = InstallIncomingComPort(&local_bdi, next_vcom);
                    }
                }
            } else {
                let _ = BthpSetServiceStateEx(
                    ptr::null_mut(),
                    &local_bdi,
                    0,
                    &class_guid,
                    BLUETOOTH_SERVICE_ENABLE,
                    ptr::null(),
                    1,
                    0,
                    0,
                    1,
                );
            }
        }
        if BluetoothFindNextService(h_svc, &mut svc) == FALSE {
            break;
        }
    }

    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::advapi32::{RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegSetValueExW};
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::misc::bluetoothapis::{
        BluetoothEnumerateInstalledServicesEx, BluetoothGetLocalServiceInfo,
        BluetoothInstalledServiceInfo, BluetoothLocalServiceInfo, BluetoothSetLocalServiceInfo,
    };

    const KEY_ALL_ACCESS: DWORD = 0x000F_003F;
    const REG_BINARY: DWORD = 3;
    const REG_MULTI_SZ: DWORD = 7;
    const ERROR_MORE_DATA: DWORD = 234;

    const BTH_DEVICES_KEY_PREFIX: &str =
        r"SYSTEM\CurrentControlSet\Services\BTHPORT\Parameters\Devices";
    const BTH_LOCAL_SERVICES_KEY: &str =
        r"SYSTEM\CurrentControlSet\Services\BTHPORT\Parameters\LocalServices";
    const BTH_SERVICE_GROUPS_KEY: &str =
        r"System\CurrentControlSet\Services\BTHPORT\Parameters\ServiceGroups";

    fn base_uuid(short: u16) -> [u8; 16] {
        let mut g = [
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B,
            0x34, 0xFB,
        ];
        g[0..4].copy_from_slice(&(short as u32).to_le_bytes());
        g
    }

    fn format_guid_braced(raw: &[u8; 16]) -> String {
        let d1 = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
        let d2 = u16::from_le_bytes([raw[4], raw[5]]);
        let d3 = u16::from_le_bytes([raw[6], raw[7]]);
        format!(
            "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
            d1, d2, d3, raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15]
        )
    }

    struct RegTreeCleanup(Vec<String>);

    impl Drop for RegTreeCleanup {
        fn drop(&mut self) {
            unsafe {
                for path in self.0.iter().rev() {
                    let w = wide_z(path);
                    let _ = RegDeleteTreeW(HKEY_LOCAL_MACHINE, w.as_ptr());
                }
            }
        }
    }

    unsafe fn create_hklm_key(path: &str) -> RegKeyGuard {
        let w = wide_z(path);
        let mut hkey: HANDLE = ptr::null_mut();
        assert_eq!(
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                w.as_ptr(),
                0,
                ptr::null_mut(),
                0,
                KEY_ALL_ACCESS,
                ptr::null_mut(),
                &mut hkey,
                ptr::null_mut(),
            ),
            ERROR_SUCCESS
        );
        RegKeyGuard(hkey)
    }

    unsafe fn set_reg_sz(hkey: HANDLE, name: &str, value: &str) {
        let wn = wide_z(name);
        let wv = wide_z(value);
        let bytes = std::slice::from_raw_parts(wv.as_ptr().cast::<u8>(), wv.len() * 2);
        assert_eq!(
            RegSetValueExW(hkey, wn.as_ptr(), 0, REG_SZ, bytes.as_ptr(), bytes.len() as DWORD),
            ERROR_SUCCESS
        );
    }

    unsafe fn set_reg_dword(hkey: HANDLE, name: &str, val: DWORD) {
        let wn = wide_z(name);
        let bytes = val.to_le_bytes();
        assert_eq!(
            RegSetValueExW(hkey, wn.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4),
            ERROR_SUCCESS
        );
    }

    unsafe fn seed_devnode(
        enumerator: &str,
        dev_id: &str,
        inst_id: &str,
        unique_id: &str,
        phantom: bool,
        unique_id_as_dword: bool,
        tag_value: Option<&str>,
    ) -> String {
        let inst_path = format!(r"{ENUM_KEY_PREFIX}\{enumerator}\{dev_id}\{inst_id}");
        let h_inst = create_hklm_key(&inst_path);
        if phantom {
            set_reg_dword(h_inst.raw(), PHANTOM_VALUE_NAME, 1);
        }
        let params_path = format!(r"{inst_path}\Device Parameters");
        let h_params = create_hklm_key(&params_path);
        if unique_id_as_dword {
            set_reg_dword(h_params.raw(), UNIQUE_ID_VALUE_NAME, 0xDEAD_BEEF);
        } else {
            set_reg_sz(h_params.raw(), UNIQUE_ID_VALUE_NAME, unique_id);
        }
        if let Some(tag) = tag_value {
            set_reg_sz(h_params.raw(), "TestTag207", tag);
        }
        inst_path
    }

    unsafe fn key_exists(path: &str) -> bool {
        reg_open_hklm(path, KEY_READ).is_some()
    }

    fn sdp_seq(payload: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        if payload.len() <= 0xFF {
            v.push(0x35);
            v.push(payload.len() as u8);
        } else {
            v.push(0x36);
            v.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        v.extend_from_slice(payload);
        v
    }

    fn sdp_attr(id: u16, val: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        v.push(0x09);
        v.extend_from_slice(&id.to_be_bytes());
        v.extend_from_slice(val);
        v
    }

    fn sdp_str(s: &str) -> Vec<u8> {
        let b = s.as_bytes();
        let mut v = Vec::with_capacity(2 + b.len());
        v.push(0x25);
        v.push(b.len() as u8);
        v.extend_from_slice(b);
        v
    }

    fn build_sample_sdp_blob() -> Vec<u8> {
        // Record 1: SerialPort (0x1101)
        let mut r1 = Vec::new();
        r1.extend(sdp_attr(0x0000, &[0x0A, 0x00, 0x01, 0x00, 0x11]));
        r1.extend(sdp_attr(0x0001, &[0x35, 0x03, 0x19, 0x11, 0x01]));
        r1.extend(sdp_attr(0x0100, &sdp_str("Serial207")));

        // Record 2: PnP Information (0x1200)
        let mut r2 = Vec::new();
        r2.extend(sdp_attr(0x0000, &[0x0A, 0x00, 0x01, 0x00, 0x22]));
        r2.extend(sdp_attr(0x0001, &[0x35, 0x03, 0x19, 0x12, 0x00]));
        r2.extend(sdp_attr(0x0201, &[0x09, 0x04, 0x5E]));
        r2.extend(sdp_attr(0x0202, &[0x09, 0x0B, 0x13]));
        r2.extend(sdp_attr(0x0204, &[0x28, 0x01]));
        r2.extend(sdp_attr(0x0205, &[0x09, 0x00, 0x02]));
        r2.extend(sdp_attr(0x0100, &sdp_str("PnP207")));

        // Record 3: HID (0x1124)
        let mut r3 = Vec::new();
        r3.extend(sdp_attr(0x0000, &[0x0A, 0x00, 0x01, 0x00, 0x33]));
        r3.extend(sdp_attr(0x0001, &[0x35, 0x03, 0x19, 0x11, 0x24]));
        r3.extend(sdp_attr(0x0100, &sdp_str("HID207")));

        let mut outer = Vec::new();
        outer.extend(sdp_seq(&r1));
        outer.extend(sdp_seq(&r2));
        outer.extend(sdp_seq(&r3));
        sdp_seq(&outer)
    }

    fn make_dev(addr: u64, cod: u32, name: &str) -> BluetoothDeviceInfo {
        let mut dev = BluetoothDeviceInfo {
            dw_size: BLUETOOTH_DEVICE_INFO_SIZE,
            _pad0: 0,
            address: addr,
            ul_class_of_device: cod,
            f_connected: FALSE,
            f_remembered: TRUE,
            f_authenticated: TRUE,
            st_last_seen: [0; 8],
            st_last_used: [0; 8],
            sz_name: [0; BLUETOOTH_MAX_NAME_SIZE],
        };
        for (i, ch) in name.encode_utf16().take(BLUETOOTH_MAX_NAME_SIZE - 1).enumerate() {
            dev.sz_name[i] = ch;
        }
        dev
    }

    #[test]
    fn bt207_exports_registered() {
        assert_eq!(
            crate::lookup("bluetoothapis.dll", "BluetoothGetServicePnpInstance"),
            Some(BluetoothGetServicePnpInstance as *const ())
        );
        assert_eq!(
            crate::lookup("bluetoothapis.dll", "BthpCleanupBRDeviceNode"),
            Some(BthpCleanupBRDeviceNode as *const ())
        );
        assert_eq!(
            crate::lookup("bluetoothapis.dll", "BthpCleanupLEDeviceNodes"),
            Some(BthpCleanupLEDeviceNodes as *const ())
        );
        assert_eq!(
            crate::lookup("bluetoothapis.dll", "BthpEnableAllServices"),
            Some(BthpEnableAllServices as *const ())
        );
    }

    #[test]
    fn service_pnp_instance_positive_negative_phantom_unaligned_and_guard_pages() {
        unsafe {
            let addr: u64 = 0x00AA_BBCC_DD07;
            let guid = SERIAL_PORT_SERVICE_UUID;
            let instance: DWORD = 0x0001_0011;
            let mixed_uid = "{00001101-0000-1000-8000-00805F9B34FB}#00aabbccdd07_00010011";

            let dev_key_root = format!(r"{ENUM_KEY_PREFIX}\BTHENUM\BT207_SVC_DEV");
            let _cleanup = RegTreeCleanup(vec![dev_key_root]);

            // Seed a phantom devnode (must be skipped by DIGCF_PRESENT), a wrong-type
            // devnode, and a live present devnode.
            let _phantom = seed_devnode(
                "BTHENUM",
                "BT207_SVC_DEV",
                "0000_PHANTOM",
                &mixed_uid,
                true,
                false,
                Some("phantom"),
            );
            let _bad_ty = seed_devnode(
                "BTHENUM",
                "BT207_SVC_DEV",
                "0001_BADTYPE",
                &mixed_uid,
                false,
                true,
                Some("badtype"),
            );
            let _live = seed_devnode(
                "BTHENUM",
                "BT207_SVC_DEV",
                "0002_LIVE",
                &mixed_uid,
                false,
                false,
                Some("live-bt207"),
            );

            // Positive with phDevKey != NULL.
            let mut out_id = [0u16; 128];
            let mut h_dev: HANDLE = ptr::null_mut();
            assert_eq!(
                BluetoothGetServicePnpInstance(
                    &addr, &guid, instance, out_id.as_mut_ptr(), 128,
                    out_id.as_mut_ptr().add(1).cast(),
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(out_id, [0; 128]);
            assert_eq!(
                BluetoothGetServicePnpInstance(
                    &addr,
                    &guid,
                    instance,
                    out_id.as_mut_ptr(),
                    out_id.len() as DWORD,
                    &mut h_dev,
                ),
                ERROR_SUCCESS
            );
            let end = out_id.iter().position(|&c| c == 0).unwrap();
            assert_eq!(
                String::from_utf16_lossy(&out_id[..end]),
                r"BTHENUM\BT207_SVC_DEV\0002_LIVE"
            );
            assert!(!h_dev.is_null());
            let mut tag_buf = [0u8; 64];
            let mut tag_ty = 0u32;
            let mut tag_cb = tag_buf.len() as DWORD;
            let w_tag = wide_z("TestTag207");
            assert_eq!(
                RegQueryValueExW(
                    h_dev,
                    w_tag.as_ptr(),
                    ptr::null_mut(),
                    &mut tag_ty,
                    tag_buf.as_mut_ptr(),
                    &mut tag_cb,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(tag_ty, REG_SZ);
            assert_eq!(RegCloseKey(h_dev), ERROR_SUCCESS);

            // Positive with phDevKey == NULL.
            out_id.fill(0);
            assert_eq!(
                BluetoothGetServicePnpInstance(
                    &addr,
                    &guid,
                    instance,
                    out_id.as_mut_ptr(),
                    out_id.len() as DWORD,
                    ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );

            // Insufficient buffer returns ERROR_INSUFFICIENT_BUFFER without clobbering *phDevKey.
            let sentinel_h = 0xDEAD_BEEFusize as HANDLE;
            let mut out_h = sentinel_h;
            assert_eq!(
                BluetoothGetServicePnpInstance(
                    &addr,
                    &guid,
                    instance,
                    out_id.as_mut_ptr(),
                    4,
                    &mut out_h,
                ),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(out_h, sentinel_h);
            assert_eq!(
                BluetoothGetServicePnpInstance(&addr, &guid, instance, ptr::null_mut(), 0, &mut out_h),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(out_h, sentinel_h);

            // Non-matching address, GUID, or instance -> ERROR_SERVICE_NOT_FOUND (1243).
            let other_addr: u64 = 0x0011_2233_4455;
            assert_eq!(
                BluetoothGetServicePnpInstance(
                    &other_addr,
                    &guid,
                    instance,
                    out_id.as_mut_ptr(),
                    out_id.len() as DWORD,
                    ptr::null_mut(),
                ),
                ERROR_SERVICE_NOT_FOUND
            );
            let other_guid = base_uuid(0x1124);
            assert_eq!(
                BluetoothGetServicePnpInstance(
                    &addr,
                    &other_guid,
                    instance,
                    out_id.as_mut_ptr(),
                    out_id.len() as DWORD,
                    ptr::null_mut(),
                ),
                ERROR_SERVICE_NOT_FOUND
            );
            assert_eq!(
                BluetoothGetServicePnpInstance(
                    &addr,
                    &guid,
                    instance + 1,
                    out_id.as_mut_ptr(),
                    out_id.len() as DWORD,
                    ptr::null_mut(),
                ),
                ERROR_SERVICE_NOT_FOUND
            );

            // Invalid pointer checks -> ERROR_INVALID_PARAMETER.
            assert_eq!(
                BluetoothGetServicePnpInstance(
                    ptr::null(),
                    &guid,
                    instance,
                    out_id.as_mut_ptr(),
                    out_id.len() as DWORD,
                    ptr::null_mut(),
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                BluetoothGetServicePnpInstance(
                    &addr,
                    ptr::null(),
                    instance,
                    out_id.as_mut_ptr(),
                    out_id.len() as DWORD,
                    ptr::null_mut(),
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                BluetoothGetServicePnpInstance(&addr, &guid, instance, ptr::null_mut(), 16, ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );

            // Odd-aligned inputs and outputs with sentinel bytes.
            let mut raw_addr = [0xA5u8; 16];
            ptr::write_unaligned(raw_addr.as_mut_ptr().add(1).cast::<u64>(), addr);
            let mut raw_guid = [0x5Au8; 24];
            ptr::write_unaligned(raw_guid.as_mut_ptr().add(1).cast::<[u8; 16]>(), guid);
            let mut raw_id = [0xCCu8; 256];
            let mut raw_key = [0x33u8; 16];
            assert_eq!(
                BluetoothGetServicePnpInstance(
                    raw_addr.as_ptr().add(1).cast::<u64>(),
                    raw_guid.as_ptr().add(1).cast::<[u8; 16]>(),
                    instance,
                    raw_id.as_mut_ptr().add(1).cast::<WCHAR>(),
                    64,
                    raw_key.as_mut_ptr().add(1).cast::<HANDLE>(),
                ),
                ERROR_SUCCESS
            );
            assert_eq!(raw_id[0], 0xCC);
            assert_eq!(raw_key[0], 0x33);
            assert_eq!(raw_key[9], 0x33);
            let got_h = ptr::read_unaligned(raw_key.as_ptr().add(1).cast::<HANDLE>());
            assert!(!got_h.is_null());
            assert_eq!(RegCloseKey(got_h), ERROR_SUCCESS);

            // Guard-page 0x4000 and PAGE_READONLY boundaries.
            let page = 0x4000usize;
            let region = VirtualAlloc(
                ptr::null_mut(),
                page * 2,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!region.is_null());
            let guard = region.add(page);
            let mut old = 0u32;
            assert_ne!(VirtualProtect(guard.cast(), page, PAGE_NOACCESS, &mut old), FALSE);

            // Exact tail buffer succeeds.
            let need_cch = r"BTHENUM\BT207_SVC_DEV\0002_LIVE".len() + 1;
            let tail_buf = guard.sub(need_cch * 2).cast::<WCHAR>();
            assert_eq!(
                BluetoothGetServicePnpInstance(&addr, &guid, instance, tail_buf, need_cch as DWORD, ptr::null_mut()),
                ERROR_SUCCESS
            );
            // Straddling guard page fails cleanly.
            assert_eq!(
                BluetoothGetServicePnpInstance(
                    &addr,
                    &guid,
                    instance,
                    guard.sub(4).cast::<WCHAR>(),
                    need_cch as DWORD,
                    ptr::null_mut(),
                ),
                ERROR_INVALID_PARAMETER
            );
            // Unreadable input straddling guard fails cleanly.
            assert_eq!(
                BluetoothGetServicePnpInstance(
                    guard.sub(4).cast::<u64>(),
                    &guid,
                    instance,
                    out_id.as_mut_ptr(),
                    out_id.len() as DWORD,
                    ptr::null_mut(),
                ),
                ERROR_INVALID_PARAMETER
            );
            // PAGE_READONLY output buffer and phDevKey rejected cleanly.
            assert_ne!(VirtualProtect(region.cast(), page, PAGE_READONLY, &mut old), FALSE);
            assert_eq!(
                BluetoothGetServicePnpInstance(
                    &addr,
                    &guid,
                    instance,
                    region.cast::<WCHAR>(),
                    64,
                    ptr::null_mut(),
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                BluetoothGetServicePnpInstance(
                    &addr,
                    &guid,
                    instance,
                    out_id.as_mut_ptr(),
                    out_id.len() as DWORD,
                    region.cast::<HANDLE>(),
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_ne!(VirtualFree(region.cast(), 0, MEM_RELEASE), FALSE);
        }
    }

    #[test]
    fn cleanup_rechecks_id_and_key_identity_at_deletion() {
        unsafe {
            let parent = format!(r"{ENUM_KEY_PREFIX}\BTHENUM\BT207_REPLACED");
            let _cleanup = RegTreeCleanup(vec![parent.clone()]);
            let instance = format!(r"{parent}\0000");
            let params = format!(r"{instance}\Device Parameters");
            let original = create_hklm_key(&params);
            let id = format_br_unique_id(0x123456789abc);
            set_reg_sz(original.raw(), UNIQUE_ID_VALUE_NAME, &id);
            let remove_original = || delete_tree_if_child_string(
                HKEY_LOCAL_MACHINE, &instance, original.raw(), "Device Parameters",
                UNIQUE_ID_VALUE_NAME, &id,
            );
            set_reg_sz(original.raw(), UNIQUE_ID_VALUE_NAME, "other");
            assert_ne!(remove_original(), ERROR_SUCCESS);
            assert!(key_exists(&params));
            assert_eq!(RegDeleteTreeW(HKEY_LOCAL_MACHINE, wide_z(&instance).as_ptr()), ERROR_SUCCESS);
            let replacement = create_hklm_key(&params);
            set_reg_sz(replacement.raw(), UNIQUE_ID_VALUE_NAME, &id);
            assert_ne!(remove_original(), ERROR_SUCCESS);
            assert!(key_exists(&params));
        }
    }

    #[test]
    fn cleanup_br_and_le_devnodes_positive_and_negative() {
        unsafe {
            let br_addr: u64 = 0x0012_ABCD_7807;
            let other_addr: u64 = 0x0012_ABCD_78FF;
            let local_le: u64 = 0x00AA_1122_3307;
            let remote_le: u64 = 0x00BB_4455_6607;

            let br_uid = "{00000000-0000-0000-0000-000000000000}#0012abcd7807_00000000";
            let br_uid_upper = "{00000000-0000-0000-0000-000000000000}#0012ABCD7807_00000000";
            let br_other_uid = format_br_unique_id(other_addr);
            let br_svc_uid = format_service_unique_id(br_addr, &SERIAL_PORT_SERVICE_UUID, 1);

            let le_uid = format_le_unique_id(local_le, remote_le);
            let le_uid_upper = le_uid.to_ascii_uppercase();
            let le_swapped_uid = format_le_unique_id(remote_le, local_le);

            let _cleanup = RegTreeCleanup(vec![
                format!(r"{ENUM_KEY_PREFIX}\BTHENUM\BT207_BR_DEV"),
                format!(r"{ENUM_KEY_PREFIX}\BTHLEDevice\BT207_LE_DEV"),
                format!(r"{ENUM_KEY_PREFIX}\BTHLE\BT207_LE_BUS"),
            ]);

            let br_present = seed_devnode("BTHENUM", "BT207_BR_DEV", "0000_PRESENT", br_uid, false, false, None);
            let br_phantom = seed_devnode("BTHENUM", "BT207_BR_DEV", "0001_PHANTOM", br_uid_upper, true, false, None);
            let br_keep_other = seed_devnode("BTHENUM", "BT207_BR_DEV", "0002_OTHER", &br_other_uid, false, false, None);
            let br_keep_svc = seed_devnode("BTHENUM", "BT207_BR_DEV", "0003_SVC", &br_svc_uid, false, false, None);
            let br_keep_dword = seed_devnode("BTHENUM", "BT207_BR_DEV", "0004_DWORD", br_uid, false, true, None);

            let le_dev_present = seed_devnode("BTHLEDevice", "BT207_LE_DEV", "0000_PRESENT", &le_uid, false, false, None);
            let le_dev_phantom = seed_devnode("BTHLEDevice", "BT207_LE_DEV", "0001_PHANTOM", &le_uid_upper, true, false, None);
            let le_dev_swapped = seed_devnode("BTHLEDevice", "BT207_LE_DEV", "0002_SWAPPED", &le_swapped_uid, false, false, None);
            let le_bus_present = seed_devnode("BTHLE", "BT207_LE_BUS", "0000_PRESENT", &le_uid, false, false, None);
            let le_bus_dword = seed_devnode("BTHLE", "BT207_LE_BUS", "0001_DWORD", &le_uid, false, true, None);

            // Cleanup BR device node: removes both present and phantom matches only.
            BthpCleanupBRDeviceNode(br_addr);
            assert!(!key_exists(&br_present));
            assert!(!key_exists(&br_phantom));
            assert!(key_exists(&br_keep_other));
            assert!(key_exists(&br_keep_svc));
            assert!(key_exists(&br_keep_dword));
            // LE devnodes untouched by BR cleanup.
            assert!(key_exists(&le_dev_present));
            assert!(key_exists(&le_bus_present));

            // Idempotent repeat is safe.
            BthpCleanupBRDeviceNode(br_addr);
            assert!(key_exists(&br_keep_other));

            // Cleanup LE device nodes: removes matching BTHLEDevice and BTHLE (present + phantom).
            BthpCleanupLEDeviceNodes(local_le, remote_le);
            assert!(!key_exists(&le_dev_present));
            assert!(!key_exists(&le_dev_phantom));
            assert!(!key_exists(&le_bus_present));
            assert!(key_exists(&le_dev_swapped));
            assert!(key_exists(&le_bus_dword));
            assert!(key_exists(&br_keep_other));
        }
    }

    #[test]
    fn enable_all_services_positive_negative_restrictions_unaligned_and_guard_pages() {
        unsafe {
            let addr1: u64 = 0x00CC_DD00_2071;
            let addr2: u64 = 0x00CC_DD00_2072;
            let missing_addr: u64 = 0x00CC_DD00_207F;

            let dev1_path = format!(r"{BTH_DEVICES_KEY_PREFIX}\{:012x}", addr1);
            let dev2_path = format!(r"{BTH_DEVICES_KEY_PREFIX}\{:012x}", addr2);
            let restr_path = format!(r"{BTH_RESTRICTIONS_PREFIX}\COD Major 05 Minor 10");
            let local_spp_guid = format_guid_braced(&SERIAL_PORT_SERVICE_UUID);
            let local_slot0 = format!(r"{BTH_LOCAL_SERVICES_KEY}\{local_spp_guid}\0");

            let mut cleanup = RegTreeCleanup(vec![
                dev1_path.clone(),
                dev2_path.clone(),
                restr_path.clone(),
                local_slot0,
            ]);

            let blob = build_sample_sdp_blob();
            for p in [&dev1_path, &dev2_path] {
                let h = create_hklm_key(p);
                let w_cs = wide_z("CachedServices");
                assert_eq!(
                    RegSetValueExW(
                        h.raw(),
                        w_cs.as_ptr(),
                        0,
                        REG_BINARY,
                        blob.as_ptr(),
                        blob.len() as DWORD,
                    ),
                    ERROR_SUCCESS
                );
            }

            // Configure ServiceGroups priority: SerialPort > HID.
            let hid_guid = base_uuid(0x1124);
            let pnp_guid = base_uuid(0x1200);
            let h_sg = create_hklm_key(BTH_SERVICE_GROUPS_KEY);
            let mut multi = Vec::<u8>::new();
            for s in [
                format_guid_braced(&SERIAL_PORT_SERVICE_UUID),
                format_guid_braced(&hid_guid),
            ] {
                for u in s.encode_utf16() {
                    multi.extend_from_slice(&u.to_le_bytes());
                }
                multi.extend_from_slice(&0u16.to_le_bytes());
            }
            multi.extend_from_slice(&0u16.to_le_bytes());
            let w_grp = wide_z("TestGroup207");
            assert_eq!(
                RegSetValueExW(
                    h_sg.raw(),
                    w_grp.as_ptr(),
                    0,
                    REG_MULTI_SZ,
                    multi.as_ptr(),
                    multi.len() as DWORD,
                ),
                ERROR_SUCCESS
            );

            // Seed LocalServices SerialPort slot 0 so FindNextOpenVCOMPort finds slot 1.
            let mut slot0_info = BluetoothLocalServiceInfo {
                enabled: TRUE,
                _pad0: 0,
                bt_addr: 0x00AA_0000_0001,
                sz_name: [0; 256],
                sz_device_string: [0; 256],
            };
            for (i, ch) in "SeedPort0".encode_utf16().enumerate() {
                slot0_info.sz_name[i] = ch;
            }
            assert_eq!(
                BluetoothSetLocalServiceInfo(
                    ptr::null_mut(),
                    &SERIAL_PORT_SERVICE_UUID,
                    0,
                    &slot0_info,
                ),
                ERROR_SUCCESS
            );

            // Query exact next open VCOM slot before enabling dev1 so test is isolated
            // from any pre-existing LocalServices slots.
            let mut expected_slot1: DWORD = 0;
            assert_eq!(FindNextOpenVCOMPort(&mut expected_slot1), ERROR_SUCCESS);
            cleanup.0.push(format!(
                r"{BTH_LOCAL_SERVICES_KEY}\{local_spp_guid}\{expected_slot1}"
            ));

            // Negative checks: non-NULL hRadio, NULL pbdi, missing device, guard-page straddle.
            let dev1 = make_dev(addr1, 0, "Device207A");
            assert_eq!(BthpEnableAllServices(0x1234usize as HANDLE, &dev1), ERROR_INVALID_HANDLE);
            assert_eq!(BthpEnableAllServices(ptr::null_mut(), ptr::null()), ERROR_INVALID_PARAMETER);
            let missing_dev = make_dev(missing_addr, 0, "Ghost207");
            assert_eq!(BthpEnableAllServices(ptr::null_mut(), &missing_dev), ERROR_NOT_FOUND);

            let page = 0x4000usize;
            let region = VirtualAlloc(
                ptr::null_mut(),
                page * 2,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!region.is_null());
            let guard = region.add(page);
            let mut old = 0u32;
            assert_ne!(VirtualProtect(guard.cast(), page, PAGE_NOACCESS, &mut old), FALSE);
            assert_eq!(
                BthpEnableAllServices(ptr::null_mut(), guard.sub(16).cast::<BluetoothDeviceInfo>()),
                ERROR_INVALID_PARAMETER
            );

            // Positive with odd-aligned pbdi and PAGE_READONLY tail-exact pbdi.
            let mut raw_dev = vec![0xA5u8; BLUETOOTH_DEVICE_INFO_SIZE as usize + 8];
            ptr::write_unaligned(raw_dev.as_mut_ptr().add(1).cast::<BluetoothDeviceInfo>(), dev1);
            assert_eq!(
                BthpEnableAllServices(
                    ptr::null_mut(),
                    raw_dev.as_ptr().add(1).cast::<BluetoothDeviceInfo>(),
                ),
                ERROR_SUCCESS
            );
            assert_eq!(raw_dev[0], 0xA5);

            // Verify SerialPort and PnP enabled, HID suppressed by ServiceGroups priority.
            let mut cnt: DWORD = 0;
            assert_eq!(
                BluetoothEnumerateInstalledServicesEx(ptr::null_mut(), &dev1, &mut cnt, ptr::null_mut()),
                ERROR_MORE_DATA
            );
            assert_eq!(cnt, 2);
            let mut inst_svcs = [BluetoothInstalledServiceInfo {
                guid_service: [0; 16],
                ul_record_handle: 0,
                sz_service_name: [0; 256],
            }; 2];
            assert_eq!(
                BluetoothEnumerateInstalledServicesEx(
                    ptr::null_mut(),
                    &dev1,
                    &mut cnt,
                    inst_svcs.as_mut_ptr(),
                ),
                ERROR_SUCCESS
            );
            assert!(inst_svcs.iter().any(|s| s.guid_service == SERIAL_PORT_SERVICE_UUID
                && s.ul_record_handle == 0x0001_0011));
            assert!(inst_svcs.iter().any(|s| s.guid_service == pnp_guid
                && s.ul_record_handle == 0x0001_0022));
            assert!(!inst_svcs.iter().any(|s| s.guid_service == hid_guid));

            // Verify incoming VCOM slot was installed for dev1.
            let mut slot1_info = std::mem::zeroed::<BluetoothLocalServiceInfo>();
            assert_eq!(
                BluetoothGetLocalServiceInfo(
                    ptr::null_mut(),
                    &SERIAL_PORT_SERVICE_UUID,
                    expected_slot1,
                    &mut slot1_info,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(slot1_info.enabled, TRUE);
            assert_eq!(slot1_info.bt_addr, addr1);
            let name_end = slot1_info.sz_name.iter().position(|&c| c == 0).unwrap();
            assert_eq!(String::from_utf16_lossy(&slot1_info.sz_name[..name_end]), "Device207A");

            let mut expected_slot2: DWORD = 0;
            assert_eq!(FindNextOpenVCOMPort(&mut expected_slot2), ERROR_SUCCESS);
            cleanup.0.push(format!(
                r"{BTH_LOCAL_SERVICES_KEY}\{local_spp_guid}\{expected_slot2}"
            ));

            // COD restriction DontAddIncomingSPPInWizard = 1 suppresses incoming VCOM install
            // while still enabling remote SDP services. Test from PAGE_READONLY tail-exact buffer.
            let h_restr = create_hklm_key(&restr_path);
            set_reg_dword(h_restr.raw(), DONT_ADD_INCOMING_SPP_VALUE, 1);

            let cod_restricted: u32 = (0x05 << 8) | (0x10 << 2);
            let dev2 = make_dev(addr2, cod_restricted, "Device207B");
            let tail_dev = guard.sub(BLUETOOTH_DEVICE_INFO_SIZE as usize);
            ptr::write_unaligned(tail_dev.cast::<BluetoothDeviceInfo>(), dev2);
            assert_ne!(VirtualProtect(region.cast(), page, PAGE_READONLY, &mut old), FALSE);
            assert_eq!(
                BthpEnableAllServices(ptr::null_mut(), tail_dev.cast::<BluetoothDeviceInfo>()),
                ERROR_SUCCESS
            );
            assert_ne!(VirtualFree(region.cast(), 0, MEM_RELEASE), FALSE);

            let mut cnt2: DWORD = 0;
            assert_eq!(
                BluetoothEnumerateInstalledServicesEx(ptr::null_mut(), &dev2, &mut cnt2, ptr::null_mut()),
                ERROR_MORE_DATA
            );
            assert_eq!(cnt2, 2);
            let mut slot2_info = std::mem::zeroed::<BluetoothLocalServiceInfo>();
            assert_eq!(
                BluetoothGetLocalServiceInfo(
                    ptr::null_mut(),
                    &SERIAL_PORT_SERVICE_UUID,
                    expected_slot2,
                    &mut slot2_info,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(slot2_info.enabled, FALSE);

            // Clean up ServiceGroups value.
            let _ = RegDeleteValueW(h_sg.raw(), w_grp.as_ptr());
        }
    }
}
